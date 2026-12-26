#!/usr/bin/env python3
"""get_models.py — list and install the models Tulpa Studio uses.

Reads a model catalog (models/catalog.json in this repo, or any URL or path
given with --catalog). For the thing you name it resolves where the file comes
from, downloads it with resume, checks the size and the SHA-256, and — when
asked — imports it into Ollama under the name Tulpa Studio expects.

Standard library only. Nothing is pulled, downloaded or overwritten unless you
name it on the command line.

    python3 scripts/get_models.py list
    python3 scripts/get_models.py list --json
    python3 scripts/get_models.py check                          # validate a catalog
    python3 scripts/get_models.py install glm-4.7-flash            # default variant
    python3 scripts/get_models.py install glm-4.7-flash@Q4_K_M
    python3 scripts/get_models.py install glm-4.7-flash --dry-run  # the plan only
    python3 scripts/get_models.py install glm-4.7-flash --ollama   # + ollama create
    python3 scripts/get_models.py verify models/foo.gguf --expect glm-4.7-flash@Q4_K_M
    python3 scripts/get_models.py verify models/foo.gguf --sha256 <hex>

A variant may offer several kinds of source; they are tried in this order:

    ollama    `ollama pull <ref>` — Ollama checks its own digests.
    https     direct download(s), resumable (Hugging Face resolve URLs work).
    torrent   a magnet link; needs a torrent client on PATH (aria2c or
              transmission-cli). Never the only way to get a file.

Environment: TULPA_CATALOG_URL (default catalog), TULPA_MODELS_DIR (where
files land), TULPA_WEIGHTS_HOME (a catalog entry's `tulpa_dir` is resolved
under it), TULPA_SIGNING_PUBKEY (minisign public key — a signed catalog is
verified when `minisign` is installed).

Catalog format (spec "tulpa-model-catalog/1"): see models/catalog.json. A
variant with "format": "gguf-lora" is a character adapter: a small file that
rides on a base tag (`modelfile_from`), installed with `--ollama` as
`FROM <base>` + `ADAPTER <file>`. Its model names the base entry in `requires`.
"""

import argparse
import hashlib
import json
import os
import re
import shutil
import subprocess
import sys
import tempfile
import urllib.error
import urllib.request
from pathlib import Path

DEFAULT_CATALOG_URL = "https://raw.githubusercontent.com/qalarc/tulpa-studio-public/main/models/catalog.json"
REPO_CATALOG = Path(__file__).resolve().parent.parent / "models" / "catalog.json"
USER_AGENT = "tulpa-studio-get-models/1"
CHUNK = 1 << 20
PROGRESS_EVERY = 256          # chunks (MiB) between progress lines
SOURCE_ORDER = {"ollama": 0, "https": 1, "torrent": 2}
TORRENT_CLIENTS = {"aria2c": ["--seed-time=0", "--file-allocation=none", "-d"],
                   "transmission-cli": ["-w"]}


class CatalogError(Exception):
    pass


# ----------------------------------------------------------------- catalog --

def resolve_catalog(spec):
    """A path or URL. Without one: env var, then the repo copy, then the live catalog."""
    if spec:
        return spec
    env = os.environ.get("TULPA_CATALOG_URL")
    if env:
        return env
    return str(REPO_CATALOG) if REPO_CATALOG.is_file() else DEFAULT_CATALOG_URL


def read_text(spec):
    if re.match(r"^https?://", spec):
        req = urllib.request.Request(spec, headers={"User-Agent": USER_AGENT})
        with urllib.request.urlopen(req, timeout=30) as r:
            return r.read().decode("utf-8")
    return Path(spec).read_text(encoding="utf-8")


def load_catalog(spec):
    text = read_text(spec)
    try:
        cat = json.loads(text)
    except json.JSONDecodeError as e:
        raise CatalogError(f"{spec} is not valid JSON: {e}")
    if cat.get("spec") != "tulpa-model-catalog/1":
        raise CatalogError(f"{spec}: unsupported catalog spec {cat.get('spec')!r}")
    models = cat.get("models")
    if not isinstance(models, list):
        raise CatalogError(f"{spec}: no 'models' list")
    ids = [m.get("id") for m in models]
    dupes = sorted({i for i in ids if ids.count(i) > 1})
    if dupes:
        raise CatalogError(f"{spec}: duplicate model ids {dupes}")
    for m in models:
        # a planned entry is a promise written down: it has no variants yet
        if not m.get("variants") and m.get("status") != "planned":
            raise CatalogError(f"{spec}: {m.get('id')} lists no variants")
    check_signature(cat, text)
    return cat


def check_signature(cat, text):
    """A signature only means something against a key from outside the catalog."""
    sig = cat.get("sig")
    if not sig:
        return
    key = os.environ.get("TULPA_SIGNING_PUBKEY")
    tool = shutil.which("minisign")
    if not key or not tool:
        print("note: the catalog is signed, but "
              + ("TULPA_SIGNING_PUBKEY is not set" if not key else "minisign is not installed")
              + " — signature NOT checked (file hashes are still checked)", file=sys.stderr)
        return
    with tempfile.TemporaryDirectory() as d:
        body = Path(d) / "catalog.json"
        body.write_text(text, encoding="utf-8")
        sigf = Path(d) / "catalog.minisig"
        sigf.write_text(sig if sig.endswith("\n") else sig + "\n", encoding="utf-8")
        r = subprocess.run([tool, "-Vm", str(body), "-P", key, "-x", str(sigf)],
                           capture_output=True, text=True)
    if r.returncode != 0:
        raise CatalogError(f"catalog signature FAILED verification: {r.stderr.strip()}")
    print("catalog signature verified", file=sys.stderr)


def find(cat, ref):
    """'id' or 'id@variant' → (model, variant or None)."""
    model_id, _, variant = ref.partition("@")
    for m in cat["models"]:
        if m.get("id") == model_id:
            if not variant:
                return m, None
            v = next((x for x in m["variants"] if x.get("name") == variant), None)
            if v is None:
                names = ", ".join(x.get("name", "?") for x in m["variants"])
                raise CatalogError(f"{model_id} has no variant '{variant}' (has: {names})")
            return m, v
    raise CatalogError(f"no model '{model_id}' in the catalog — run: get_models.py list")


def default_variant(model):
    return next((v for v in model["variants"] if v.get("default")), model["variants"][0])


def sources_of(model, variant):
    return sorted(list(variant.get("sources", [])) + list(model.get("sources", [])),
                  key=lambda s: SOURCE_ORDER.get(s.get("kind"), 9))


def files_of(variant):
    """The files a file-download must produce: one entry when the variant is a single file."""
    files = variant.get("files")
    if files:
        return files
    return [{"path": variant.get("file", "model.bin"),
             "size_bytes": variant.get("size_bytes"), "sha256": variant.get("sha256")}]


def size_of(variant):
    if variant.get("size_bytes") is not None:
        return variant["size_bytes"]
    return sum(f.get("size_bytes") or 0 for f in files_of(variant))


def ram_of(model, variant):
    return (variant or {}).get("ram_gb", model.get("min_ram_gb"))


def license_of(model):
    lic = model.get("license")
    return lic.get("spdx") if isinstance(lic, dict) else lic


def human(n):
    if n is None:
        return "?"
    for unit in ("B", "KiB", "MiB", "GiB", "TiB"):
        if n < 1024 or unit == "TiB":
            return f"{n:.0f} {unit}" if unit == "B" else f"{n:.1f} {unit}"
        n /= 1024.0


# ------------------------------------------------------------------- plan --

def plan(model, variant):
    """What an install would do. The same object feeds --dry-run and --json."""
    v = variant or default_variant(model)
    steps = []
    for s in sources_of(model, v):
        kind = s.get("kind")
        if kind == "ollama":
            steps.append({"kind": "ollama", "command": ["ollama", "pull", s["ref"]]})
        elif kind == "https":
            steps.append({"kind": "https",
                          "urls": [s["url"].replace("{file}", f["path"]) for f in files_of(v)]})
        elif kind == "torrent":
            steps.append({"kind": "torrent", "magnet": s["magnet"]})
    return {"id": model["id"], "name": model.get("name"), "variant": v.get("name"),
            "format": v.get("format"), "size_bytes": size_of(v), "ram_gb": ram_of(model, v),
            "license": license_of(model), "hosting": model.get("hosting", "upstream"),
            "ollama_tag": v.get("ollama_tag"), "modelfile_from": v.get("modelfile_from"),
            "modelfile_lines": v.get("modelfile_lines") or [],
            "lora": v.get("format") == "gguf-lora", "requires": model.get("requires"),
            "tulpa_dir": (v.get("tulpa_dir") or (model.get("tulpa") or {}).get("training_dir")),
            "files": [{k: f[k] for k in ("path", "size_bytes", "sha256") if k in f} for f in files_of(v)]
            if any(s.get("kind") in ("https", "torrent") for s in sources_of(model, v)) else [],
            "steps": steps}


def is_planned(model):
    return model.get("status") == "planned"


# ------------------------------------------------------------------- list --

def first_source(model, variant, kind):
    return next((s for s in sources_of(model, variant) if s.get("kind") == kind), None)


def hint(model, variant):
    s = first_source(model, variant, "ollama")
    if s:
        return f"ollama pull {s['ref']}"
    s = first_source(model, variant, "https")
    if s:
        files = files_of(variant)
        if "{file}" not in s["url"] or len(files) < 2:
            return s["url"].replace("{file}", files[0]["path"])
        return f"{len(files)} files · {s['url']}"
    s = first_source(model, variant, "torrent")
    return s["magnet"][:60] + "…" if s else "(no source yet)"


def cmd_list(args):
    cat = load_catalog(resolve_catalog(args.catalog))
    if args.json:
        json.dump(cat, sys.stdout, indent=2)
        print()
        return 0
    print(f"catalog {cat['spec']} — updated {cat.get('updated', '?')} — {len(cat['models'])} model(s)")
    if cat.get("notes"):
        print(f"  {cat['notes']}")
    for m in cat["models"]:
        print(f"\n{m['id']} — {m.get('name', m['id'])}")
        if is_planned(m):
            print(f"  role: {m.get('role', '?')} · license: {license_of(m) or '?'} · "
                  "status: planned — not downloadable yet")
            if m.get("summary"):
                print(f"  {m['summary']}")
            continue
        ram = ram_of(m, None)
        print(f"  role: {m.get('role', '?')} · license: {license_of(m) or '?'} · "
              f"hosted: {m.get('hosting', 'upstream')}"
              + (f" · min RAM: {ram} GB" if ram else ""))
        if m.get("requires"):
            print(f"  needs: {m['requires']} — the base model this adapter rides on")
        if m.get("summary"):
            print(f"  {m['summary']}")
        for v in m["variants"]:
            mark = "*" if v is default_variant(m) and len(m["variants"]) > 1 else " "
            print(f" {mark} {v.get('name', '?'):<14} {human(size_of(v)):>10}"
                  + (f"  ~{v.get('ram_gb')} GB RAM" if v.get("ram_gb") else "")
                  + f"   {hint(m, v)}")
    print("\n* = default · install: python3 scripts/get_models.py install <id>[@<variant>]")
    return 0


# -------------------------------------------------------------- downloading --

def sha256_file(path):
    h = hashlib.sha256()
    with open(path, "rb") as f:
        for block in iter(lambda: f.read(CHUNK), b""):
            h.update(block)
    return h.hexdigest()


def fetch(url, dest, size=None, sha256=None, log=print):
    """Download url → dest. A finished dest is checked and kept; a leftover dest.part is resumed."""
    dest = Path(dest)
    if dest.is_file() and (size is not None or sha256):
        got, digest = dest.stat().st_size, sha256_file(dest)
        if (size is None or got == size) and (not sha256 or digest == sha256.lower()):
            log(f"  {dest.name}: already here — sha256 ok")
            return dest
        raise CatalogError(f"{dest} exists but does not match the catalog (have {got} bytes, "
                           f"sha256 {digest[:16]}…). Nothing was overwritten — move it aside, "
                           "or install elsewhere with --dest.")
    dest.parent.mkdir(parents=True, exist_ok=True)
    part = dest.with_name(dest.name + ".part")
    have = part.stat().st_size if part.is_file() else 0
    h = hashlib.sha256()
    if have:
        with open(part, "rb") as f:
            for block in iter(lambda: f.read(CHUNK), b""):
                h.update(block)
    if size and have >= size:
        return _finish(part, dest, size, sha256, h, log)
    headers = {"User-Agent": USER_AGENT}
    if have:
        headers["Range"] = f"bytes={have}-"
    try:
        r = urllib.request.urlopen(urllib.request.Request(url, headers=headers), timeout=60)
    except urllib.error.HTTPError as e:
        if e.code == 416:                     # server says: nothing left to send
            return _finish(part, dest, size, sha256, h, log)
        raise
    with r:
        append = bool(have) and (getattr(r, "status", None) or r.getcode()) == 206
        if not append:
            have, h = 0, hashlib.sha256()
        log(f"  {url}")
        log(f"    {'resuming at ' + human(have) if append else 'downloading'}"
            + (f' {human(size)}' if size else ""))
        with open(part, "ab" if append else "wb") as f:
            done, n = have, 0
            for block in iter(lambda: r.read(CHUNK), b""):
                f.write(block)
                h.update(block)
                done += len(block)
                n += 1
                if size and n % PROGRESS_EVERY == 0:
                    log(f"    {100.0 * done / size:5.1f}%")
    return _finish(part, dest, size, sha256, h, log)


def _finish(part, dest, size, sha256, h, log):
    got = part.stat().st_size
    digest = h.hexdigest()
    if size is not None and got != size:
        more = "Run the same command again to resume." if got < size else \
            "The .part is larger than expected — it is stale; remove it and run again."
        raise CatalogError(f"{part.name}: incomplete — have {got} bytes, expected {size}. {more}")
    if sha256 and digest != sha256.lower():
        raise CatalogError(f"{part.name}: SHA-256 MISMATCH\n    expected {sha256}\n    got      {digest}\n"
                           "    The file was kept as .part for inspection; nothing was installed.")
    if sha256:
        log(f"    sha256 ok  {digest[:16]}…")
    part.replace(dest)
    return dest


def run(cmd, log=print):
    log("  $ " + " ".join(cmd))
    return subprocess.run(cmd).returncode


def tag_exists(tag):
    """Does Ollama already have this tag? False when ollama is not installed."""
    return shutil.which("ollama") is not None and \
        subprocess.run(["ollama", "show", tag], capture_output=True).returncode == 0


def base_hint(cat, model, variant):
    """How to install the base an adapter waits for: its catalog id, with --ollama only when the
    adapter rides on a house tag that only --ollama creates."""
    req = model.get("requires") or variant.get("modelfile_from")
    base = next((m for m in cat["models"] if m.get("id") == req), None)
    house = default_variant(base).get("ollama_tag") if base and base.get("variants") else None
    return req + (" --ollama" if house and house == variant.get("modelfile_from") else "")


def dest_dir_for(tulpa_dir, args):
    """--dest, else TULPA_MODELS_DIR, else the entry's tulpa_dir under TULPA_WEIGHTS_HOME (or ./), else ./models."""
    if args.dest:
        return Path(args.dest)
    env = os.environ.get("TULPA_MODELS_DIR")
    if env:
        return Path(env)
    weights = os.environ.get("TULPA_WEIGHTS_HOME")
    if tulpa_dir:
        return Path(weights) / tulpa_dir if weights else Path.cwd() / tulpa_dir
    return Path.cwd() / "models"


def cmd_install(args):
    out = (lambda s: print(s, file=sys.stderr)) if args.json else print
    cat = load_catalog(resolve_catalog(args.catalog))
    model, variant = find(cat, args.ref)
    if is_planned(model):
        print(f"{model['id']} is planned but not published yet — nothing to install.", file=sys.stderr)
        return 1
    v = variant or default_variant(model)
    p = plan(model, v)
    if args.dry_run:
        out(f"{model['id']}@{v.get('name')} — {human(p['size_bytes'])} · license {p['license'] or '?'}"
            + (f" · ~{p['ram_gb']} GB RAM" if p.get("ram_gb") else ""))
        out("dry run — nothing is downloaded or changed. The plan:")
        for s in p["steps"]:
            if len(s.get("urls", [])) > 3:
                s = {**s, "urls": s["urls"][:3] + [f"… +{len(s['urls']) - 3} more; every file is in the catalog"]}
            out("  " + json.dumps(s))
        if p["ollama_tag"] and p["modelfile_lines"]:
            head = (f"FROM {p['modelfile_from']} + ADAPTER <the downloaded adapter>" if p["lora"]
                    else f"FROM {p['modelfile_from'] or '<the downloaded .gguf>'}")
            out(f"  with --ollama: ollama create {p['ollama_tag']} -f <Modelfile: {head}"
                f" + {len(p['modelfile_lines'])} PARAMETER/TEMPLATE/SYSTEM line(s)>")
        if p["requires"]:
            out(f"  needs the base model '{p['requires']}' in Ollama first")
        if args.json:
            json.dump({"dry_run": True, **p}, sys.stdout, indent=2)
            print()
        return 0

    dest_dir = dest_dir_for(p["tulpa_dir"], args)
    via, installed_files, pulled = None, [], None
    for s in sources_of(model, v):
        kind = s.get("kind")
        if kind == "ollama":
            if not shutil.which("ollama"):
                out("  ollama is not on PATH — skipping the ollama source")
                continue
            out("via Ollama (it verifies its own digests):")
            if run(["ollama", "pull", s["ref"]], out) == 0:
                via, pulled = "ollama", s["ref"]
                break
            out("  ollama pull failed — trying the next source")
        elif kind == "https":
            out("via HTTPS:")
            try:
                for f in files_of(v):
                    installed_files.append(fetch(s["url"].replace("{file}", f["path"]),
                                                 dest_dir / f["path"], f.get("size_bytes"),
                                                 f.get("sha256"), out))
                via = "https"
                break
            except urllib.error.URLError as e:
                out(f"  download failed: {e}")
        elif kind == "torrent":
            tool = next((t for t in TORRENT_CLIENTS if shutil.which(t)), None)
            if not tool:
                out("  no torrent client (aria2c or transmission-cli) — skipping the torrent source")
                continue
            out(f"via torrent ({tool}):")
            if run([tool, *TORRENT_CLIENTS[tool], str(dest_dir), s["magnet"]], out) == 0:
                missing = [f["path"] for f in files_of(v) if not (dest_dir / f["path"]).is_file()]
                if missing:
                    out(f"  the torrent client exited but these are not here yet: {missing}")
                    continue
                via = "torrent"
                installed_files = [dest_dir / f["path"] for f in files_of(v)]
                break
    if via is None:
        out(f"could not install {args.ref} from any source")
        if args.json:
            json.dump({"installed": False, **p}, sys.stdout, indent=2)
            print()
        return 1

    # The name Tulpa Studio expects (`ollama_tag`) is a derived tag: the model
    # that was just pulled or downloaded, plus the catalog's TEMPLATE/PARAMETER lines.
    tag = v.get("ollama_tag")
    imported, kept, needs = False, False, None
    if args.ollama and tag and v.get("modelfile_lines"):
        lora = v.get("format") == "gguf-lora"
        gguf = next((f for f in installed_files if str(f).endswith(".gguf")), None)
        if lora:
            # An adapter rides on a base tag; the file just downloaded is the ADAPTER line.
            head = [f"FROM {v['modelfile_from']}", f"ADAPTER {gguf.resolve()}"] if gguf and v.get("modelfile_from") else None
        elif via == "ollama":
            head = [f"FROM {v.get('modelfile_from') or pulled}"]
        else:
            head = [f"FROM {gguf.resolve()}"] if gguf else None
        if head is None:
            out("  no usable file was downloaded — nothing to import into Ollama")
        elif not shutil.which("ollama"):
            out(f"  ollama is not on PATH — import later: ollama create {tag} -f Modelfile  ({' '.join(head)})")
        elif lora and not tag_exists(v["modelfile_from"]):
            needs = v["modelfile_from"]
            out(f"  {needs} is not in Ollama yet — install the base first "
                f"(get_models.py install {base_hint(cat, model, v)}), then rerun this command; "
                "the adapter file is kept")
        elif tag_exists(tag) and not args.replace_tag:
            # An existing house tag is load-bearing: every shelf adapter is
            # built FROM it. Repointing it is the human's call.
            kept = True
            out(f"  {tag} already exists in Ollama — left as it is "
                "(--replace-tag rebuilds it from this variant)")
        else:
            with tempfile.TemporaryDirectory() as d:
                mf = Path(d) / "Modelfile"
                mf.write_text("\n".join(head + list(v["modelfile_lines"])) + "\n", encoding="utf-8")
                out(f"creating {tag} (the tag Tulpa Studio looks for):")
                imported = run(["ollama", "create", tag, "-f", str(mf)], out) == 0
                if imported:
                    out(f"  done — Tulpa Studio lists it as {tag}")
    if args.json:
        json.dump({"installed": True, "via": via, "ollama_imported": imported, "ollama_tag_kept": kept,
                   "ollama_needs_base": needs,
                   "dir": str(dest_dir), "files": [str(f) for f in installed_files], **p},
                  sys.stdout, indent=2)
        print()
    elif via != "ollama" and not imported:
        out(f"done — files in {dest_dir}")
    return 0


# ---------------------------------------------------------------- checking --

def cmd_check(args):
    """Validate a catalog before it is published."""
    cat = load_catalog(resolve_catalog(args.catalog))
    problems, planned = [], 0
    ids = {m.get("id") for m in cat["models"]}
    for m in cat["models"]:
        if is_planned(m):
            planned += 1
            continue
        if not plan(m, None)["steps"]:
            problems.append(f"{m['id']}: no source on its default variant")
        if m.get("requires") and m["requires"] not in ids:
            problems.append(f"{m['id']}: requires '{m['requires']}', which is not in this catalog")
        for v in m["variants"]:
            srcs = sources_of(m, v)
            if v.get("format") == "gguf-lora" and not (v.get("modelfile_from") and v.get("ollama_tag")):
                problems.append(f"{m['id']}@{v.get('name')}: a gguf-lora needs modelfile_from "
                                "(the base tag it rides on) and ollama_tag")
            if any(s.get("kind") in ("https", "torrent") for s in srcs):
                for f in files_of(v):
                    if not f.get("size_bytes") or not f.get("sha256"):
                        problems.append(f"{m['id']}@{v.get('name')}: {f.get('path')} needs size_bytes and sha256 "
                                        "(it is offered as a file download)")
            for s in srcs:
                kind = s.get("kind")
                if kind == "ollama" and not s.get("ref"):
                    problems.append(f"{m['id']}@{v.get('name')}: ollama source without ref")
                if kind == "https" and not s.get("url", "").startswith("https://"):
                    problems.append(f"{m['id']}@{v.get('name')}: https source must be an https:// URL")
                if kind == "torrent" and not s.get("magnet", "").startswith("magnet:?xt=urn:btih:"):
                    problems.append(f"{m['id']}@{v.get('name')}: torrent source needs a magnet:?xt=urn:btih: link")
                if kind not in SOURCE_ORDER:
                    problems.append(f"{m['id']}@{v.get('name')}: unknown source kind {kind!r}")
    if problems:
        for p in problems:
            print("  " + p, file=sys.stderr)
        print(f"catalog has {len(problems)} problem(s)", file=sys.stderr)
        return 1
    n = len(cat["models"]) - planned
    print(f"catalog ok: {n} model(s) can plan an install"
          + (f", {planned} planned" if planned else ""))
    return 0


# ---------------------------------------------------------------- verifying --

def cmd_verify(args):
    path = Path(args.path)
    if not path.is_file():
        print(f"no such file: {path}")
        return 2
    size = path.stat().st_size
    print(f"{path} — {size} bytes ({human(size)})")
    digest = sha256_file(path)
    want, want_size = args.sha256, None
    if args.expect:
        cat = load_catalog(resolve_catalog(args.catalog))
        model, variant = find(cat, args.expect)
        v = variant or default_variant(model)
        files = files_of(v)
        hit = next((f for f in files if f.get("path") == path.name), files[0])
        want, want_size = hit.get("sha256"), hit.get("size_bytes")
    if want_size is not None and size != want_size:
        print(f"SIZE MISMATCH — expected {want_size} bytes")
        return 1
    print(f"sha256 {digest}")
    if not want:
        print("(no expected hash given — compare it yourself, or pass --expect / --sha256)")
        return 0
    if digest == want.lower():
        print("OK — matches the catalog" if args.expect else "OK — matches")
        return 0
    print(f"MISMATCH — expected {want}")
    return 1


# -------------------------------------------------------------------- main --

def main(argv=None):
    ap = argparse.ArgumentParser(prog="get_models.py",
                                 description="List and install the models Tulpa Studio uses.")
    sub = ap.add_subparsers(dest="cmd", required=True)

    def catalog_arg(p):
        p.add_argument("--catalog", help="catalog path or URL (default: env TULPA_CATALOG_URL, "
                                         "then the repo copy, then the live catalog)")

    c = sub.add_parser("list", help="list the catalog")
    catalog_arg(c)
    c.add_argument("--json", action="store_true", help="print the catalog as JSON")
    c.set_defaults(fn=cmd_list)

    k = sub.add_parser("check", help="validate a catalog (CI runs this on models/catalog.json)")
    catalog_arg(k)
    k.set_defaults(fn=cmd_check)

    i = sub.add_parser("install", help="download or pull a model, verify it, optionally import into Ollama",
                       description="Multi-GB download: rule 2 in AGENTS.md applies — run --dry-run first, "
                                   "and install only when the human asked.")
    i.add_argument("ref", help="<id> or <id>@<variant>")
    catalog_arg(i)
    i.add_argument("--dest", help="where files land (default: env TULPA_MODELS_DIR, else the entry's "
                                  "tulpa_dir under TULPA_WEIGHTS_HOME or ./, else ./models)")
    i.add_argument("--ollama", action="store_true",
                   help="then `ollama create` the house tag Tulpa Studio expects (the catalog's ollama_tag); "
                        "an existing tag is left alone")
    i.add_argument("--replace-tag", action="store_true",
                   help="with --ollama: rebuild the house tag from this variant even if it already exists")
    i.add_argument("--dry-run", action="store_true", help="show the plan; change nothing")
    i.add_argument("--json", action="store_true", help="print the plan / result as JSON")
    i.set_defaults(fn=cmd_install)

    v = sub.add_parser("verify", help="check a file's size and SHA-256 against the catalog",
                       description="Check one file against --expect <id>[@<variant>] in the catalog, "
                                   "or against a hash given with --sha256.")
    v.add_argument("path", help="the file to check")
    v.add_argument("--expect", help="<id> or <id>@<variant> in the catalog")
    v.add_argument("--sha256", help="an expected hash instead of the catalog")
    catalog_arg(v)
    v.set_defaults(fn=cmd_verify)

    args = ap.parse_args(argv)
    try:
        return args.fn(args)
    except CatalogError as e:
        print(f"error: {e}", file=sys.stderr)
        return 1
    except KeyboardInterrupt:
        print("\ninterrupted — the .part file is kept; run the same command to resume", file=sys.stderr)
        return 130
    except (urllib.error.URLError, OSError) as e:
        print(f"error: {e}", file=sys.stderr)
        return 1


if __name__ == "__main__":
    sys.exit(main())
