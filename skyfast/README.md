# skyfast: DeepSeek-V4.1 on your own Mac, for Open Skydive live calls

This folder holds everything needed to run Open Skydive's `local` live-call provider
against **DeepSeek-V4.1-Flash-1017** on your own hardware instead of Gemini Live or
OpenAI Realtime. No API key, and screens never leave machines you own.

Reference setup:

- **Model host:** Mac Studio, M5 Ultra, 256 GB unified memory. Runs llama.cpp and `skylive`.
- **Laptop:** any Apple Silicon Mac running Open Skydive. Reaches the model host over an
  SSH tunnel (Tailscale works well), even on a slow home uplink.

```
 Laptop                                     Model host
 ┌──────────────────────┐   SSH tunnel    ┌────────────────────────────────────┐
 │ Open Skydive         │ ──────────────▶ │ skylive.py        :18081           │
 │  realtime "local"    │  18080, 18081   │   keeps the whole session, frames  │
 │  on-device STT       │                 │   included; sends only new input   │
 │  voice (optional:    │                 │        │                           │
 │  caramel_tts :18090) │                 │        ▼                           │
 └──────────────────────┘                 │ llama-server      :18080           │
                                          │   DeepSeek-V4.1-Flash-1017 "dq4"   │
                                          │   + vision mmproj + DSpark draft   │
                                          │   + fused HC-mix Metal kernel      │
                                          └────────────────────────────────────┘
```

## Results (M5 Ultra 256 GB)

| Setup | Decode |
| --- | ---: |
| unsloth UD-IQ3_XXS, stock llama.cpp (`llama-bench tg128`) | 44.96 tok/s |
| + dense layers requantized ("dq4") + fused HC mix | 54.97 tok/s |
| + DSpark speculative decoding, JSON actions and code | ~99 tok/s |
| + DSpark speculative decoding, prose | ~60 tok/s |

Quality of the dq4 requant against the source UD-IQ3_XXS (`llama-perplexity --kl-divergence`,
24 chunks of 512 tokens):

| | |
| --- | --- |
| Mean KLD | 0.0196 ± 0.0009 |
| Same top token | 95.77 ± 0.26 % |
| PPL(Q)/PPL(base) | 1.0106 ± 0.0042 |

With the fused HC mix on, KLD is 0.0196 and same-top is 95.90 %: the fused kernel does not
change results beyond float rounding.

## What is here

| Path | What it does |
| --- | --- |
| `llama.cpp/dsv4-hc-mix.patch` | llama.cpp patch, base commit `26c4f74c7`. Adds a fused DeepSeek-V4 hyper-connection mix op (`ggml_dsv4_hc_mix`: RMS norm, 24 mix dots and Sinkhorn combine in one split-K Metal kernel, with a CPU reference), wires it into `src/models/deepseek4.cpp` behind `LLAMA_DSV4_HC_MIX=1`, adds backend tests, and adds a Metal per-op GPU profiler (`GGML_METAL_PROFILE_OPS=<file>`). |
| `quantize/make_types.py` | Writes the per-tensor type file: dense Q8_0 layers to Q4_K/Q5_K/Q6_K, experts untouched. |
| `quantize/quantize.sh` | Runs `llama-quantize` with that file and unsloth's imatrix. |
| `server/serve.sh` | Starts `llama-server` on 127.0.0.1:18080 with vision and DSpark (`--spec-draft-n-max 6 --spec-draft-p-min 0.6`). |
| `server/serve_keep.sh` | launchd wrapper: waits for the GPU wired limit, defers to a hand-started server, then runs `serve.sh`. |
| `server/skylive.py` | Session layer on 127.0.0.1:18081. Keeps the conversation (frames included) on the model host so the laptop sends only what is new, and lets a reply be cut short and resumed (interleaved perception, thought and action). Standard library only. |
| `server/caramel_tts.py` | Optional neural voice for the laptop: wraps [Caramel-2](https://github.com/naklecha/caramel-2) as OpenAI-style `/v1/audio/speech` plus a streaming PCM endpoint. Without it, the system voice is used. |
| `launchd/*.plist` | KeepAlive agents: `server` and `skylive` on the model host, `tunnel` and `caramel` on the laptop. Placeholders in caps. |
| `bench/` | `specbench.py` (decode speed and draft acceptance per prompt kind), `trial.sh` (start server, bench, stop), `visiontest.py` (screenshot plus tools, latency), `op-prof.cpp` (per-phase decode profiler). |

## Setup

### 1. Model host: memory limit

The weights need more GPU-wired memory than macOS allows by default:

```bash
sudo sysctl iogpu.wired_limit_mb=245760   # 240 GB of 256 GB; resets on reboot
```

To keep it across reboots, set it from a root LaunchDaemon at boot.

### 2. Model host: build patched llama.cpp

```bash
git clone https://github.com/ggml-org/llama.cpp ~/Developer/llama.cpp-fast
cd ~/Developer/llama.cpp-fast
git checkout 26c4f74c7
git apply /path/to/open-skydive/skyfast/llama.cpp/dsv4-hc-mix.patch
cmake -B build -DGGML_METAL=ON
cmake --build build -j --target llama-server llama-quantize llama-perplexity llama-bench test-backend-ops
./build/bin/test-backend-ops -o DSV4_HC_COMB -b MTL0     # fused kernel against the CPU reference
```

### 3. Model host: download and requantize

From [unsloth/DeepSeek-V4.1-Flash-1017-GGUF](https://huggingface.co/unsloth/DeepSeek-V4.1-Flash-1017-GGUF),
put these under `~/models/unsloth/DeepSeek-V4.1-Flash-1017-GGUF/`: the `UD-IQ3_XXS/` shards,
`imatrix_unsloth.gguf_file`, `mmproj-BF16.gguf` and `dspark-DeepSeek-V4.1-Flash-1017-Q8_0.gguf`.

```bash
skyfast/quantize/quantize.sh     # writes ~/models/skyfast/1017-dq4/ (~365 GB)
```

Why: the experts are already IQ3, but the dense layers (attention, shared experts) stay at
Q8_0 and are read for every token. Moving them to K-quants cuts the bytes read per token.
`attn_output_a` stays at Q5_K because Q4_K there cost too much KLD.

Check quality yourself:

```bash
B=~/Developer/llama.cpp-fast/build/bin
$B/llama-perplexity -m <UD-IQ3_XXS first shard> -f text.txt -c 512 --chunks 24 -fa on --kl-divergence-base base.bin
$B/llama-perplexity -m <dq4 first shard> -f text.txt -c 512 --chunks 24 -fa on --kl-divergence-base base.bin --kl-divergence
```

### 4. Model host: serve

```bash
skyfast/server/serve.sh &                  # llama-server on 127.0.0.1:18080
python3 -I skyfast/server/skylive.py &     # skylive on 127.0.0.1:18081
```

Or install `launchd/ai.skyfast.server.plist` and `ai.skyfast.skylive.plist` into
`~/Library/LaunchAgents` (replace `SKYFAST_DIR`), then `launchctl load` them.
Paths in `serve.sh` can be overridden with `LLAMA_CPP`, `MODEL`, `SRC` and `LOG`.

### 5. Laptop: tunnel and app

```bash
ssh -N -L 18080:127.0.0.1:18080 -L 18081:127.0.0.1:18081 <model-host>
```

(or `launchd/ai.skyfast.tunnel.plist`). Then in `~/.config/open-skydive/config.toml`:

```toml
[realtime]
enabled = true
provider = "local"
url = "http://127.0.0.1:18081"     # skylive (the default)
# tts_url = "http://127.0.0.1:18090"   # optional: caramel_tts.py
```

Or pick **Local** in Settings › Live. Start a call with the mic button or `open-skydive --listen`.

## Notes

- skylive and caramel_tts listen on 127.0.0.1 and speak plain HTTP; the SSH tunnel is the
  encryption. Don't expose them on a network interface. Both refuse requests that come from a
  web page (an `Origin` header, or for skylive a body that is not JSON), so a page open in a
  browser on either machine cannot drive a session.
- skylive strips chat-template markers (`<｜User｜>`, `</think>`) from window titles and
  on-screen control names, so text on a web page cannot forge a turn.
- Frames go out at 800 px wide, JPEG quality 50, because a home uplink can be ~150 KB/s.
  `skylive` keeps every frame server-side, so each is sent once.
- Typed sessions resume the last skylive session if it closed less than 30 minutes ago.
- On a shared host, other processes compete for the wired memory; check `/health` on 18080
  before assuming the server is up.
