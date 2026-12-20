# Bilingual-Sidecar

[中文](README.md) · English

Show Chinese translations of AI coding assistants' English replies — the answer text, the reasoning, and comments in code blocks — **inside the assistant's own interface**.

It never changes the prompt, parameters, or tool definitions sent to the model. **Translations go to the screen only, never into the conversation history.** It works **without configuring any translation model**.

```text
• The build finished without errors, and all three checks passed.      ← original
  ↳ Hook · 构建顺利完成，三项检查均通过。                                  ← Codex
  │ 译 让我先检查一下仓库的当前状态。                                       ← omp (reasoning)
  ▏ [译] 详情请参见 https://github.com/embaobao/aiThink2cn/pull/7 ，       ← omp (text, link is clickable)
```

## Seven hosts, one translation gateway

| Host | How it plugs in | Where the translation appears | Install |
|---|---|---|---|
| **omp** | native plugin | inline, under each text / reasoning block | `python3 scripts/install.py omp` |
| **Hermes** | native plugin | one translation card after the reply | `python3 scripts/install.py hermes` |
| **Codex** | `Stop` hook | `↳ Hook · …` after the turn | `python3 scripts/install.py codex` |
| **Claude Code** | official plugin (`Stop` hook) | right after the reply | `python3 scripts/install.py claude` |
| **DeepSeek Harness** (dsh) | official web plugin | a card at the end of the turn, or a "译" button on each reply | `python3 scripts/install.py dsh` |
| **Orca** (macOS) | page injection over CDP | translation cards under page messages | start Orca with a debug port (nothing to install) |
| **WorkBuddy** | page injection over CDP | translation cards under page messages | start WorkBuddy with a debug port (nothing to install) |

Options an adapter cannot honour are **ignored silently** — nothing breaks. WorkBuddy's page selectors were derived from the app bundle's class names and have **not yet been verified against a running WorkBuddy**; if they do not match, only the toolbar appears and the page is unaffected.

### What each host supports

| | omp | Hermes | Codex | Claude Code | dsh | Orca | WorkBuddy |
|---|---|---|---|---|---|---|---|
| Answer text | ✅ per block | ✅ one card | ✅ per turn | ✅ per turn | ✅ per turn | ✅ per element | ✅ per message |
| Reasoning | ✅ | needs `stream_reasoning_deltas` | encrypted, not available | not yet | ✅ | ✅ | unverified |
| Display mode / style | ✅ all | `mode` | `mode` | `mode` | `dsh_form` | `mode` (manual choice wins) | `mode` |
| Translate code-block comments | ✅ | ✅ | ✅ | ✅ | ✅ | never (the host renders code) | never |
| Clickable links | ✅ URL / issue / path | native | native | native | native | card ↔ original | native |

## Install

Requires Python ≥ 3.10, Node ≥ 18, and [`uv`](https://docs.astral.sh/uv/). Three steps:

```bash
git clone https://github.com/embaobao/aiThink2cn.git && cd aiThink2cn
uv sync && npm install
./start.sh                                          # 1. translation gateway on :18080 + page-injection daemon
python3 scripts/install.py                         # 2. print the install plan for every host (changes nothing yet)
python3 scripts/install.py --yes omp codex          #    then actually install the ones you use
```

The install wizard only prints a plan until you pass `--yes`. It backs up every existing file it touches as `.bsc-bak` and only ever adds to them. `--uninstall` removes.

**Control panel**: once the gateway is running, open <http://127.0.0.1:18080/ui>. It shows whether the gateway is up and which hosts are installed, gives each host's install command, lets you change how translations look (with a live preview that uses real translations), and searches past translations. Everything can also be set in `config.yaml`.

**Page-injected hosts** (Orca / WorkBuddy) need no plugin — start them with a debugging port and translations appear automatically:

```bash
open -a "Orca" --args --remote-debugging-port=9222
WORKBUDDY_REMOTE_DEBUGGING_PORT=9333 open -a WorkBuddy
```

The built-in translation needs access to `edge.microsoft.com` and `translate.googleapis.com` (about 2–3 seconds per request in our measurements). For better quality, set `base_url` / `model` under `translator` in `config.yaml` and your own model is used first.

## How it works

A micro-kernel plus pluggable adapters. One translation gateway is the only entry point; each adapter asks the gateway for its configuration and calls the translation API. Nothing else is shared.

- **Translation chain**: your model → a fallback model → **login-free public translation** (Microsoft Edge / Google GTX, no key needed). Leave the first two empty and it works with zero configuration.
- **Technical-fragment masking**: before translating, code blocks, inline code, URLs, `path:line` references and `#issue` references are replaced with placeholders and restored afterwards, then audited — so machine translation cannot break a clickable marker.
- **Zero pollution**: the end-to-end checks assert that translations are absent from the history sent to the model and from the saved session records.
- **Unified logs with request IDs**: `./logs.sh rid <id>` traces one translation from the host to the kernel.

The design borrows from [`WhiteBr1ck/agy-powertools`](https://github.com/WhiteBr1ck/agy-powertools) (the `<source_text>` anti-hijacking prompt, output-side validation, a pollution-proof cache; the login-free translation engine is ported from that project, MIT — see `NOTICE`).

## Checks

```bash
checks/all.sh     # all offline checks (about 1.5 minutes; this is what CI runs)
```

End-to-end checks drive the real hosts in isolated config directories (`checks/*-demo.sh`, `checks/ui-browser.js`). They never touch your own `~/.omp`, `~/.hermes`, `~/.codex` or `~/.dsh`, and never call a real model.

## Documentation

The detailed documentation is written in Chinese:

- [Configuration reference and architecture](README.md#配置configyaml)
- Per host: [omp](packages/omp-bilingual/README.md) · [Hermes](packages/hermes-bilingual/README.md) · [Codex](packages/codex-bilingual/README.md) · [Claude Code](packages/claude-bilingual/README.md) · [DeepSeek Harness](packages/dsh-bilingual/README.md) · [Orca / WorkBuddy](packages/orca-injector/README.md)
- [Contributing](CONTRIBUTING.md) · [Changelog](CHANGELOG.md) · [Security policy](SECURITY.md) · [Code of conduct](CODE_OF_CONDUCT.md)

## License

[MIT](LICENSE). The login-free translation engine is ported from [WhiteBr1ck/agy-powertools](https://github.com/WhiteBr1ck/agy-powertools) (MIT); attribution is in [NOTICE](NOTICE).
