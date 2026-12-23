<div align="center">

<img src="docs/assets/mark.svg" width="112" height="112" alt="tcn">

# tcn

**Translate the English in your coding assistant's replies into Chinese, in place**

Zero-intrusion · display-only · works with no model configured

[![checks](https://github.com/embaobao/aiThink2cn/actions/workflows/checks.yml/badge.svg)](https://github.com/embaobao/aiThink2cn/actions/workflows/checks.yml)
[![release](https://img.shields.io/github/v/release/embaobao/aiThink2cn?sort=semver)](https://github.com/embaobao/aiThink2cn/releases/latest)
[![app](https://img.shields.io/badge/app-macOS%2013%2B%20%C2%B7%20Apple%20Silicon-1c1c21)](docs/install.md)
[![license](https://img.shields.io/badge/license-MIT-4f46e5)](LICENSE)

English · [中文](README.md)

[Install](docs/install.md) · [Let an agent do it](skills/tcn/SKILL.md) · [Docs](#documentation) · [Contribute](CONTRIBUTING.md)

</div>

tcn is a zero-intrusion bilingual companion for AI coding assistants. It translates the English **prose, reasoning and code commentary** in a reply into Chinese and shows it **inside the assistant's own UI**. It never touches the prompts, parameters or tool definitions sent to the model; the translation lives in the display layer only — not in the conversation history, not in the model's context. It works with no translation model configured.

```text
• The build finished without errors, and all three checks passed.      ← original
  ↳ Hook · 构建顺利完成,三项检查均通过。                                  ← Codex
  │ 译 让我先检查一下仓库的当前状态。                                       ← omp (thinking)
  ▏ [译] 详情请参见 https://github.com/embaobao/aiThink2cn/pull/7 ,       ← omp (prose, link intact)
```

## Features

- **Eight hosts, one gateway** — omp, pi, Codex, Claude Code, Hermes, dsh, Orca and WorkBuddy share one local translation gateway. What gets translated and how it is shown is defined once.
- **Zero intrusion** — translations stay in the display layer. The end-to-end checks assert they are absent from the history sent to the model and from the saved session.
- **Graceful degradation** — own model → fallback model → free public translation. The worst case is one paragraph without a translation.
- **Technical tokens survive** — code, paths, URLs and `#issue` refs are masked before translation, restored and audited after.
- **Every translation is traceable** — who asked, which engine answered, how long it took, whether it came from cache.
- **Let an agent manage it** — the gateway ships an MCP server; an agent can change the config, swap models and toggle plugins directly.

## Quick start

**1. Start the gateway.** On macOS 13+ (Apple Silicon) [download the app](https://github.com/embaobao/aiThink2cn/releases/latest), drag `tcn.app` into Applications and open it. An icon appears in the menu bar; "Open admin UI" is <http://127.0.0.1:18080/ui>. On other systems build from source — see the [install guide](docs/install.md).

> The bundle is not notarized by Apple. The first launch asks you to click "Open Anyway" in System Settings › Privacy & Security. Once.

**2. Install it into your assistant.**

```bash
git clone https://github.com/embaobao/aiThink2cn.git && cd aiThink2cn
python3 scripts/install.py --yes omp pi   # pick yours: omp pi hermes codex claude dsh
```

Orca and WorkBuddy need no install — just start them with a debugging port.

**3. Say something to your assistant.** The translation appears under the reply; nothing to configure. For better quality, add your own model under Settings — the page finds local Ollama and magpie on its own and offers their models in a dropdown.

Prefer not to do it by hand? Hand [`skills/tcn/SKILL.md`](skills/tcn/SKILL.md) to your agent and it handles install, configuration and troubleshooting.

## Hosts

| Host | How the translation appears | Adapter |
|---|---|---|
| [omp](packages/omp-bilingual/README.md) | native plugin; inlined under prose and thinking | [`omp-bilingual`](packages/omp-bilingual) |
| [pi](packages/omp-bilingual/README.md) | same plugin; one card after the reply | [`omp-bilingual`](packages/omp-bilingual) |
| [Codex](packages/codex-bilingual/README.md) | `↳ Hook · 译文` after the turn | [`codex-bilingual`](packages/codex-bilingual) |
| [Claude Code](packages/claude-bilingual/README.md) | official plugin; one card after the turn | [`claude-bilingual`](packages/claude-bilingual) |
| [Hermes Agent](packages/hermes-bilingual/README.md) | native plugin; one card after the reply | [`hermes-bilingual`](packages/hermes-bilingual) |
| [DeepSeek Harness](packages/dsh-bilingual/README.md) | web plugin, runs in the browser | [`dsh-bilingual`](packages/dsh-bilingual) |
| [Orca](packages/orca-injector/README.md) · [WorkBuddy](packages/orca-injector/README.md) | page script injected over CDP | [`orca-injector`](packages/orca-injector) |

All of them only ask the same gateway for configuration and call its translation endpoint. Which settings each host honours, and its limits, are in the adapter's own `README.md`.

## Let an agent manage the config

The gateway ships an MCP server at a single URL, wherever it is installed. Once your agent is connected, just say "switch the translation model to deepseek", "disable the omp plugin" or "which engine has been failing lately":

```bash
pi mcp add tcn --url http://127.0.0.1:18080/mcp                  # pi
claude mcp add --transport http tcn http://127.0.0.1:18080/mcp   # Claude Code
o2ctl mcp mount tcn --url http://127.0.0.1:18080/mcp             # omp
```

Nine tools (`tcn_status` / `tcn_config_get` / `tcn_config_set` / `tcn_plugins` / `tcn_plugin_toggle` / `tcn_scripts` / `tcn_script_set` / `tcn_records_search` / `tcn_translate`) cover configuration, plugins, scripts and records — **never anything sent to the model**. Tool parameters are in [`skills/tcn/SKILL.md`](skills/tcn/SKILL.md); the Settings page has a ready-made line for every other client under "MCP & app".

## Documentation

| To | Read |
|---|---|
| Install, update, uninstall, FAQ | [Install guide](docs/install.md) |
| Let an agent install, configure, troubleshoot | [skills/tcn/SKILL.md](skills/tcn/SKILL.md) |
| Add a host; protocol and endpoints | [Core architecture](docs/core-architecture.md) · [Runtime architecture](docs/architecture-runtime.md) |
| Change the admin UI | [UI spec](docs/ui-spec-magpie.md) |
| Which test proves which quality attribute | [Quality & verification matrix](docs/quality-verification.md) |
| Contribute · cut a release | [Contributing](CONTRIBUTING.md) · [Repository guide](AGENTS.md) · [Release process](docs/release.md) |
| Product principles · what changed per version | [PRODUCT.md](PRODUCT.md) · [CHANGELOG.md](CHANGELOG.md) |

## Known limitations

- The app bundle is macOS (Apple Silicon) only; other systems run the gateway from source. Linux is covered by CI, Windows is untested.
- Out of the box the quality is that of a free public translator; configure your own model under Settings for better results.
- pi, Codex, Claude Code and Hermes fire once at the end of a turn and translate the final reply only; Codex's reasoning is encrypted and cannot be read.
- The WorkBuddy page selectors have not been verified against the real app.

## Community

Please read the [Code of Conduct](CODE_OF_CONDUCT.md) (Contributor Covenant 2.1) before taking part; report security issues through the [private channel](SECURITY.md), not a public issue.

## License

[MIT](LICENSE). The free translation channels are ported from [WhiteBr1ck/agy-powertools](https://github.com/WhiteBr1ck/agy-powertools) (MIT); the admin UI shell and navigation motion are ported from [yetone/magpie](https://github.com/yetone/magpie) (MIT). Attribution and the original license texts are in [NOTICE](NOTICE).
