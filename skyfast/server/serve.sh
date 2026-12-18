#!/bin/bash
# Serve DeepSeek-V4.1-Flash-1017 (dense layers requantized, "dq4") with vision and DSpark
# speculative decoding on 127.0.0.1:18080. Reach it from another Mac through an SSH tunnel:
#   ssh -N -L 18080:127.0.0.1:18080 -L 18081:127.0.0.1:18081 <model-host>
# Every path can be overridden from the environment.
set -u
LLAMA_CPP="${LLAMA_CPP:-$HOME/Developer/llama.cpp-fast}"
BIN="$LLAMA_CPP/build/bin/llama-server"
MODEL="${MODEL:-$HOME/models/skyfast/1017-dq4/DeepSeek-V4.1-Flash-1017-dq4-00001-of-00007.gguf}"
SRC="${SRC:-$HOME/models/unsloth/DeepSeek-V4.1-Flash-1017-GGUF}"
LOG="${LOG:-$(dirname "$0")/serve.log}"

export LLAMA_DSV4_HC_MIX=1  # fused hyper-connection mixes (llama.cpp/dsv4-hc-mix.patch)
# keep the 225 GB of weights wired between requests (default 180 s; re-wiring costs ~2 s)
export GGML_METAL_RESIDENCY_KEEP_ALIVE_S=86400
exec "$BIN" \
    -m "$MODEL" \
    --mmproj "$SRC/mmproj-BF16.gguf" \
    -md "$SRC/dspark-DeepSeek-V4.1-Flash-1017-Q8_0.gguf" \
    --spec-type draft-dspark --spec-draft-n-max 6 --spec-draft-p-min 0.6 \
    -fa on -c 65536 -np 1 -b 1024 -ub 1024 \
    --jinja --cache-prompt --chat-template-kwargs '{"thinking_mode":"chat"}' \
    --image-max-tokens "${IMAGE_MAX_TOKENS:-400}" \
    --host 127.0.0.1 --port 18080 \
    "$@" >> "$LOG" 2>&1
