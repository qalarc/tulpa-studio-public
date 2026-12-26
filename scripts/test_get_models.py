#!/usr/bin/env python3
"""Tests for scripts/get_models.py — standard library only, no network.

    python3 scripts/test_get_models.py
"""

import contextlib
import hashlib
import io
import json
import os
import sys
import tempfile
import threading
import unittest
import urllib.parse
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import get_models as gm  # noqa: E402
import build_catalog  # noqa: E402


class _Handler(BaseHTTPRequestHandler):
    root = Path(".")
    ranges_seen = []

    def log_message(self, *args):
        pass

    def do_GET(self):
        self.hits.append(self.path)
        path = self.root / urllib.parse.unquote(self.path.lstrip("/"))
        if not path.is_file():
            self.send_error(404)
            return
        data = path.read_bytes()
        start = 0
        rng = self.headers.get("Range")
        if rng:
            start = int(rng.split("=", 1)[1].split("-", 1)[0])
            if start >= len(data):
                self.send_error(416)
                return
            self.ranges_seen.append(start)
            self.send_response(206)
            self.send_header("Content-Range", f"bytes {start}-{len(data) - 1}/{len(data)}")
        else:
            self.send_response(200)
        self.send_header("Content-Length", str(len(data) - start))
        self.end_headers()
        self.wfile.write(data[start:])


class serving:
    """Serves a directory over HTTP on a free local port, with Range support."""

    def __init__(self, root):
        self.root = Path(root)

    def __enter__(self):
        handler = type("Handler", (_Handler,), {"root": self.root, "ranges_seen": [], "hits": []})
        self.ranges_seen = handler.ranges_seen
        self.hits = handler.hits
        self.srv = ThreadingHTTPServer(("127.0.0.1", 0), handler)
        threading.Thread(target=self.srv.serve_forever, daemon=True).start()
        return f"http://127.0.0.1:{self.srv.server_address[1]}"

    def __exit__(self, *exc):
        self.srv.shutdown()
        self.srv.server_close()


def sha(data):
    return hashlib.sha256(data).hexdigest()


def entry(model_id, url, data, extra=None, **variant_extra):
    v = {"name": "raw", "format": "bin", "file": f"{model_id}.bin", "size_bytes": len(data),
         "sha256": sha(data), "sources": [{"kind": "https", "url": url}]}
    v.update(variant_extra)
    m = {"id": model_id, "name": model_id, "role": "base", "license": {"spdx": "MIT"},
         "variants": [v]}
    m.update(extra or {})
    return m


def catalog(*models):
    return {"spec": "tulpa-model-catalog/1", "updated": "2026-01-01", "models": list(models)}


class GetModelsTests(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.root = Path(self.tmp.name)
        self.addCleanup(self.tmp.cleanup)
        self.env = {k: os.environ.pop(k, None) for k in
                    ("TULPA_CATALOG_URL", "TULPA_MODELS_DIR", "TULPA_WEIGHTS_HOME", "TULPA_SIGNING_PUBKEY")}
        self.addCleanup(self.restore_env)

    def restore_env(self):
        for k, v in self.env.items():
            if v is not None:
                os.environ[k] = v

    def write_catalog(self, cat, name="catalog.json"):
        p = self.root / name
        p.write_text(json.dumps(cat), encoding="utf-8")
        return str(p)

    def run_main(self, *argv):
        out, err = io.StringIO(), io.StringIO()
        with contextlib.redirect_stdout(out), contextlib.redirect_stderr(err):
            code = gm.main(list(argv))
        return code, out.getvalue(), err.getvalue()

    def fake_ollama(self, *existing_tags):
        """A fake `ollama` first on PATH. It logs its arguments and, for `create`,
        the Modelfile it was given; `show <tag>` answers from the tag list, which
        starts with existing_tags and grows as tags are created. Returns the log path."""
        fake_bin = self.root / "bin"
        fake_bin.mkdir(exist_ok=True)
        log, tags = self.root / "ollama.log", self.root / "ollama.tags"
        tags.write_text("".join(f"{t}\n" for t in existing_tags), encoding="utf-8")
        (fake_bin / "ollama").write_text(
            "#!/bin/sh\n"
            f"echo \"$@\" >> {log}\n"
            f"if [ \"$1\" = show ]; then grep -qxF \"$2\" {tags} && exit 0; exit 1; fi\n"
            f"if [ \"$1\" = create ]; then cat \"$4\" >> {log}; echo \"$2\" >> {tags}; fi\n",
            encoding="utf-8")
        (fake_bin / "ollama").chmod(0o755)
        old_path = os.environ["PATH"]
        os.environ["PATH"] = f"{fake_bin}:{old_path}"
        self.addCleanup(os.environ.__setitem__, "PATH", old_path)
        return log

    # ---- catalog loading ---------------------------------------------------

    def test_loads_a_valid_catalog_and_rejects_bad_ones(self):
        path = self.write_catalog(catalog(entry("a", "http://x/{file}", b"1")))
        self.assertEqual(gm.load_catalog(path)["models"][0]["id"], "a")
        bad = catalog(entry("a", "http://x/{file}", b"1"))
        bad["spec"] = "something-else/9"
        with self.assertRaises(gm.CatalogError):
            gm.load_catalog(self.write_catalog(bad))
        with self.assertRaises(gm.CatalogError):      # duplicate ids
            gm.load_catalog(self.write_catalog(catalog(entry("a", "u", b"1"), entry("a", "u", b"2"))))
        no_variants = catalog({"id": "a"})
        with self.assertRaises(gm.CatalogError):
            gm.load_catalog(self.write_catalog(no_variants))

    # ---- list --------------------------------------------------------------

    def test_list_names_every_model_variant_and_hint(self):
        cat = catalog(entry("glm", "http://x/{file}", b"1234",
                            ollama_tag="glm:q4", sources=[{"kind": "ollama", "ref": "hf.co/o/r:Q4_K_M"},
                                                          {"kind": "https", "url": "http://x/{file}"}]))
        path = self.write_catalog(cat)
        code, out, _ = self.run_main("list", "--catalog", path)
        self.assertEqual(code, 0)
        self.assertIn("glm", out)
        self.assertIn("ollama pull hf.co/o/r:Q4_K_M", out)
        self.assertIn("MIT", out)
        code, out, _ = self.run_main("list", "--catalog", path, "--json")
        self.assertEqual(code, 0)
        self.assertEqual(json.loads(out)["models"][0]["id"], "glm")

    def test_unknown_id_is_a_clean_error(self):
        path = self.write_catalog(catalog(entry("a", "u", b"1")))
        code, out, err = self.run_main("install", "nope", "--catalog", path, "--dry-run")
        self.assertEqual(code, 1)
        self.assertIn("no model 'nope'", err)
        code, out, err = self.run_main("install", "a@missing", "--catalog", path, "--dry-run")
        self.assertEqual(code, 1)
        self.assertIn("has no variant 'missing'", err)

    # ---- plan --------------------------------------------------------------

    def test_dry_run_orders_sources_and_changes_nothing(self):
        cat = catalog(entry("m", "http://x/{file}", b"1", sources=[
            {"kind": "torrent", "magnet": "magnet:?xt=urn:btih:abc"},
            {"kind": "https", "url": "http://x/{file}"},
            {"kind": "ollama", "ref": "hf.co/o/r:Q4_K_M"}]))
        path = self.write_catalog(cat)
        dest = self.root / "dest"
        code, out, _ = self.run_main("install", "m", "--catalog", path, "--dest", str(dest), "--dry-run", "--json")
        self.assertEqual(code, 0)
        plan = json.loads(out)
        self.assertTrue(plan["dry_run"])
        self.assertEqual([s["kind"] for s in plan["steps"]], ["ollama", "https", "torrent"])
        self.assertEqual(plan["steps"][0]["command"], ["ollama", "pull", "hf.co/o/r:Q4_K_M"])
        self.assertFalse(dest.exists())

    # ---- install -----------------------------------------------------------

    def test_https_install_downloads_verifies_and_renames(self):
        data = os.urandom(300_000)
        with serving(self.root) as base:
            (self.root / "m.bin").write_bytes(data)
            path = self.write_catalog(catalog(entry("m", f"{base}/{{file}}", data)))
            dest = self.root / "out"
            code, out, _ = self.run_main("install", "m", "--catalog", path, "--dest", str(dest))
        self.assertEqual(code, 0, out)
        self.assertEqual((dest / "m.bin").read_bytes(), data)
        self.assertFalse((dest / "m.bin.part").exists())
        self.assertIn("sha256 ok", out)

    def test_a_leftover_part_file_is_resumed(self):
        data = os.urandom(400_000)
        srv = serving(self.root)
        with srv as base:
            (self.root / "m.bin").write_bytes(data)
            path = self.write_catalog(catalog(entry("m", f"{base}/{{file}}", data)))
            dest = self.root / "out"
            dest.mkdir()
            (dest / "m.bin.part").write_bytes(data[:150_000])
            code, out, _ = self.run_main("install", "m", "--catalog", path, "--dest", str(dest))
            self.assertEqual(code, 0, out)
            self.assertEqual((dest / "m.bin").read_bytes(), data)
            self.assertIn("resuming at", out)
            self.assertIn(150_000, srv.ranges_seen)

    def test_hash_mismatch_installs_nothing_and_keeps_the_part(self):
        data = os.urandom(50_000)
        with serving(self.root) as base:
            (self.root / "m.bin").write_bytes(data)
            m = entry("m", f"{base}/{{file}}", data)
            m["variants"][0]["sha256"] = "0" * 64
            path = self.write_catalog(catalog(m))
            dest = self.root / "out"
            code, out, err = self.run_main("install", "m", "--catalog", path, "--dest", str(dest))
        self.assertEqual(code, 1)
        self.assertIn("MISMATCH", err)
        self.assertTrue((dest / "m.bin.part").exists())
        self.assertFalse((dest / "m.bin").exists())

    def test_size_mismatch_is_reported_not_installed(self):
        data = os.urandom(50_000)
        with serving(self.root) as base:
            (self.root / "m.bin").write_bytes(data)
            m = entry("m", f"{base}/{{file}}", data)
            m["variants"][0]["size_bytes"] = len(data) + 10
            path = self.write_catalog(catalog(m))
            code, out, err = self.run_main("install", "m", "--catalog", path, "--dest", str(self.root / "out"))
        self.assertEqual(code, 1)
        self.assertIn("incomplete", err)

    def test_a_finished_file_is_kept_and_not_downloaded_again(self):
        data = os.urandom(60_000)
        srv = serving(self.root)
        with srv as base:
            (self.root / "m.bin").write_bytes(data)
            path = self.write_catalog(catalog(entry("m", f"{base}/{{file}}", data)))
            dest = self.root / "out"
            for _ in range(2):
                code, out, _ = self.run_main("install", "m", "--catalog", path, "--dest", str(dest))
                self.assertEqual(code, 0, out)
            self.assertIn("already here — sha256 ok", out)
        self.assertEqual(len(srv.hits), 1)
        self.assertEqual((dest / "m.bin").read_bytes(), data)

    def test_a_file_that_does_not_match_is_never_overwritten(self):
        with serving(self.root) as base:
            (self.root / "m.bin").write_bytes(b"the catalog's bytes")
            path = self.write_catalog(catalog(entry("m", f"{base}/{{file}}", b"the catalog's bytes")))
            dest = self.root / "out"
            dest.mkdir()
            (dest / "m.bin").write_bytes(b"someone else's bytes")
            code, out, err = self.run_main("install", "m", "--catalog", path, "--dest", str(dest))
        self.assertEqual(code, 1)
        self.assertIn("does not match the catalog", err)
        self.assertIn("Nothing was overwritten", err)
        self.assertEqual((dest / "m.bin").read_bytes(), b"someone else's bytes")

    def test_multi_file_variant_uses_the_file_template(self):
        a, b = os.urandom(20_000), os.urandom(30_000)
        with serving(self.root) as base:
            (self.root / "a.safetensors").write_bytes(a)
            (self.root / "b.safetensors").write_bytes(b)
            v = {"name": "bf16", "format": "safetensors", "sources": [{"kind": "https", "url": f"{base}/{{file}}"}],
                 "files": [{"path": "a.safetensors", "size_bytes": len(a), "sha256": sha(a)},
                           {"path": "b.safetensors", "size_bytes": len(b), "sha256": sha(b)}]}
            path = self.write_catalog(catalog({"id": "w", "name": "w", "license": "MIT", "variants": [v]}))
            dest = self.root / "out"
            code, out, _ = self.run_main("install", "w@bf16", "--catalog", path, "--dest", str(dest))
            self.assertEqual(code, 0, out)
            self.assertEqual((dest / "a.safetensors").read_bytes(), a)
            self.assertEqual((dest / "b.safetensors").read_bytes(), b)
            code, out, _ = self.run_main("install", "w", "--catalog", path, "--dest", str(dest), "--dry-run", "--json")
            self.assertEqual(json.loads(out)["size_bytes"], len(a) + len(b))

    def test_a_dead_source_falls_through_to_the_next(self):
        data = os.urandom(10_000)
        with serving(self.root) as base:
            (self.root / "m.bin").write_bytes(data)
            m = entry("m", "", data, sources=[{"kind": "https", "url": f"{base}/missing/{{file}}"},
                                               {"kind": "https", "url": f"{base}/{{file}}"}])
            path = self.write_catalog(catalog(m))
            dest = self.root / "out"
            code, out, _ = self.run_main("install", "m", "--catalog", path, "--dest", str(dest))
            self.assertEqual(code, 0, out)
            self.assertEqual((dest / "m.bin").read_bytes(), data)
            self.assertIn("download failed", out)

    def test_ollama_source_is_used_first_and_run(self):
        log = self.fake_ollama()
        m = entry("m", "http://127.0.0.1:9/{file}", b"1", sources=[
            {"kind": "https", "url": "http://127.0.0.1:9/{file}"},
            {"kind": "ollama", "ref": "hf.co/o/r:Q4_K_M"}])
        path = self.write_catalog(catalog(m))
        code, out, _ = self.run_main("install", "m", "--catalog", path, "--dest", str(self.root / "out"), "--json")
        self.assertEqual(code, 0, out)
        self.assertEqual(json.loads(out)["via"], "ollama")
        self.assertIn("pull hf.co/o/r:Q4_K_M", log.read_text(encoding="utf-8"))

    def test_tulpa_dir_lands_under_the_weights_home(self):
        data = os.urandom(5_000)
        with serving(self.root) as base:
            (self.root / "m.bin").write_bytes(data)
            m = entry("m", f"{base}/{{file}}", data, tulpa_dir="base_models/m-bf16")
            path = self.write_catalog(catalog(m))
            os.environ["TULPA_WEIGHTS_HOME"] = str(self.root / "engine")
            code, out, _ = self.run_main("install", "m", "--catalog", path, "--json")
            self.assertEqual(code, 0, out)
            self.assertEqual(json.loads(out)["dir"], str(self.root / "engine" / "base_models" / "m-bf16"))
            self.assertEqual((self.root / "engine/base_models/m-bf16/m.bin").read_bytes(), data)

    def house(self, lines):
        """A one-variant catalog whose variant carries the given house-tag lines."""
        v = {"name": "Q4_K_M", "format": "gguf", "size_bytes": 10, "ollama_tag": "glm-4.7-flash-abl:32k",
             "modelfile_from": "hf.co/o/r:Q4_K_M", "modelfile_lines": lines,
             "sources": [{"kind": "ollama", "ref": "hf.co/o/r:Q4_K_M"}]}
        return self.write_catalog(catalog({"id": "abl", "name": "abl", "license": "MIT", "variants": [v]}))

    def test_the_house_tag_is_created_after_a_pull(self):
        log = self.fake_ollama()
        path = self.house(["PARAMETER num_ctx 32768"])
        code, out, _ = self.run_main("install", "abl", "--catalog", path, "--dest", str(self.root / "out"), "--ollama")
        self.assertEqual(code, 0, out)
        text = log.read_text(encoding="utf-8")
        self.assertIn("pull hf.co/o/r:Q4_K_M", text)
        self.assertIn("create glm-4.7-flash-abl:32k", text)
        self.assertIn("FROM hf.co/o/r:Q4_K_M\nPARAMETER num_ctx 32768", text)
        # without --ollama the model is pulled and no tag is created
        log.unlink()
        code, out, _ = self.run_main("install", "abl", "--catalog", path, "--dest", str(self.root / "out"))
        self.assertEqual(code, 0, out)
        self.assertNotIn("create", log.read_text(encoding="utf-8"))

    def test_an_existing_house_tag_is_left_alone_unless_told_otherwise(self):
        # Every shelf adapter is built FROM the house tag: repointing it is
        # not something a download does on its own.
        path = self.house(["PARAMETER num_ctx 32768"])
        log = self.fake_ollama("glm-4.7-flash-abl:32k")
        code, out, err = self.run_main("install", "abl", "--catalog", path, "--dest", str(self.root / "out"),
                                       "--ollama", "--json")
        self.assertEqual(code, 0, out)
        res = json.loads(out)
        self.assertEqual((res["installed"], res["ollama_imported"], res["ollama_tag_kept"]), (True, False, True))
        self.assertNotIn("create", log.read_text(encoding="utf-8"))
        self.assertIn("already exists in Ollama — left as it is", err)
        code, out, _ = self.run_main("install", "abl", "--catalog", path, "--dest", str(self.root / "out"),
                                     "--ollama", "--replace-tag", "--json")
        self.assertEqual(code, 0, out)
        self.assertTrue(json.loads(out)["ollama_imported"])
        self.assertIn("create glm-4.7-flash-abl:32k", log.read_text(encoding="utf-8"))

    def test_a_template_reaches_the_modelfile_with_real_newlines(self):
        # Ollama's Modelfile parser strips quotes and reads no escapes: a
        # written \n would reach the prompt as a backslash and an n.
        log = self.fake_ollama()
        path = self.house(['TEMPLATE "<s>{{ .System }}\n{{ .Prompt }}"', 'PARAMETER stop "<|user|>"'])
        code, out, _ = self.run_main("install", "abl", "--catalog", path, "--dest", str(self.root / "out"), "--ollama")
        self.assertEqual(code, 0, out)
        text = log.read_text(encoding="utf-8")
        self.assertIn('FROM hf.co/o/r:Q4_K_M\nTEMPLATE "<s>{{ .System }}\n{{ .Prompt }}"\n'
                      'PARAMETER stop "<|user|>"\n', text)
        self.assertNotIn("\\n", text)

    def test_the_generator_writes_the_house_template_with_real_newlines(self):
        self.assertNotIn("\\n", build_catalog.GLM_TEMPLATE)
        self.assertEqual(build_catalog.GLM_TEMPLATE.count("\n"), 3)
        self.assertTrue(build_catalog.GLM_TEMPLATE.startswith("[gMASK]<sop>{{ if .System }}<|system|>"))
        self.assertTrue(build_catalog.GLM_TEMPLATE.endswith("<|assistant|>\n{{ .Response }}"))

    # ---- character adapters -------------------------------------------------

    def lora_catalog(self, data, base, modelfile_from="glm-4.7-flash-abl:32k"):
        """A base entry and a character adapter that rides on one of its Ollama tags."""
        lora = {"name": "t1", "format": "gguf-lora", "ram_gb": 23, "file": "char.gguf",
                "size_bytes": len(data), "sha256": sha(data), "tulpa_dir": "adapters",
                "ollama_tag": "glm-4.7-flash-abl:char", "modelfile_from": modelfile_from,
                "modelfile_lines": ['PARAMETER stop "<|user|>"', 'SYSTEM "You are a test character."'],
                "sources": [{"kind": "https", "url": f"{base}/{{file}}"}]}
        base_model = {"id": "base-abl", "name": "base", "role": "base", "license": {"spdx": "MIT"},
                      "variants": [{"name": "ollama", "format": "ollama", "ollama_tag": "glm-4.7-flash-abl:32k",
                                    "sources": [{"kind": "ollama", "ref": "hf.co/o/r:Q4_K_M"}]}]}
        char = {"id": "char", "name": "Char", "role": "character", "license": {"spdx": "MIT"},
                "requires": "base-abl", "variants": [lora]}
        return catalog(base_model, char)

    def test_a_character_modelfile_splits_into_base_and_lines(self):
        mf = ('# a comment\nFROM hf.co/o/r:Q4_K_M\nTEMPLATE "x"\nADAPTER ./char.gguf\n'
              'SYSTEM """You are a test."""\n')
        self.assertEqual(build_catalog.split_modelfile(mf),
                         ("hf.co/o/r:Q4_K_M", ['TEMPLATE "x"', 'SYSTEM """You are a test."""']))
        with self.assertRaises(SystemExit):
            build_catalog.split_modelfile("FROM a\nFROM b\n")

    def test_a_character_adapter_rides_on_its_base_tag(self):
        data = os.urandom(70_000)
        with serving(self.root) as base:
            (self.root / "char.gguf").write_bytes(data)
            path = self.write_catalog(self.lora_catalog(data, base))
            os.environ["TULPA_WEIGHTS_HOME"] = str(self.root / "engine")
            log = self.fake_ollama("glm-4.7-flash-abl:32k")
            code, out, err = self.run_main("install", "char", "--catalog", path, "--ollama", "--json")
            self.assertEqual(code, 0, out + err)
            res = json.loads(out)
            self.assertEqual((res["via"], res["ollama_imported"], res["lora"], res["requires"]),
                             ("https", True, True, "base-abl"))
            adapter = (self.root / "engine" / "adapters" / "char.gguf").resolve()
            self.assertEqual(adapter.read_bytes(), data)
            text = log.read_text(encoding="utf-8")
            self.assertIn("create glm-4.7-flash-abl:char -f ", text)
            self.assertIn(f"\nFROM glm-4.7-flash-abl:32k\nADAPTER {adapter}\n"
                          'PARAMETER stop "<|user|>"\nSYSTEM "You are a test character."\n', text)

    def test_an_adapter_waits_for_its_base(self):
        data = os.urandom(70_000)
        with serving(self.root) as base:
            (self.root / "char.gguf").write_bytes(data)
            path = self.write_catalog(self.lora_catalog(data, base))
            log = self.fake_ollama()                      # no base tag yet
            code, out, err = self.run_main("install", "char", "--catalog", path,
                                           "--dest", str(self.root / "out"), "--ollama", "--json")
            self.assertEqual(code, 0, out + err)
            res = json.loads(out)
            self.assertEqual((res["ollama_imported"], res["ollama_needs_base"]),
                             (False, "glm-4.7-flash-abl:32k"))
            self.assertIn("get_models.py install base-abl --ollama", err)
            self.assertNotIn("create", log.read_text(encoding="utf-8"))
            # the plan says the same before anything is downloaded
            code, out, err = self.run_main("install", "char", "--catalog", path, "--dry-run")
            self.assertEqual(code, 0, out + err)
            self.assertIn("ADAPTER <the downloaded adapter>", out)
            self.assertIn("needs the base model 'base-abl'", out)

    def test_the_base_hint_asks_for_the_house_tag_only_when_the_adapter_rides_on_it(self):
        data = b"1"
        with serving(self.root) as base:
            (self.root / "char.gguf").write_bytes(data)
            # on the plain pulled tag: a plain install of the base is enough
            self.fake_ollama()
            cat = self.lora_catalog(data, base, modelfile_from="hf.co/o/r:Q4_K_M")
            code, out, err = self.run_main("install", "char", "--catalog", self.write_catalog(cat),
                                           "--dest", str(self.root / "out"), "--ollama", "--json")
            self.assertEqual(code, 0, out + err)
            self.assertIn("install base-abl), then rerun", err)
            self.assertNotIn("base-abl --ollama", err)

    def test_check_names_an_adapter_that_cannot_be_placed(self):
        bad = self.lora_catalog(b"1", "http://x")
        bad["models"][1]["requires"] = "not-in-this-catalog"
        del bad["models"][1]["variants"][0]["modelfile_from"]
        path = self.write_catalog(bad)
        code, out, err = self.run_main("check", "--catalog", path)
        self.assertEqual(code, 1)
        self.assertIn("requires 'not-in-this-catalog'", err)
        self.assertIn("a gguf-lora needs modelfile_from", err)
        code, out, _ = self.run_main("list", "--catalog", path)
        self.assertIn("needs: not-in-this-catalog — the base model this adapter rides on", out)

    def test_a_planned_entry_is_listed_and_cannot_be_installed(self):
        cat = catalog({"id": "kit", "name": "Tulpa engine kit", "role": "engine-kit", "license": "MIT",
                       "status": "planned", "summary": "not published yet", "variants": []},
                      entry("m", "https://x/{file}", b"1", sources=[{"kind": "ollama", "ref": "o/m"}]))
        path = self.write_catalog(cat)
        code, out, err = self.run_main("install", "kit", "--catalog", path, "--dry-run")
        self.assertEqual(code, 1)
        self.assertIn("planned but not published", err)
        code, out, _ = self.run_main("list", "--catalog", path)
        self.assertEqual(code, 0)
        self.assertIn("status: planned — not downloadable yet", out)
        self.assertIn("not published yet", out)
        code, out, err = self.run_main("check", "--catalog", path)
        self.assertEqual(code, 0, err)
        self.assertIn("1 model(s) can plan an install, 1 planned", out)

    # ---- check -------------------------------------------------------------

    def test_check_passes_a_good_catalog_and_names_what_is_wrong_in_a_bad_one(self):
        data = os.urandom(5_000)
        good = catalog(entry("m", "https://x/{file}", data, sources=[{"kind": "ollama", "ref": "hf.co/o/r:Q4"}]),
                       {"id": "kit", "name": "kit", "license": "MIT",
                        "variants": [{"name": "v1", "sources": [{"kind": "https", "url": "https://x/{file}"}],
                                      "files": [{"path": "a.bin", "size_bytes": 3, "sha256": sha(b"abc")}]}]})
        code, out, err = self.run_main("check", "--catalog", self.write_catalog(good))
        self.assertEqual(code, 0, err)
        self.assertIn("catalog ok: 2 model(s)", out)

        bad = catalog(entry("m", "http://x/{file}", data, sources=[{"kind": "https", "url": "http://x/{file}"}]),
                      {"id": "nosha", "name": "n", "license": "MIT",
                       "variants": [{"name": "v1", "sources": [{"kind": "https", "url": "https://x/{file}"}],
                                     "files": [{"path": "a.bin", "size_bytes": 3, "sha256": ""}]}]},
                      {"id": "nothing", "name": "n", "license": "MIT", "variants": [{"name": "v1"}]})
        code, out, err = self.run_main("check", "--catalog", self.write_catalog(bad))
        self.assertEqual(code, 1)
        self.assertIn("must be an https:// URL", err)
        self.assertIn("a.bin needs size_bytes and sha256", err)
        self.assertIn("nothing: no source", err)

    # ---- verify ------------------------------------------------------------

    def test_verify_against_the_catalog(self):
        data = os.urandom(5_000)
        path = self.write_catalog(catalog(entry("m", "http://x/{file}", data)))
        f = self.root / "m.bin"
        f.write_bytes(data)
        code, out, _ = self.run_main("verify", str(f), "--expect", "m", "--catalog", path)
        self.assertEqual(code, 0)
        self.assertIn("OK — matches the catalog", out)
        f.write_bytes(data + b"x")
        code, out, _ = self.run_main("verify", str(f), "--expect", "m", "--catalog", path)
        self.assertEqual(code, 1)
        self.assertIn("SIZE MISMATCH", out)
        code, out, _ = self.run_main("verify", str(f), "--sha256", sha(data))
        self.assertEqual(code, 1)
        self.assertIn("MISMATCH", out)


if __name__ == "__main__":
    unittest.main(verbosity=1)
