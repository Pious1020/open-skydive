#!/bin/bash
# Requantize the dense layers of unsloth's DeepSeek-V4.1-Flash-1017 UD-IQ3_XXS GGUF.
# Needs: the UD-IQ3_XXS shards and imatrix_unsloth.gguf_file from
# huggingface.co/unsloth/DeepSeek-V4.1-Flash-1017-GGUF, and a llama.cpp build.
# Output is ~365 GB (source shards: ~368 GB).
set -eu
LLAMA_CPP="${LLAMA_CPP:-$HOME/Developer/llama.cpp-fast}"
SRC="${SRC:-$HOME/models/unsloth/DeepSeek-V4.1-Flash-1017-GGUF}"
OUT="${OUT:-$HOME/models/skyfast/1017-dq4}"
HERE="$(cd "$(dirname "$0")" && pwd)"

uv run -q --no-project --with numpy --with pyyaml --with requests \
    python -I "$HERE/make_types.py" "$SRC/UD-IQ3_XXS" "$LLAMA_CPP" > "$HERE/types_dq.txt"
mkdir -p "$OUT"
# attn_output_a is quantized without the imatrix: the first run with it failed on that tensor.
"$LLAMA_CPP/build/bin/llama-quantize" --allow-requantize --keep-split \
    --imatrix "$SRC/imatrix_unsloth.gguf_file" --exclude-weights attn_output_a \
    --tensor-type-file "$HERE/types_dq.txt" \
    "$SRC/UD-IQ3_XXS/DeepSeek-V4.1-Flash-1017-UD-IQ3_XXS-00001-of-00007.gguf" \
    "$OUT/DeepSeek-V4.1-Flash-1017-dq4.gguf" Q8_0 "$(sysctl -n hw.ncpu)"
