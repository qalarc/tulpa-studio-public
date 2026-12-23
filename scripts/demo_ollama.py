#!/usr/bin/env python3
"""demo_ollama.py — a tiny fake Ollama + media studio, for UI work with no
model in memory.

Standard library only. Serves just enough of two local services for Tulpa
Studio's whole UI to come alive on a machine with nothing installed:

  * Ollama      — /api/version /api/tags /api/ps /api/show /api/chat
                  /api/generate /api/pull /api/delete
  * media studio— /api/status /api/characters

Use it to
  - drive the app as an agent (screenshots, layout checks, smoke tests) with
    zero RAM and zero risk of loading or deleting a real model;
  - take clean screenshots that show no private model tags.

    python3 scripts/demo_ollama.py            # 127.0.0.1:11499
    TULPA_OLLAMA_URL=http://127.0.0.1:11499 \\
    TULPA_MEDIA_STUDIO_URL=http://127.0.0.1:11499 ./launch.sh

Every reply is canned. Model names are placeholders, not real registry tags.
Nothing here talks to a network beyond its own loopback port.
"""
import json
import sys
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from urllib.parse import parse_qs

PORT = int(sys.argv[sys.argv.index("--port") + 1]) if "--port" in sys.argv else 11499

GLM_INFO = {
    "general.architecture": "glm4moelite",
    "general.license": "mit",
    "glm4moelite.context_length": 202752,
    "glm4moelite.block_count": 47,
    "glm4moelite.attention.head_count": 20,
    "glm4moelite.attention.head_count_kv": 20,
    "glm4moelite.attention.key_length": 256,
    "glm4moelite.attention.value_length": 256,
    "glm4moelite.attention.key_length_mla": 576,
    "glm4moelite.expert_count": 64,
    "glm4moelite.expert_used_count": 4,
    "glm4moelite.embedding_length": 2048,
    "glm4moelite.rope.freq_base": 1000000,
}
GLM_DETAILS = {
    "parent_model": "",
    "format": "gguf",
    "family": "glm4",
    "families": ["glm4", "llama"],
    "parameter_size": "30B",
    "quantization_level": "Q4_K_M",
}
SMALL_INFO = {
    "general.architecture": "llama",
    "general.license": "apache-2.0",
    "llama.context_length": 131072,
    "llama.block_count": 28,
    "llama.attention.head_count": 16,
    "llama.attention.head_count_kv": 4,
    "llama.attention.key_length": 128,
    "llama.attention.value_length": 128,
    "llama.embedding_length": 2048,
    "llama.rope.freq_base": 500000,
}
SMALL_DETAILS = {
    "parent_model": "",
    "format": "gguf",
    "family": "llama",
    "families": ["llama"],
    "parameter_size": "3B",
    "quantization_level": "Q4_K_M",
}

# name → (size bytes, details, model_info, modelfile, capabilities)
MODELS = {
    "glm-4.7-flash:32k": (19_900_000_000, GLM_DETAILS, GLM_INFO,
                          "# Modelfile\nFROM /models/glm-4.7-flash\nPARAMETER num_ctx 32768",
                          ["completion", "tools"]),
    "glm-4.7-flash:my-character": (19_930_000_000, GLM_DETAILS, GLM_INFO,
                                   "# Modelfile\nFROM glm-4.7-flash:32k\nADAPTER /adapters/my-character.gguf\nPARAMETER num_ctx 32768",
                                   ["completion", "tools"]),
    "glm-4.7-flash:storyteller": (19_930_000_000, GLM_DETAILS, GLM_INFO,
                                  "# Modelfile\nFROM glm-4.7-flash:32k\nADAPTER /adapters/storyteller.gguf\nPARAMETER num_ctx 32768",
                                  ["completion", "tools"]),
    "llama3.2:3b": (2_000_000_000, SMALL_DETAILS, SMALL_INFO,
                    "# Modelfile\nFROM /models/llama3.2-3b\nPARAMETER num_ctx 131072",
                    ["completion", "tools"]),
}

REPLY = ("The harbour was already awake when I got there — gulls first, then the "
         "engines. I pulled my coat tighter, counted the boats I knew, and waited "
         "for the one I didn't.")
SCENE_REPLY = json.dumps({"scene": "a figure on a wet harbour wall at first light",
                          "emotion": "neutral",
                          "context": "waiting by the water"})

resident = {}  # tag → bytes
lock = threading.Lock()


def stream_reply(model, prompt, chunk=28):
    text = SCENE_REPLY if "STRICT JSON" in prompt or '"scene"' in prompt else REPLY
    for i in range(0, len(text), chunk):
        yield json.dumps({"model": model, "created_at": _now(),
                          "message": {"role": "assistant", "content": text[i:i + chunk]},
                          "done": False}) + "\n"
        time.sleep(0.02)
    yield json.dumps({"model": model, "created_at": _now(), "done": True,
                      "total_duration": 1_200_000_000, "load_duration": 300_000_000,
                      "prompt_eval_count": 18, "prompt_eval_duration": 210_000_000,
                      "eval_count": len(text.split()), "eval_duration": 650_000_000}) + "\n"


def _now():
    return time.strftime("%Y-%m-%dT%H:%M:%S.000Z", time.gmtime())


class Handler(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def log_message(self, *a):  # quiet
        pass

    def _send(self, obj, status=200, ndjson=False):
        body = (obj if isinstance(obj, str) else json.dumps(obj)).encode()
        self.send_response(status)
        self.send_header("Content-Type", "application/x-ndjson" if ndjson else "application/json")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def _body(self):
        n = int(self.headers.get("Content-Length") or 0)
        raw = self.rfile.read(n).decode() if n else ""
        # JSON first whatever the header says (curl -d sends a form type);
        # then a real urlencoded body (the media studio's generate_image).
        try:
            return json.loads(raw) if raw else {}
        except json.JSONDecodeError:
            return {k: v[0] for k, v in parse_qs(raw).items()} if raw else {}

    def do_GET(self):
        p = self.path.split("?")[0]
        if p == "/api/version":
            return self._send({"version": "0.12.6"})
        if p == "/api/tags":
            with lock:
                models = [{"name": n, "model": n, "size": m[0], "digest": "sha256:" + "0" * 64,
                           "details": {**m[1], "parent_model": ""},
                           "modified_at": _now()} for n, m in MODELS.items()]
            return self._send({"models": models})
        if p == "/api/ps":
            with lock:
                models = [{"name": n, "model": n, "size": MODELS[n][0], "size_vram": 0,
                           "expires_at": _now()} for n in resident]
            return self._send({"models": models})
        if p == "/api/status":
            return self._send({"ok": True, "engine": "demo", "generating": 0})
        if p == "/api/characters":
            return self._send([{"slug": "harbour-keeper", "name": "Harbour Keeper"}])
        return self._send({"error": f"demo server has no route for GET {p}"}, 404)

    def do_DELETE(self):
        return self._send({"error": "demo server never deletes anything"}, 405)

    def do_POST(self):
        p = self.path.split("?")[0]
        b = self._body()
        model = b.get("model", "")
        if p == "/api/show":
            if model not in MODELS:
                return self._send({"error": f"model '{model}' not found"}, 404)
            size, details, info, mf, caps = MODELS[model]
            return self._send({"modelfile": mf, "parameters": "num_ctx 32768",
                               "template": "{{ .Prompt }}", "details": details,
                               "model_info": info, "capabilities": caps,
                               "modified_at": _now()})
        if p == "/api/chat":
            if model not in MODELS:
                return self._send({"error": f"model '{model}' not found"}, 404)
            keep = b.get("keep_alive", "5m")
            with lock:
                (resident.pop(model, None) if keep in (0, "0") else resident.setdefault(model, 0))
            if b.get("stream"):
                self.send_response(200)
                self.send_header("Content-Type", "application/x-ndjson")
                self.send_header("Transfer-Encoding", "chunked")
                self.end_headers()
                for line in stream_reply(model, json.dumps(b.get("messages", ""))):
                    chunk = line.encode()
                    self.wfile.write(f"{len(chunk):x}\r\n".encode() + chunk + b"\r\n")
                    self.wfile.flush()
                self.wfile.write(b"0\r\n\r\n")
                return
            return self._send({"model": model, "created_at": _now(),
                               "message": {"role": "assistant", "content": REPLY},
                               "done": True, "total_duration": 1_200_000_000,
                               "prompt_eval_count": 18, "prompt_eval_duration": 210_000_000,
                               "eval_count": 42, "eval_duration": 650_000_000})
        if p in ("/api/generate", "/api/embeddings"):
            with lock:
                (resident.pop(model, None) if b.get("keep_alive") in (0, "0")
                 else resident.setdefault(model, 0))
            if b.get("stream"):
                return self._send(json.dumps({"model": model, "response": REPLY, "done": True}) + "\n",
                                  ndjson=True)
            return self._send({"model": model, "response": REPLY, "done": True})
        if p == "/api/pull":
            return self._send(json.dumps({"status": "success"}) + "\n", ndjson=True)
        return self._send({"error": f"demo server has no route for POST {p}"}, 404)


if __name__ == "__main__":
    srv = ThreadingHTTPServer(("127.0.0.1", PORT), Handler)
    print(f"demo Ollama + media studio on http://127.0.0.1:{PORT}  "
          f"({len(MODELS)} placeholder models, canned replies, loads nothing)", flush=True)
    try:
        srv.serve_forever()
    except KeyboardInterrupt:
        pass
