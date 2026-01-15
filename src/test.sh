#!/usr/bin/env bash

echo "[test] pid: $$ starting at $(date)"


i=0
while true; do
    echo "[out] iter[$i] time=$(date +%T)"
    echo "[err] iter[$i] err" >&2

    if (( i % 100 == 0 )); then
        head -c 8192 </dev/urandom | base64 | head -n 20
        echo "[err] iter[$i] err_if" >&2
        exit 11
    fi
    i=$((i + 1))
    sleep 0.2
done