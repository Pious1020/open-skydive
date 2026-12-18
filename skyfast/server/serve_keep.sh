#!/bin/bash
# launchd entry for serve.sh (ai.skyfast.server). While a llama-server already answers on
# 18080 (one started by hand), wait; when it is gone, serve. launchd restarts this if the
# server exits, so a crash comes back on its own.
while curl -s -m 3 -o /dev/null http://127.0.0.1:18080/health; do sleep 30; done
# The weights need a raised GPU wired limit (see README: iogpu.wired_limit_mb). Below it,
# the model loads badly: wait, and say why.
NEED_MB="${NEED_MB:-245760}"
while (( $(sysctl -n iogpu.wired_limit_mb) < NEED_MB )); do
    echo "$(date '+%F %T') iogpu.wired_limit_mb=$(sysctl -n iogpu.wired_limit_mb) < $NEED_MB; waiting (sudo sysctl iogpu.wired_limit_mb=$NEED_MB)"
    sleep 60
done
exec "$(dirname "$0")/serve.sh"
