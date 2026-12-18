"""Write the per-tensor type file for the "dq4" requant of DeepSeek-V4.1-Flash-1017.

The unsloth UD-IQ3_XXS GGUF keeps the dense (non-expert) layers at Q8_0. On decode those
layers are read for every token, so they cost far more bandwidth than their share of the
weights suggests. This keeps every tensor at its source type, except:

  attn_q_b, attn_output_b, ffn_{gate,up,down}_shexp   Q8_0 -> Q4_K
  attn_output_a                                       Q8_0 -> Q5_K (Q4_K hurt KLD)
  attn_q_a, attn_kv                                   Q8_0 -> Q6_K
  output.weight                                       -> Q6_K

Usage: python3 make_types.py SRC_DIR_WITH_GGUF_SHARDS LLAMA_CPP_DIR > types_dq.txt
"""
import glob
import re
import sys

src_dir, llama_cpp = sys.argv[1], sys.argv[2]
sys.path.insert(0, f"{llama_cpp}/gguf-py")
import gguf  # noqa: E402

dense_q4 = re.compile(r"\.(attn_q_b|attn_output_b|ffn_(gate|up|down)_shexp)\.weight$")
dense_q5 = re.compile(r"\.attn_output_a\.weight$")
dense_q6 = re.compile(r"\.(attn_q_a|attn_kv)\.weight$")

counts = {}
for path in sorted(glob.glob(f"{src_dir}/*.gguf")):
    for t in gguf.GGUFReader(path).tensors:
        ty = t.tensor_type.name.lower()
        q8 = t.tensor_type.name == "Q8_0"
        if q8 and dense_q4.search(t.name):
            ty = "q4_k"
        elif q8 and dense_q5.search(t.name):
            ty = "q5_k"
        elif q8 and dense_q6.search(t.name):
            ty = "q6_k"
        elif t.name == "output.weight":
            ty = "q6_k"
        counts[ty] = counts.get(ty, 0) + 1
        print("^" + re.escape(t.name) + "$=" + ty)
print(counts, file=sys.stderr)
