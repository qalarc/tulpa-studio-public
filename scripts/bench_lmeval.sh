#!/usr/bin/env bash
# bench_lmeval.sh — standardized eval: lm-eval-harness over llama-server
# (Vulkan, GPU prefill) for the two abliterated training-base candidates.
# Per model: start llama-server on the local GGUF blob → run MMLU + ARC
# (loglikelihood, 0-shot, limited samples) → stop server → next model.
# Results land in shelf_exports/ for the Comparison Library.
set -u
VENV=~/.venvs/lmeval/bin
SRV=~/tools/llamacpp/llama-b11026/llama-server
PORT=${PORT:-8081}
# reports land in <repo>/shelf_exports unless TULPA_HOME says otherwise
OUT="${TULPA_HOME:-$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)}"/shelf_exports
TS=$(date +%Y%m%d_%H%M%S)
REPORT="$OUT/lmeval_${TS}.md"
LIMIT=${LIMIT:-150}
TASKS=${TASKS:-mmlu,arc_challenge}

echo "# lm-eval (llama-server · Vulkan) — $(date '+%Y-%m-%d %H:%M') · $TASKS · limit $LIMIT" > "$REPORT"

run_one() {
  local nick="$1" gguf="$2" tok="$3"
  echo "=== $nick — starting server ==="
  "$SRV" -m "$gguf" --port "$PORT" -ngl 99 -c 4096 --host 127.0.0.1 \
    > "/tmp/tulpa_jobs/lmserver_${nick}.log" 2>&1 &
  local SPID=$!
  # wait for readiness (up to 3 min — 20 GB loads)
  for _ in $(seq 1 90); do
    curl -s --max-time 2 "http://127.0.0.1:$PORT/health" >/dev/null 2>&1 && break
    sleep 2
  done
  if ! curl -s --max-time 2 "http://127.0.0.1:$PORT/health" >/dev/null 2>&1; then
    echo "server failed for $nick:"; tail -5 "/tmp/tulpa_jobs/lmserver_${nick}.log"
    kill $SPID 2>/dev/null; return
  fi
  echo "server ready — evaluating…"
  local outdir="$OUT/lmeval_${nick}_${TS}"
  "$VENV/lm_eval" --model local-completions \
    --model_args "base_url=http://127.0.0.1:$PORT/v1/completions,model=$nick,tokenizer=$3,num_concurrent=1,tokenized_requests=False,max_retries=2" \
    --tasks "$TASKS" --limit "$LIMIT" \
    --output_path "$outdir" 2>&1 | tail -8
  echo "" >> "$REPORT"; echo "## $nick" >> "$REPORT"
  local j; j=$(find "$outdir" -name results.json 2>/dev/null | head -1)
  [ -n "$j" ] && "$VENV/python" - "$j" >> "$REPORT" <<'PY'
import json, sys
d = json.load(open(sys.argv[1]))
for task, m in sorted(d.get("results", {}).items()):
    for k in ("acc,none", "acc_norm,none", "acc"):
        if k in m:
            print(f"- **{task}**: {m[k]:.4f}"); break
PY
  kill $SPID 2>/dev/null; wait $SPID 2>/dev/null
  echo "$nick done — server stopped"
}

run_one glm47-abl /tmp/tulpa_jobs/glm47_abl.gguf huihui-ai/Huihui-GLM-4.7-Flash-abliterated
run_one ornith35-uncen /tmp/tulpa_jobs/ornith35_uncen.gguf ornith-ai/Ornith-1.5-35B-A3B
echo "report → $REPORT"
