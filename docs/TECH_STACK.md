# TECH STACK

What Tulpa Studio is built on.

- **app** — TULPA STUDIO `v{{VERSION}}`
- **what it is** — the system for training LLMs, inside the Goetica platform
- **backend** — Tauri v2 · Rust command layer (every HTTP call proxied through it)
- **frontend** — vanilla JS / HTML / CSS — no framework
- **rendering** — WebKitGTK (system webview, Linux)
- **local models** — Ollama (`TULPA_OLLAMA_URL`, default `http://localhost:11434`) — chat, tags, pull, residency
- **engine workspace** — the Tulpa engine (`TULPA_WEIGHTS_HOME`): models, adapters, datasets, LoRA conversion, the training pipeline
- **training** — LlamaFactory LoRA pipelines through the engine workspace (local) or RunPod (cloud GPU)
- **scene images** — optional: a Local Media Studio (`TULPA_MEDIA_STUDIO_URL`)
- **spec + material drafting** — optional: Z.AI `glm-4.7-flash`, with your own key
- **configure** — every address and path above is an environment variable — see the README
- **docs** — this table lives in `docs/TECH_STACK.md` (markdown, not code)
- **markdown** — `ui/md.js` — ~90-line dependency-free renderer
- **licence** — MIT · Copyright © goetica.ai (Qalarc)
- **home** — goetica.ai · source and releases on GitHub (Qalarc)
