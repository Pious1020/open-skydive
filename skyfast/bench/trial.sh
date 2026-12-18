#!/bin/bash
# Usage: trial.sh LABEL [extra llama-server args...]
# Starts llama-server on port 18080 with the 1017 model, runs specbench.py, stops the server.
set -u
LABEL="$1"; shift
HERE="$(cd "$(dirname "$0")" && pwd)"
BIN="${LLAMA_CPP:-$HOME/Developer/llama.cpp-fast}/build/bin/llama-server"
M="${MODEL:-$HOME/models/skyfast/1017-dq4/DeepSeek-V4.1-Flash-1017-dq4-00001-of-00007.gguf}"
LOG="$HERE/server_${LABEL}.log"

LLAMA_DSV4_HC_MIX=1 "$BIN" -m "$M" --host 127.0.0.1 --port 18080 -fa on -c 32768 --jinja -np 1 "$@" > "$LOG" 2>&1 &
PID=$!
for _ in $(seq 1 300); do
    if curl -sf http://127.0.0.1:18080/health > /dev/null; then break; fi
    if ! kill -0 "$PID" 2> /dev/null; then echo "server died: $(tail -3 "$LOG")"; exit 1; fi
    sleep 2
done
python3 -I "$HERE/specbench.py" http://127.0.0.1:18080 "$LABEL"
kill "$PID"
wait "$PID" 2> /dev/null
