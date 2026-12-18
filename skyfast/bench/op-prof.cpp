// Per-phase decode profiler for llama.cpp models.
//
// Forces a synchronization at the end of named graph phases (tensor names passed on the
// command line) and attributes the wall time since the previous phase end to the phase.
// Runs greedy single-token decoding and prints the mean milliseconds per token per phase.
//
// usage: op-prof MODEL.gguf N_TOKENS phase1,phase2,... [prompt]

#include "llama.h"

#include <algorithm>
#include <chrono>
#include <cstdio>
#include <cstring>
#include <map>
#include <set>
#include <sstream>
#include <string>
#include <vector>

using clk = std::chrono::steady_clock;

struct prof_state {
    bool on = false;
    std::set<std::string> phases;
    clk::time_point last;
    std::map<std::string, double> ms;     // phase -> total ms
    std::map<std::string, int>    count;  // phase -> number of syncs
};

static std::string base_name(const char * name) {
    // "ffn_moe_out-12" -> "ffn_moe_out"
    std::string s(name);
    const size_t dash = s.rfind('-');
    if (dash != std::string::npos && dash + 1 < s.size() &&
        std::all_of(s.begin() + dash + 1, s.end(), ::isdigit)) {
        s.resize(dash);
    }
    return s;
}

static bool eval_cb(struct ggml_tensor * t, bool ask, void * user_data) {
    auto * st = (prof_state *) user_data;
    if (!st->on) {
        return false;
    }
    const std::string name = base_name(ggml_get_name(t));
    if (ask) {
        return st->phases.count(name) > 0;
    }
    const auto now = clk::now();
    st->ms[name] += std::chrono::duration<double, std::milli>(now - st->last).count();
    st->count[name] += 1;
    st->last = now;
    return true;
}

int main(int argc, char ** argv) {
    if (argc < 4) {
        fprintf(stderr, "usage: %s MODEL.gguf N_TOKENS phase1,phase2,... [prompt]\n", argv[0]);
        return 1;
    }
    const char * model_path = argv[1];
    const int n_gen = atoi(argv[2]);
    prof_state st;
    {
        std::stringstream ss(argv[3]);
        std::string item;
        while (std::getline(ss, item, ',')) {
            st.phases.insert(item);
        }
    }
    const std::string prompt = argc > 4 ? argv[4]
        : "Write a detailed explanation of how a computer mouse click becomes an event in macOS.";

    llama_backend_init();

    llama_model_params mp = llama_model_default_params();
    mp.n_gpu_layers = 999;
    llama_model * model = llama_model_load_from_file(model_path, mp);
    if (!model) {
        fprintf(stderr, "failed to load model\n");
        return 1;
    }

    llama_context_params cp = llama_context_default_params();
    cp.n_ctx = 4096;
    cp.n_batch = 512;
    cp.flash_attn_type = LLAMA_FLASH_ATTN_TYPE_ENABLED;
    cp.cb_eval = eval_cb;
    cp.cb_eval_user_data = &st;
    llama_context * ctx = llama_init_from_model(model, cp);
    if (!ctx) {
        fprintf(stderr, "failed to create context\n");
        return 1;
    }

    const llama_vocab * vocab = llama_model_get_vocab(model);
    std::vector<llama_token> toks(prompt.size() + 16);
    const int n_tok = llama_tokenize(vocab, prompt.c_str(), (int) prompt.size(), toks.data(), (int) toks.size(), true, false);
    toks.resize(n_tok);

    if (llama_decode(ctx, llama_batch_get_one(toks.data(), (int) toks.size()))) {
        fprintf(stderr, "prompt decode failed\n");
        return 1;
    }

    llama_sampler * smpl = llama_sampler_init_greedy();
    const int n_warm = 4;
    double total_on_ms = 0.0;
    double total_off_ms = 0.0;
    int n_on = 0;
    int n_off = 0;

    for (int i = 0; i < n_gen; ++i) {
        llama_token tok = llama_sampler_sample(smpl, ctx, -1);
        // alternate: odd tokens profiled, even tokens unprofiled (to measure sync overhead)
        const bool profile = i >= n_warm && (i % 2 == 1);
        st.on = profile;
        const auto t0 = clk::now();
        st.last = t0;
        if (llama_decode(ctx, llama_batch_get_one(&tok, 1))) {
            fprintf(stderr, "decode failed at %d\n", i);
            return 1;
        }
        llama_synchronize(ctx);
        const double dt = std::chrono::duration<double, std::milli>(clk::now() - t0).count();
        if (i >= n_warm) {
            if (profile) {
                total_on_ms += dt;
                n_on++;
                // time after the last phase end (output head, sampling prep)
                st.ms["<tail>"] += std::chrono::duration<double, std::milli>(clk::now() - st.last).count();
            } else {
                total_off_ms += dt;
                n_off++;
            }
        }
        st.on = false;
    }

    printf("unprofiled decode: %.2f ms/token (%.1f tok/s)\n", total_off_ms / n_off, 1000.0 * n_off / total_off_ms);
    printf("profiled decode:   %.2f ms/token\n", total_on_ms / n_on);
    std::vector<std::pair<double, std::string>> rows;
    for (auto & kv : st.ms) {
        rows.push_back({kv.second / n_on, kv.first});
    }
    std::sort(rows.rbegin(), rows.rend());
    for (auto & r : rows) {
        printf("  %-16s %7.3f ms/token  syncs/token=%d\n", r.second.c_str(), r.first, st.count[r.second] / std::max(n_on, 1));
    }

    llama_sampler_free(smpl);
    llama_free(ctx);
    llama_model_free(model);
    llama_backend_free();
    return 0;
}
