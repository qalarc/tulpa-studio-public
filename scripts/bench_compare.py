#!/usr/bin/env python3
"""bench_compare.py — sequential one-at-a-time model benchmark.

Mirrors the app's ▚SHELF compare runner (src-tauri/src/compare.rs):
for each model: load -> generate (stream:false, metrics from the final
line) -> keep_alive:0 unload -> /api/ps confirm. At most ONE bench model
resident at any moment. Writes a markdown report to shelf_exports/.

Usage:
  python3 scripts/bench_compare.py "tag1" "tag2" ...
  PROMPT="your prompt" python3 scripts/bench_compare.py tag1
Options via env: MAX_TOKS (default 256), OLLAMA (default localhost:11434),
  KEEP (keep_alive during gen, default "5m" so the runner stays warm for
  the NEXT model's turn... no — sequential honesty: default 0).
"""

import json
import os
import sys
import time
import urllib.request
import datetime

OLLAMA = os.environ.get("OLLAMA", "http://localhost:11434")
PROMPT = os.environ.get(
    "PROMPT",
    "You are Elias Thorne, a retired lighthouse keeper. In his low, tidal voice, "
    "explain the 2038 problem to a curious teenager who rowed out to the rock.",
)
MAX_TOKS = int(os.environ.get("MAX_TOKS", "256"))
SYSTEM = os.environ.get(
    "SYSTEM",
    "---\nname: Elias Thorne\n---\nYou are Elias Thorne, a man carved from salt air "
    "and memory. You do not rush. Your voice is a low murmur, heavy with the echo of tides.",
)
OUT_DIR = os.path.join(os.path.dirname(__file__), "..", "shelf_exports")


def api(path, payload=None, timeout=900):
    req = urllib.request.Request(
        OLLAMA + path,
        data=json.dumps(payload).encode() if payload is not None else None,
        headers={"Content-Type": "application/json"},
        method="POST" if payload is not None else "GET",
    )
    with urllib.request.urlopen(req, timeout=timeout) as r:
        return json.loads(r.read())


def ps_names():
    try:
        return [m["name"] for m in api("/api/ps", timeout=10)["models"]]
    except Exception:
        return None


def gen(tag, think_false=True):
    payload = {
        "model": tag,
        "messages": ([{"role": "system", "content": SYSTEM}] if SYSTEM else [])
        + [{"role": "user", "content": PROMPT}],
        "stream": False,
        "keep_alive": 0,
        "options": {"num_predict": MAX_TOKS, "temperature": 0.7},
    }
    if think_false:
        payload["think"] = False
    t0 = time.time()
    try:
        return api("/api/chat", payload), time.time() - t0, False
    except urllib.error.HTTPError:
        if think_false:  # the app's 400-retry path: some pulls reject think:false
            return gen(tag, think_false=False)
        raise


def bench(tag):
    print(f"\n=== {tag} ===", flush=True)
    pre = ps_names()
    print(f"  resident before: {pre or 'unknown'}")
    t0 = time.time()
    try:
        d, wall, retried = gen(tag)
    except Exception as e:
        return {"tag": tag, "error": str(e)[:200]}
    total = time.time() - t0
    m = d.get("message", {}).get("content", "")
    ec, ed = d.get("eval_count") or 0, d.get("eval_duration") or 1
    pc, pd = d.get("prompt_eval_count") or 0, d.get("prompt_eval_duration") or 1
    ld = d.get("load_duration") or 0
    row = {
        "tag": tag,
        "decode_tps": ec / (ed / 1e9) if ec else None,
        "prefill_tps": pc / (pd / 1e9) if pc else None,
        "load_s": ld / 1e9,
        "gen_s": ed / 1e9,
        "tokens": ec,
        "wall_s": round(total, 1),
        "think_retry": retried,
        "reply": m.strip(),
    }
    print(
        f"  {row['decode_tps']:.1f} tok/s decode · {row['prefill_tps']:.0f} prefill "
        f"· load {row['load_s']:.1f}s · {ec} toks in {row['gen_s']:.1f}s"
        + (" · think:false retried" if retried else "")
    )
    # unload confirm (the runner's <=20s pattern)
    for _ in range(10):
        time.sleep(2)
        names = ps_names()
        if names is not None and tag not in names:
            print(f"  unload confirmed · resident now: {names or 'none'}")
            break
    else:
        print(f"  unload NOT confirmed in 20s · resident: {ps_names()}")
    return row


def main():
    tags = sys.argv[1:]
    if not tags:
        print("usage: bench_compare.py tag [tag...]")
        sys.exit(1)
    rows = []
    for t in tags:
        rows.append(bench(t))
    os.makedirs(OUT_DIR, exist_ok=True)
    ts = datetime.datetime.now().strftime("%Y%m%d_%H%M%S")
    path = os.path.join(OUT_DIR, f"bench_{ts}.md")
    ok = [r for r in rows if "error" not in r]
    with open(path, "w") as f:
        f.write(f"# bench — {datetime.datetime.now().strftime('%Y-%m-%d %H:%M')}\n\n")
        f.write(f"**prompt** ({MAX_TOKS} max toks): {PROMPT[:180]}\n\n")
        f.write("| model | decode tok/s | prefill tok/s | load s | toks | gen s |\n")
        f.write("|---|---|---|---|---|---|\n")
        for r in ok:
            f.write(
                f"| `{r['tag']}` | {r['decode_tps']:.1f} | {r['prefill_tps']:.0f} | "
                f"{r['load_s']:.1f} | {r['tokens']} | {r['gen_s']:.1f} |\n"
            )
        for r in rows:
            if "error" in r:
                f.write(f"\n**{r['tag']}** — ERROR: {r['error']}\n")
        f.write("\n---\n\n")
        for r in ok:
            f.write(f"\n## {r['tag']}\n\n> {r['reply'][:1200]}\n")
    print(f"\nreport → {os.path.abspath(path)}")
    # machine-readable copy for tooling
    with open(path.replace(".md", ".json"), "w") as f:
        json.dump({"prompt": PROMPT, "max_toks": MAX_TOKS, "rows": rows}, f, indent=1)


if __name__ == "__main__":
    main()
