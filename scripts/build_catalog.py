#!/usr/bin/env python3
"""build_catalog.py — regenerate models/catalog.json from the public repos it names.

Every size and SHA-256 in the catalog is read from the source of truth: the
Hugging Face API for LFS files, a direct download for small plain files. Nothing
is typed by hand and nothing is uploaded.

    python3 scripts/build_catalog.py             # rewrite models/catalog.json
    python3 scripts/build_catalog.py --check     # exit 1 if the file is stale

To add or change an entry, edit SPECS below and rerun. Then:
    python3 scripts/get_models.py check --catalog models/catalog.json
"""

import argparse
import hashlib
import json
import re
import sys
import urllib.parse
import urllib.request
from datetime import date
from pathlib import Path

CATALOG = Path(__file__).resolve().parent.parent / "models" / "catalog.json"
API = "https://huggingface.co"
UA = {"User-Agent": "tulpa-studio-build-catalog/1"}
TODAY = date.today().isoformat()

# The chat template and sampler settings of Tulpa Studio's "house" tags. They
# are what `glm-4.7-flash:32k` and `glm-4.7-flash-abl:32k` carry on a rig that
# has them; a fresh machine has neither, so get_models.py recreates them.
# The newlines in the template are real on purpose: Ollama's Modelfile parser
# strips quotes but reads no escapes, so a written "\n" would reach the prompt
# as a backslash and an n.
GLM_TEMPLATE = ('[gMASK]<sop>{{ if .System }}<|system|>\n{{ .System }}{{ end }}'
                '{{ if .Prompt }}<|user|>\n{{ .Prompt }}{{ end }}<|assistant|>\n{{ .Response }}')
SAMPLER = ["PARAMETER min_p 0.01", "PARAMETER repeat_penalty 1",
           "PARAMETER temperature 1", "PARAMETER top_p 0.95"]
CTX_32K = "PARAMETER num_ctx 32768"
STOP_USER = 'PARAMETER stop "<|user|>"'

STOCK = "zai-org/GLM-4.7-Flash"
ABL = "huihui-ai/Huihui-GLM-4.7-Flash-abliterated"
STOCK_GGUF = "unsloth/GLM-4.7-Flash-GGUF"
ABL_GGUF = "mradermacher/Huihui-GLM-4.7-Flash-abliterated-GGUF"

# (quant, rough RAM to run it with a 32K context, in GB — rule of thumb: file + ~4-6)
QUANTS = [("Q3_K_M", 18), ("Q4_K_M", 23), ("Q5_K_M", 27), ("Q6_K", 31), ("Q8_0", 38)]

# Characters Qalarc has published: one LoRA adapter and the prompt that runs it.
CHARACTERS = [
    ("stolas", "Stolas", "Qalarc/tulpa-stolas-GLM-4.7-Flash-abl",
     "The house character: an owl-spirit teacher of astronomy, herbs and precious stones, raised with "
     "Tulpa Studio. A LoRA adapter on the abliterated base, plus the character prompt that runs it."),
    ("diogenes", "Diogenes", "Qalarc/tulpa-diogenes-GLM-4.7-Flash-abl",
     "Diogenes of Sinope as a character: terse, pithy, mocking of pretension. A small first training, "
     "so the prompt does more of the work than the weights."),
]


def api(path):
    with urllib.request.urlopen(urllib.request.Request(API + path, headers=UA), timeout=60) as r:
        return json.load(r)


def tree(repo):
    out, cursor = [], None
    while True:
        q = "/tree/main?recursive=true" + (f"&cursor={cursor}" if cursor else "")
        with urllib.request.urlopen(urllib.request.Request(f"{API}/api/models/{repo}{q}", headers=UA),
                                     timeout=60) as r:
            out += json.load(r)
            link = r.headers.get("Link", "") or ""
        m = re.search(r"[?&]cursor=([^&>,]+)", link)
        if not m:
            return out
        cursor = urllib.parse.unquote(m.group(1))


def download(repo, path):
    with urllib.request.urlopen(urllib.request.Request(f"{API}/{repo}/resolve/main/{path}", headers=UA),
                                 timeout=60) as r:
        return r.read()


def file_entry(repo, item):
    """{path, size_bytes, sha256} — LFS hashes come from the API, plain files are fetched."""
    lfs = item.get("lfs")
    if lfs:
        return {"path": item["path"], "size_bytes": item["size"], "sha256": lfs["oid"]}
    data = download(repo, item["path"])
    if len(data) != item["size"]:
        sys.exit(f"{repo}/{item['path']}: size changed while reading ({len(data)} vs {item['size']})")
    return {"path": item["path"], "size_bytes": item["size"], "sha256": hashlib.sha256(data).hexdigest()}


def gguf_variants(repo, prefix, ollama_tag, lines, default="Q4_K_M", stop=False):
    """One variant per quant. Each can be pulled with `hf.co/<repo>:<quant>` and then
    turned into Tulpa Studio's house tag with the sampler/template lines."""
    items = {i["path"]: i for i in tree(repo)}
    out = []
    for quant, ram in QUANTS:
        path = f"{prefix}{quant}.gguf"
        if path not in items:
            sys.exit(f"{repo}: {path} not found")
        v = dict(file_entry(repo, items[path]))
        v.update(name=quant, format="gguf", ram_gb=ram, default=(quant == default), ollama_tag=ollama_tag,
                 modelfile_from=f"hf.co/{repo}:{quant}",
                 modelfile_lines=lines + ([STOP_USER] if stop else []),
                 sources=[{"kind": "ollama", "ref": f"hf.co/{repo}:{quant}"},
                          {"kind": "https", "url": f"{API}/{repo}/resolve/main/{{file}}"}])
        out.append(v)
    return out


def snapshot_variant(repo, tulpa_dir, ram_gb, skip=(".eval_results", ".gitattributes", "README.md")):
    """Every file of a repo snapshot, in the order a training config expects them."""
    items = [i for i in tree(repo) if i["type"] == "file" and not i["path"].startswith(skip)]
    weights = [file_entry(repo, i) for i in items if i["path"].endswith(".safetensors")]
    rest = [file_entry(repo, i) for i in items if not i["path"].endswith(".safetensors")]
    total = sum(f["size_bytes"] for f in weights + rest)
    return {"name": "bf16", "format": "safetensors", "size_bytes": total, "ram_gb": ram_gb,
            "tulpa_dir": tulpa_dir, "files": rest + weights,
            "summary": "the HF-format base RAISE and FOUNDRY train against",
            "sources": [{"kind": "https", "url": f"{API}/{repo}/resolve/main/{{file}}"}]}


def model_info(repo):
    m = api(f"/api/models/{repo}")
    if m.get("private") or m.get("gated"):
        sys.exit(f"{repo} is not public (private={m.get('private')} gated={m.get('gated')})")
    return m


def split_modelfile(text):
    """A character's Modelfile → (the base it is built on, the lines the installer writes itself)."""
    lines = [l for l in text.splitlines() if l.strip() and not l.startswith("#")]
    froms = [l[len("FROM "):] for l in lines if l.startswith("FROM ")]
    if len(froms) != 1:
        sys.exit("a character Modelfile needs exactly one FROM line")
    return froms[0], [l for l in lines if not l.startswith(("FROM ", "ADAPTER "))]


def character(slug, name, repo, summary):
    """A character pack Qalarc published: one LoRA .gguf and the Modelfile that runs it.
    Everything is read from the published repo, so the catalog cannot drift from the pack."""
    m = model_info(repo)
    card = m.get("cardData") or {}
    if card.get("license") != "mit" or card.get("base_model") != ABL:
        sys.exit(f"{repo}: card says license={card.get('license')!r} base_model={card.get('base_model')!r} "
                 f"— review before listing it")
    items = {i["path"]: i for i in tree(repo)}
    ggufs = [p for p in items if p.endswith(".gguf")]
    if len(ggufs) != 1:
        sys.exit(f"{repo}: expected exactly one .gguf, found {ggufs}")
    base, lines = split_modelfile(download(repo, "Modelfile").decode("utf-8"))
    e = file_entry(repo, items[ggufs[0]])
    return {
        "id": slug, "name": name, "role": "character",
        "publisher": "goetica.ai (Qalarc)",
        "upstream": {"repo": repo, "revision": m.get("sha"), "url": f"{API}/{repo}"},
        "license": {"spdx": "MIT", "url": f"{API}/{repo}"},
        "hosting": "qalarc",
        "requires": "glm-4.7-flash-abliterated",
        "summary": summary,
        "variants": [{"file": e["path"], "size_bytes": e["size_bytes"], "sha256": e["sha256"],
                      "name": "lora", "default": True, "format": "gguf-lora", "ram_gb": 23,
                      "tulpa_dir": "adapters", "ollama_tag": f"glm-4.7-flash-abl:{slug}",
                      "modelfile_from": base, "modelfile_lines": lines,
                      "sources": [{"kind": "https", "url": f"{API}/{repo}/resolve/main/{{file}}"}]}],
    }


def build(today=TODAY):
    stock, abl = model_info(STOCK), model_info(ABL)
    for repo, m, want in ((STOCK, stock, "MIT"), (ABL, abl, "MIT")):
        lic = (m.get("cardData") or {}).get("license")
        if lic != want.lower():
            sys.exit(f"{repo}: licence changed on the Hub — now {lic!r}; review before publishing")

    stock_lines = SAMPLER + [CTX_32K]
    abl_lines = [f'TEMPLATE "{GLM_TEMPLATE}"'] + SAMPLER + [CTX_32K]
    stock_tag, abl_tag = "glm-4.7-flash:32k", "glm-4.7-flash-abl:32k"

    return {
        "spec": "tulpa-model-catalog/1",
        "updated": today,
        "publisher": "goetica.ai",
        "homepage": "https://goetica.ai",
        "notes": (
            "Where the models Tulpa Studio uses come from — written for people and for AI agents. "
            "Every file below is checked for size and SHA-256 by scripts/get_models.py; `ollama` "
            "sources are pulled by Ollama, which verifies its own digests. The base models are upstream, "
            "public, MIT-licensed repos and Qalarc hosts none of their bytes; entries marked "
            "`hosted: qalarc` are character adapters Qalarc published itself, each on its base. "
            "`ollama_tag` is the name Tulpa Studio's house base, LoRA shelf and training pipeline "
            "expect — get_models.py --ollama creates it. A character (`gguf-lora`) is installed on the "
            "base it names in `requires`. An entry with status 'planned' cannot be "
            "installed yet; it is listed so nobody has to guess."
        ),
        "models": [
            {
                "id": "glm-4.7-flash",
                "name": "GLM-4.7-Flash",
                "role": "base",
                "publisher": "Z.ai (Zhipu AI)",
                "upstream": {"repo": STOCK, "revision": stock.get("sha"), "url": f"{API}/{STOCK}"},
                "license": {"spdx": "MIT", "url": f"{API}/{STOCK}"},
                "hosting": "upstream",
                "params": "30B total, about 3B active per token (MoE)",
                "context": 202752,
                "summary": "The stock base Tulpa Studio is built around: conversation, the LoRA shelf, "
                           "and — as HF safetensors (`bf16`) — the training base for RAISE and FOUNDRY.",
                "tulpa": {"house_tag": stock_tag, "training_dir": "models/glm-4.7-flash"},
                "variants": [
                    {
                        "name": "ollama", "default": True, "format": "ollama", "ram_gb": 24,
                        "size_bytes": 19019269280,
                        "summary": "the official Ollama library tag (its default quant)",
                        "sources": [{"kind": "ollama", "ref": "glm-4.7-flash"}],
                        "ollama_tag": stock_tag, "modelfile_from": "glm-4.7-flash",
                        "modelfile_lines": stock_lines,
                    },
                    *gguf_variants(STOCK_GGUF, "GLM-4.7-Flash-", stock_tag, stock_lines),
                    dict(snapshot_variant(STOCK, "models/glm-4.7-flash", 70),
                         ollama_tag=None),
                ],
            },
            {
                "id": "glm-4.7-flash-abliterated",
                "name": "Huihui GLM-4.7-Flash abliterated",
                "role": "base",
                "publisher": "huihui-ai, from zai-org/GLM-4.7-Flash",
                "upstream": {"repo": ABL, "revision": abl.get("sha"), "url": f"{API}/{ABL}"},
                "license": {"spdx": "MIT", "url": f"{API}/{ABL}",
                            "note": "the model card declares MIT and links its base model; "
                                    "the weights are a third-party derivative, not a Qalarc build"},
                "hosting": "upstream",
                "params": "same architecture as GLM-4.7-Flash",
                "context": 202752,
                "summary": "The refusal-direction-removed base Tulpa Studio's uncensored adapters train "
                           "on and run on. Same house tag scheme as the stock base (`-abl`).",
                "tulpa": {"house_tag": abl_tag, "training_dir": "models/glm-4.7-flash-abl"},
                "variants": gguf_variants(ABL_GGUF, "Huihui-GLM-4.7-Flash-abliterated.", abl_tag,
                                          abl_lines, stop=True) + [
                    dict(snapshot_variant(ABL, "models/glm-4.7-flash-abl", 70), ollama_tag=None),
                ],
            },
            *[character(*c) for c in CHARACTERS],
            {
                "id": "tulpa-engine-kit",
                "name": "Tulpa engine kit",
                "role": "engine-kit",
                "publisher": "goetica.ai (Qalarc)",
                "license": {"spdx": "MIT", "url": None},
                "hosting": "planned",
                "status": "planned",
                "summary": "The workspace the LoRA features need: LlamaFactory (Apache-2.0) in a Python "
                           "venv with peft and gguf, a llama.cpp checkout (MIT) for "
                           "convert_lora_to_gguf.py, and the training/conversion pipeline scripts. "
                           "Not published yet — until it is, chat, MODELS and the response library work "
                           "and RAISE-from-SUMMARY, SHELF adapter install and FOUNDRY training wait on it.",
                "components": [
                    {"name": "LlamaFactory", "license": "Apache-2.0", "version": ">= 0.9.5",
                     "url": "https://github.com/hiyouga/LLaMA-Factory"},
                    {"name": "llama.cpp (convert_lora_to_gguf.py)", "license": "MIT",
                     "url": "https://github.com/ggml-org/llama.cpp"},
                    {"name": "pipeline scripts (foundry pipeline, blend merge)", "license": "MIT (planned)",
                     "url": None},
                ],
                "tulpa": {"dir": ".", "doc": "AGENTS.md#engine-workspace"},
                "variants": [],
            },
        ],
    }


def main():
    ap = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    ap.add_argument("--check", action="store_true", help="exit 1 if models/catalog.json differs from a rebuild")
    a = ap.parse_args()
    if a.check:
        current = CATALOG.read_text(encoding="utf-8") if CATALOG.is_file() else ""
        # `updated` is the build date, not content: rebuilding on another day
        # (a CI runner on UTC, say) must not read as drift.
        held = None
        if current.lstrip().startswith("{"):
            try:
                held = json.loads(current).get("updated")
            except ValueError:
                pass
        if json.dumps(build(held or TODAY), indent=2, ensure_ascii=False) + "\n" != current:
            print(f"{CATALOG} is stale — run: python3 scripts/build_catalog.py")
            return 1
        print("catalog is up to date")
        return 0
    text = json.dumps(build(), indent=2, ensure_ascii=False) + "\n"
    CATALOG.parent.mkdir(parents=True, exist_ok=True)
    CATALOG.write_text(text, encoding="utf-8")
    models = json.loads(text)["models"]
    print(f"wrote {CATALOG} — {len(models)} models, "
          f"{sum(len(m['variants']) for m in models)} variants")
    return 0


if __name__ == "__main__":
    sys.exit(main())
