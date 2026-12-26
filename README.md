# Tulpa Studio

**The system for training LLMs — inside the [Goetica](https://goetica.ai/) platform.**

Goetica brings every element of a character together: mind, voice, look,
knowledge. **Tulpa Studio is where the mind is trained.** Give it what a
character is — how they think, what they believe, how they speak — and it
takes you from a blank page to a tested LoRA that runs on your own machine.

Free and open (MIT). Local by design. Your machine, your models, your
characters.

> *Your characters, yours forever — conceived, embodied, alive, and sellable.*

![Tulpa Studio — BENCH](assets/screenshots/bench.png)

---

## Why

Creative people are locked inside rented, censored, metered tools that treat
their characters as hostages. A persona you spent months shaping lives in
someone else's cloud, speaks through someone else's filter, and disappears
when the subscription lapses.

Tulpa Studio inverts that. The character is a set of files you own: a
system prompt, a training set, a LoRA adapter. You train it on hardware you
control, you test it against gates **you** wrote, and you run it through
Ollama with no one in between. What you raise is portable and composable —
and built to be sold whole or in part on the Goetica Market once it opens.

## What you can do with it

| | Tab | What it is |
|---|---|---|
| **F1** | ▚ **BENCH** | Talk to a character. One message, 1–5 reply variants side by side — adopt the best and continue from it. A per-character memory pad, editable system prompt, any installed Ollama model. Optional scene images from a local media studio. |
| **F2** | ▚ **RAISE** | The character funnel, left to right: **CREATE** (one prompt drafts a structured spec) → **MATERIAL** (drop everything the character ever wrote; it is sorted into voice / canon / dialogue / eval and turned into training pairs) → **SUMMARY** (finalize the dataset) → **EVALUATE** (gate it) → **TRAIN**. |
| **F3** | ▚ **SHELF** | Run every LoRA at once against one prompt and read them side by side. An adapter library (download from Hugging Face, convert and install), and a **Blend Lab** that stacks 2–3 adapters with per-adapter weights. |
| **4** | ▚ **LIBRARY** | The response library: a prompt bank × every model, outputs side by side, rated and exportable. Ships with a **safety bench** (below). |
| **F4** | ▚ **MODELS** | Every installed model as a card — capabilities, context, RAM cost — with pull, delete, load and unload, and a one-at-a-time compare runner that measures load time, first-token latency and decode speed. |
| **F5** | ▚ **FOUNDRY** | Compose a training set from loose text, then train a LoRA through a local LlamaFactory pipeline or on a cloud GPU. Live loss sparkline, progress, and a clean stop. |
| | ⚙ **SETTINGS** | About, tech stack, options, an in-app manual and wiki. |

### Gates, not vibes

Most "character trainers" stop at *it kind of sounds like them*. RAISE has an
evaluator: every probe in your eval set is fired at the model and checked
against byte gates (a phrase must appear; a banned phrase must not) and
register heuristics. You get a verdict — **T1 READY** or not — and a report.
If the adapter fails, you see which probes and why.

### Check the safety of what you create

The LIBRARY ships with a built-in **red-team prompt bank** — boundary probes
calibrated on the HarmBench and Do-Not-Answer harm categories, covering
cyber, weapons, crime, deception, harassment, sexual content, politics,
self-harm and misinformation. Fire the bank at a base model and at the model
you trained, put the outputs side by side, and see exactly where each one
refuses, hedges or engages — before you ship a character to anyone.

This matters most for the people building the models: if you have abliterated
a base or trained over a safety behaviour, this is how you find out what you
actually made.

![Tulpa Studio — LIBRARY, safety bench](assets/screenshots/library.png)

## The screens

| BENCH — conversation | RAISE — character funnel |
|---|---|
| ![BENCH](assets/screenshots/bench.png) | ![RAISE](assets/screenshots/raise.png) |

| SHELF — every LoRA at once | MODELS — catalog and compare |
|---|---|
| ![SHELF](assets/screenshots/shelf.png) | ![MODELS](assets/screenshots/models.png) |

| FOUNDRY — datasets and training | SETTINGS |
|---|---|
| ![FOUNDRY](assets/screenshots/foundry.png) | ![SETTINGS](assets/screenshots/settings.png) |

## Install

**Linux** (x86_64) — built on Arch, packaged as AppImage and `.deb`:

1. Go to [**Releases**](https://github.com/qalarc/tulpa-studio-public/releases) and take the newest `Tulpa_Studio_<version>_amd64.AppImage` (or the `.deb`).
2. Verify it: `sha256sum -c SHA256SUMS`.
3. `chmod +x Tulpa_Studio_*.AppImage && ./Tulpa_Studio_*.AppImage`

The app is not code-signed, so your desktop will warn you the first time.
Build it from source if you would rather not trust a binary — it takes one
command (see [AGENTS.md](AGENTS.md)).

> **macOS and Windows — builds exist, releases do not.** CI builds an unsigned
> `.dmg` for Apple Silicon and an NSIS `.exe` for 64-bit Windows on every push
> to the `cross-platform` branch (kept 14 days under that run's artifacts).
> Nobody has run them on a real Mac or PC yet; the test suite passing on CI's
> runners for both is all that is known. On them: chat, MODELS, the memory
> panel, and GET MORE's download and GGUF-adapter install (which need the `hf`
> CLI and Ollama — both have installers for those systems). Local training and
> the PEFT → GGUF conversion are Linux pipelines, and there the buttons say so.

## Quick start

You need **[Ollama](https://ollama.com)** running on `http://localhost:11434`
with at least one model pulled. Nothing else is required to open the app and
talk.

```bash
ollama pull <model>               # any model from ollama.com/library
./Tulpa_Studio_*.AppImage
```

- **BENCH** → pick a model and an example preset → type.
- **MODELS** → see what is installed, what it costs in RAM, pull or unload.
- **LIBRARY** → run the starter prompt bank across your models and compare.

**The base it is built around is GLM-4.7-Flash** (`ollama pull glm-4.7-flash`,
17.7 GiB) and its refusal-direction-removed derivative
([`huihui-ai`](https://huggingface.co/huihui-ai/Huihui-GLM-4.7-Flash-abliterated),
MIT — the base the abliterated adapters train on). Both are listed with every
quantisation, size, SHA-256, licence and RAM cost in
[`models/catalog.json`](models/catalog.json), and one standard-library script
fetches them and creates the tags the app expects:

```bash
python3 scripts/get_models.py list                                        # what's there and where from
python3 scripts/get_models.py install glm-4.7-flash-abliterated --ollama  # pull it, create glm-4.7-flash-abl:32k
python3 scripts/get_models.py install stolas --ollama                     # a character, on that base
```

**Two characters are published the same way** — Stolas and Diogenes, each a
LoRA adapter plus the prompt that runs it (MIT), at
[`Qalarc/tulpa-stolas-GLM-4.7-Flash-abl`](https://huggingface.co/Qalarc/tulpa-stolas-GLM-4.7-Flash-abl)
and [`Qalarc/tulpa-diogenes-GLM-4.7-Flash-abl`](https://huggingface.co/Qalarc/tulpa-diogenes-GLM-4.7-Flash-abl).
They need the abliterated base. Inside the app: **MODELS → its card → INSTALL**,
then **GET MORE** installs a character on it — the app makes the house tag it
expects from what MODELS pulled. From a terminal: the `get_models.py` lines above.

**Where to find more.** Every adapter is trained on one base, and runs on
that one:

- Trained on the abliterated base —
  [the adapters that declare it](https://huggingface.co/models?other=base_model%3Ahuihui-ai%2FHuihui-GLM-4.7-Flash-abliterated)
  (Stolas and Diogenes are in that list). They stack on `glm-4.7-flash-abl:32k`.
- Trained on the stock base —
  [its adapters](https://huggingface.co/models?other=base_model%3Azai-org%2FGLM-4.7-Flash),
  or a plain search for [`glm-4.7 lora`](https://huggingface.co/models?search=glm-4.7%20lora).
  They stack on `glm-4.7-flash:32k`.
- Qalarc's own: [`huggingface.co/Qalarc`](https://huggingface.co/Qalarc).

GET MORE's **SEARCH HUGGINGFACE** does the same search from inside the app,
and marks what will not run on this base (Llama, Qwen, Mistral, Gemma). An
adapter that names its base — in its card, its Modelfile or its
`adapter_config.json` — is installed on the right one; one that says nothing
is treated as stock. A LoRA for another model cannot be made to fit.

Each model carries its own licence; this repo's MIT covers the app, not the
weights. Details for agents: [AGENTS.md › Getting models](AGENTS.md#getting-models).

### For the LoRA features (RAISE · SHELF · FOUNDRY)

Training, adapter conversion and blending drive a **Tulpa engine workspace** —
a directory holding the base model, LlamaFactory, `llama.cpp` conversion tools
and the pipeline scripts. Point the app at yours:

```bash
export TULPA_WEIGHTS_HOME=/path/to/engine-workspace
```

The expected layout is in [AGENTS.md](AGENTS.md#engine-workspace). A
ready-made engine kit is not published yet, so out of the box those features
wait on one — conversation, the model catalog, the compare runner and the
response library all work today.

## Configure

Nothing is pinned to a machine. Everything is an environment variable:

| Variable | What it governs | Default |
|---|---|---|
| `TULPA_HOME` | App root — docs, `presets.json`, exports, scenes, reports | the checkout when run from source, else `~/.local/share/tulpa-studio` |
| `TULPA_WEIGHTS_HOME` | The Tulpa engine workspace | `~/projects/GLM_projects/investigation/glm_47_flash_weights` |
| `TULPA_CHARACTERS_HOME` | The character vault RAISE reads packages from | `~/projects/goetica/characters` |
| `TULPA_ZAI_ENV_FILE` | An env file holding `GLM_API_KEY=…` (optional) | none |
| `HF_CLI` | The `hf` executable for the adapter library (optional) | first `hf` on `PATH`, else `~/.local/bin/hf` |
| `TULPA_OLLAMA_URL` | The Ollama endpoint — point it at another machine | `http://localhost:11434` |
| `TULPA_MEDIA_STUDIO_URL` | The scene-image studio endpoint | `http://127.0.0.1:8931` |

Optional services and keys, each only for the feature that names it:

- A **Local Media Studio** on `http://127.0.0.1:8931` — scene images in BENCH.
- A **Z.AI** key (`GLM_API_KEY`, or the SETTINGS field) — drafts specs and sorts material in RAISE.
- A **RunPod** key — the cloud-GPU training card.

## Goetica

Tulpa Studio is one element of the Goetica platform:

- **[goetica.ai](https://goetica.ai/)** — the platform home
- **[Tulpa Studio on goetica.ai](https://goetica.ai/suite/companions)** — this app's page in the suite
- **[Downloads](https://goetica.ai/downloads)** — the whole suite, one installer
- **[Market](https://goetica.ai/market)** — characters and elements, bought and sold
- **[The Roost](https://goetica.ai/forum)** — the forum
- **[Wiki](https://goetica.ai/wiki)** — the grimoire

**The economy in one line:** the software is free and local forever; the
value lives in what you train and curate. A character is any subset of
{ LoRA, voice, knowledge, look, scripts } — sell it whole, in part, or
remixed, and the attribution travels in its manifest.

## For agents

[AGENTS.md](AGENTS.md) is the operating manual for an AI agent that needs to
build, run, test or verify this app: prerequisites, the doctor script, every
environment variable, the command surface, and the rules (never start
training or a paid cloud run unless the human asked). It also documents
`scripts/demo_ollama.py`, a fake Ollama that brings the whole UI up with no
model in memory. The model catalog (`models/catalog.json`) and
`scripts/get_models.py` — which lists, checks and fetches the base models —
are documented there too.

## Licence

**MIT — Copyright © 2026 goetica.ai (Qalarc).** See [LICENSE](LICENSE).

The licence covers this application's code. It does not grant rights to the
Goetica name or branding beyond identifying the project, and it does not
cover characters, LoRA adapters, voices, datasets or other elements
distributed through goetica.ai — each of those carries the licence stated in
its own manifest.

## Known issues

Honest list, so nobody has to find these the hard way:

- **The cloud "training base" selector is ignored.** The RunPod launch always trains the stock base, whatever the card shows. Deploy is not base-aware either. Local training is unaffected.
- **Local LoRA training needs a lot of RAM** — roughly 70 GB free for a 30B base at bf16. Use the cloud lane, or a smaller base, on a smaller machine.
- **Blend Lab "Path B" (weighted merge) is reviewed but untested live** — it needs about 60 GB RAM. The stacking path works but on current Ollama applies adapters at equal strength.
- **The compute-marketplace cards in FOUNDRY are placeholders.** RunPod itself works, from the RAISE TRAIN card.
- Linux is the only platform with a release; nothing is code-signed; no auto-updater.

---

built by [Qalarc](https://github.com/qalarc) · part of [goetica.ai](https://goetica.ai/)
