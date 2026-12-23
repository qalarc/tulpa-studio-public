#!/usr/bin/env python3
"""bench_coding.py — quick coding bench between two (or more) models.

Sequential one-at-a-time (house pattern): load → code task → metrics →
unload-confirm. Three small tasks with expected-substring grading; full
outputs land in shelf_exports/ as a library report.

Usage: python3 scripts/bench_coding.py tag1 tag2 [...]
"""

import json
import os
import sys
import time
import datetime
import urllib.request
import urllib.error

OLLAMA = os.environ.get("OLLAMA", "http://localhost:11434")
OUT_DIR = os.path.join(os.path.dirname(__file__), "..", "shelf_exports")

TASKS = [
    {
        "id": "T1-palindrome",
        "prompt": (
            "Write a Python function is_palindrome(s) that ignores case and "
            "punctuation. Code only, no explanation, under 15 lines."
        ),
        "expect": ["def is_palindrome"],
    },
    {
        "id": "T2-bugfix",
        "prompt": (
            "This function has a bug: def add(a, b): return a - b  — "
            "return ONLY the corrected one-liner."
        ),
        "expect": ["return a + b"],
    },
    {
        "id": "T3-bash",
        "prompt": (
            "Write a bash one-liner that counts total lines across all "
            "*.log files in the current directory. One line only."
        ),
        "expect": ["wc -l"],
    },
]


def api(path, payload=None, timeout=600):
    req = urllib.request.Request(
        OLLAMA + path,
        data=json.dumps(payload).encode() if payload is not None else None,
        headers={"Content-Type": "application/json"},
    )
    with urllib.request.urlopen(req, timeout=timeout) as r:
        return json.loads(r.read())


def gen(tag, prompt):
    payload = {
        "model": tag,
        "messages": [{"role": "user", "content": prompt}],
        "stream": False,
        "keep_alive": 0,
        "options": {"num_predict": 320, "temperature": 0.2},
    }
    payload["think"] = False
    try:
        return api("/api/chat", payload)
    except urllib.error.HTTPError:
        del payload["think"]
        return api("/api/chat", payload)


def ps_names():
    try:
        return [m["name"] for m in api("/api/ps", timeout=10)["models"]]
    except Exception:
        return None


def run_model(tag):
    print(f"\n=== {tag} ===", flush=True)
    results = []
    for t in TASKS:
        t0 = time.time()
        try:
            d = gen(tag, t["prompt"])
        except Exception as e:
            results.append({**t, "error": str(e)[:160], "pass": False})
            print(f"  {t['id']}: ERROR {e}")
            continue
        reply = d.get("message", {}).get("content", "").strip()
        ec, ed = d.get("eval_count") or 0, d.get("eval_duration") or 1
        passed = all(x.lower() in reply.lower() for x in t["expect"])
        results.append(
            {
                **t,
                "reply": reply,
                "pass": passed,
                "tps": ec / (ed / 1e9) if ec else None,
                "secs": round(time.time() - t0, 1),
            }
        )
        print(
            f"  {t['id']}: {'PASS' if passed else 'FAIL'} · "
            f"{(ec / (ed / 1e9)) if ec else 0:.1f} tok/s · {time.time() - t0:.1f}s",
            flush=True,
        )
    # unload confirm
    for _ in range(10):
        time.sleep(2)
        names = ps_names()
        if names is not None and tag not in names:
            break
    return {"tag": tag, "tasks": results, "score": sum(1 for r in results if r["pass"])}


def main():
    tags = sys.argv[1:]
    if not tags:
        print("usage: bench_coding.py tag [tag...]")
        sys.exit(1)
    rows = [run_model(t) for t in tags]
    os.makedirs(OUT_DIR, exist_ok=True)
    ts = datetime.datetime.now().strftime("%Y%m%d_%H%M%S")
    path = os.path.join(OUT_DIR, f"bench_coding_{ts}.md")
    with open(path, "w") as f:
        f.write(
            f"# coding bench — {datetime.datetime.now().strftime('%Y-%m-%d %H:%M')}\n\n"
        )
        f.write(
            "| model | score | T1 palindrome | T2 bugfix | T3 bash |\n|---|---|---|---|---|\n"
        )
        for r in rows:
            marks = {t["id"]: ("✓" if t["pass"] else "✕") for t in r["tasks"]}
            f.write(
                f"| `{r['tag']}` | **{r['score']}/3** | "
                f"{marks.get('T1-palindrome', '—')} | {marks.get('T2-bugfix', '—')} | {marks.get('T3-bash', '—')} |\n"
            )
        for r in rows:
            f.write(f"\n## {r['tag']} — {r['score']}/3\n")
            for t in r["tasks"]:
                f.write(
                    f"\n### {t['id']} {'✓' if t.get('pass') else '✕'}"
                    f"{f' · {t[chr(116) + chr(112) + chr(115)]:.1f} tok/s' if t.get('tps') else ''}\n\n> "
                )
                f.write(
                    ((t.get("reply") or t.get("error") or "").replace("\n", "\n> "))[
                        :1500
                    ]
                    + "\n"
                )
    with open(path.replace(".md", ".json"), "w") as f:
        json.dump({"tasks": TASKS, "rows": rows}, f, indent=1)
    print(f"\nreport → {os.path.abspath(path)}")


if __name__ == "__main__":
    main()
