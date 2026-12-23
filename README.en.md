# tcn

[中文](README.md) · English

A zero-intrusion EN→CN bilingual add-on suite: it shows Chinese translations of an AI coding assistant's English replies — the answer text, the reasoning, and comments in code blocks — **inside the assistant's own interface**.
It never changes the prompt, parameters, or tool definitions sent to the model. **Translations go to the screen only — never into the conversation history, never into the model's context.** It works **without configuring any translation model**.

```text
• The build finished without errors, and all three checks passed.      ← original
  ↳ Hook · 构建顺利完成，三项检查均通过。                                  ← Codex
  │ 译 让我先检查一下仓库的当前状态。                                       ← omp (reasoning)
  ▏ [译] 详情请参见 https://github.com/embaobao/aiThink2cn/pull/7 ，       ← omp (text, link is clickable)
```

## Eight hosts, one translation gateway

Six adapter directories cover eight hosts. Every one of them talks to the same translation gateway (`tcn-gateway`) — and to nothing else — to fetch its configuration and request translations.

| Host | How it plugs in | Runtime | Adapter |
|---|---|---|---|
| omp | native plugin (`pi.extensions` in `package.json`, single file `index.ts`) | omp's built-in Bun | [`packages/omp-bilingual`](packages/omp-bilingual/README.md) |
| pi | the same plugin, `pi install ./packages/omp-bilingual`; a translation card after each reply | Node ≥22 | [`packages/omp-bilingual`](packages/omp-bilingual/README.md) |
| Hermes Agent | native plugin, one translation card after the reply | Python 3 (standard library) | [`packages/hermes-bilingual`](packages/hermes-bilingual/README.md) |
| Codex | `Stop` hook, `↳ Hook · …` after the turn | Python 3 (standard library) | [`packages/codex-bilingual`](packages/codex-bilingual/README.md) |
| Claude Code | host plugin mechanism, `Stop` hook writes plain text to stdout | Python 3 (standard library) | [`packages/claude-bilingual`](packages/claude-bilingual/README.md) |
| DeepSeek Harness (dsh) | web plugin (in the browser, no build step) | browser | [`packages/dsh-bilingual`](packages/dsh-bilingual/README.md) |
| Orca | CDP injection: `daemon.js` + page script `inject.js` | Node ≥18 + browser | [`packages/orca-injector`](packages/orca-injector/README.md) |
| WorkBuddy | same as Orca | same as Orca | same as Orca |

Options an adapter cannot honour are **ignored silently** — nothing breaks. Details and limits are in each adapter's `README.md`.

## Architecture

```mermaid
flowchart LR
  C[("config.json5")] --> GW
  subgraph AD["Adapters inside the hosts (gateway only)"]
    O["omp native plugin"]
    H["Hermes native plugin"]
    X["Codex Stop hook"]
    L["Claude Code plugin"]
    DS["dsh web plugin"]
    D["orca-injector daemon"] -->|CDP injection| P["Orca / WorkBuddy page script"]
  end
  B["Browser"] --> UI
  subgraph GW["tcn-gateway (Rust, :18080)"]
    UI["/ui admin UI"]
    CFG["GET /config · PATCH /config"]
    R["/status · /plugins · /records · /records/search"]
    T["POST /translate · /translate/batch"]
    RT["Routing: policy · single-flight · cache · backpressure"]
    E1["Own model (optional)"]
    E2["Fallback model (optional)"]
    E3["Login-free public translation"]
    T --> RT
    RT --> E1
    E1 -->|not configured or failed| E2
    E2 -->|not configured or failed| E3
  end
  O --> T
  H --> T
  X --> T
  L --> T
  DS --> T
  P --> T
  AD -.->|GET /config 304 when unchanged| CFG
  UI --> CFG
  UI --> R
  UI --> T
```

- **Adapters know only the gateway.** They never read the config file. They do two things: fetch configuration from `GET /config` (with `If-None-Match`; unchanged content is a 304) and request translations from `POST /translate` (or `POST /translate/batch`). "What gets translated, how it is displayed, which links are clickable" is defined once, in the gateway, and every host receives the same copy. The gateway address defaults to `http://127.0.0.1:18080`; the `BSC_GATEWAY_URL` environment variable overrides it, and the page-injection daemon reads `TCN_GATEWAY_URL` first.
- **Engine chain, tier by tier**: own model → fallback model → login-free public translation (Microsoft Edge / Google GTX, no key needed). Leave the first two `base_url` values empty and it works with zero configuration; every tier's outcome is recorded in the response's `attempts`.
- **Technical-fragment masking**: before translating, code, paths, URLs and `#issue` markers are replaced with placeholders and restored afterwards, then audited; a tier that fails the guard hands over to the next one — so machine translation cannot break a clickable marker.
- **Zero pollution**: the end-to-end checks assert that translations are absent from the history sent to the model and from the saved session records.

### Endpoints

| Endpoint | Purpose |
|---|---|
| `POST /translate` | Translate one segment: request `{ text, plugin?, rid? }`; translated → `{ zh, cached, rid, engine, ms, attempts }`, not needed → `{ zh: null, skip }`, failed → `{ zh: null, miss }` |
| `POST /translate/batch` | Translate several: request `{ texts, plugin?, rids? }`, response `{ items }`, order preserved |
| `GET /config` | Delivers the four plugin contract blocks `policy` / `display` / `links` / `inject`, plus `config` (secrets masked), `registry` and `version`; response carries an ETag |
| `PATCH /config` | Request `{ "set": { "display.mode": "zh_only" } }`: accepts only known registry keys, rewrites `config.json5` line by line and takes effect immediately |
| `GET /status` | Overview: gateway version / uptime / address, config version and path, plugin counts, cache entries, record statistics |
| `GET /plugins` · `PATCH /plugins/{name}` | Scans the plugin directory for `tcn-plugin.json5` manifests (the seven built-in ones ship with the repo); enables or disables a plugin — a disabled plugin gets 403 on translate |
| `GET /records` · `GET /records/search` · `GET /records/text/{key}` | Translation record list, search, fetch source and translation by cache key |
| `GET /healthz` | `{ ok, protocol, version }` |
| `/ui` | Admin UI (static assets compiled into the binary) |

Invalid request → 400, too long → 413, overloaded → 429 (with `Retry-After`). Field-level details: `docs/core-architecture.md` and `crates/tcn-gateway/src/http.rs`.

## Quick start

**macOS users need no toolchain**: download `tcn-<version>-macos-<arch>.dmg` from [Releases](https://github.com/embaobao/aiThink2cn/releases), drag `tcn.app` into Applications and open it — a menu bar icon appears, the gateway and page-injection daemon run in the background, and "Open management UI" is <http://127.0.0.1:18080/ui>; data lives in `~/Library/Application Support/tcn/`. "Launch at login" is a menu toggle. Build it yourself with `python3 scripts/build_app.py`.

Requirements:

- **Rust toolchain (stable)** to build the gateway; the workspace uses edition 2024.
- **Node ≥18 and npm** for the page-injection daemon and its dependency (`ws`); `start.sh` runs `npm install` automatically on first run.
- **Python 3** for the hook-based adapters (Hermes / Codex / Claude Code) and the install wizard, standard library only; CI runs 3.10–3.13.

```bash
git clone https://github.com/embaobao/aiThink2cn.git && cd aiThink2cn
cargo build --release -p tcn-gateway          # produces target/release/tcn-gateway
./start.sh                                    # gateway on :18080 + page-injection daemon (Ctrl+C to stop)
```

Once the gateway is up, open <http://127.0.0.1:18080/ui>: five views — overview, translate, records, plugins, settings. Then install the adapters for the hosts you use:

```bash
python3 scripts/install.py                    # print the install plan for every host (dry-run by default; changes nothing)
python3 scripts/install.py --yes omp codex    # --yes actually installs (only the ones you name); --uninstall removes
```

Every existing file the wizard touches is first backed up as `.bsc-bak`, and it only ever adds to them. Page-injected hosts (Orca / WorkBuddy) need no plugin — start them with a debugging port:

```bash
open -a "Orca" --args --remote-debugging-port=9222
WORKBUDDY_REMOTE_DEBUGGING_PORT=9333 open -a WorkBuddy
```

**Zero configuration works** because the defaults leave `translator.base_url` empty (no model) and set `translator.free` to `true` (the last tier, login-free public translation, is on) — no key of any kind. The prerequisite is reaching `edge.microsoft.com` and `translate.googleapis.com`. For better quality, fill `base_url` / `model` / `api_key` under `translator` in `config.json5` and your own model is used first.

## Configuration (`config.json5`)

The configuration is `config.json5` in the repository root (JSON5, comments allowed; the `TCN_CONFIG` environment variable can point elsewhere). When the file is absent the gateway uses its built-in defaults, so it runs without one. To change anything, first generate the complete annotated default file:

```bash
./target/release/tcn-gateway --write-defaults config.json5   # every key with its explanation; refuses to overwrite an existing file
./target/release/tcn-gateway --check                          # validate only, no server; prints config ok on success
```

| Section | Decides | Default highlights |
|---|---|---|
| `gateway` | listen address | `127.0.0.1:18080`; changing it needs a gateway restart, and the adapters must learn the new address |
| `display` | how translations look | `mode: bilingual` (`zh_only` / `off`), `style: card` (`inline` / `compact`), `translate_code: false`, `translate_thinking: true`, `max_chars: 2000`, `dsh_form: card` (`button` / `both` / `off`; dsh only) |
| `policy` | what gets translated; defined once, in the gateway | `min_chars: 6`, `min_words: 2`, `han_run: 4`, `request_timeout_s: 8`, `max_chars: 8000` |
| `links` | which quick-jump links appear on translation cards | `enabled: true`, `providers: ["jump"]` |
| `inject` | runtime parameters of the page-injection daemon; it reads no config file and takes this section from the gateway | `hosts`: Orca `http://127.0.0.1:9222`, WorkBuddy `http://127.0.0.1:9333`; `poll_interval_s: 2`; `log.dir: "logs"` |
| `scheduler` | concurrency, queue, debounce, in-flight deduplication | `max_concurrency: 8`, `queue_max: 256`, `debounce_ms: 400`, `single_flight: true` |
| `translator` | engine chain and cache | own and fallback model `base_url` empty; `free: true`; cache `data/translate-cache.db`, kept 30 days |
| `records` | translation records | directory `records/`, `level: "info"`, 10 MiB per file, 3 rotated copies |

The explanation of every key lives in the registry, `crates/tcn-gateway/src/registry.rs`; those are the comments in the file `--write-defaults` generates.

**How changes take effect:**

- **The "Settings" view of the admin UI** (via `PATCH /config`): takes effect immediately and is written back to `config.json5` line by line, keeping your comments; invalid values get a 400, and the file is re-parsed before anything is written. The controls are generated from the `registry` in `/config` (eight groups: gateway / display / quick jump / page injection / translation policy / scheduler / translation engines / records); secrets are masked as `***`, and `inject.hosts` is file-only. Saving requires `config.json5` to exist (no file → 400 `config file not found`).
- **Editing `config.json5` by hand**: takes effect after a gateway restart. The gateway reads the file only at startup — there is no file watcher; the listen address, cache path and records directory need a restart anyway.
- In both cases the adapters need no reinstall: each time they need configuration they call `GET /config` with `If-None-Match` and only pick up the new value when `version` (the hash of the config content) changes; the page-injection daemon compares it on every 5-second heartbeat and re-injects the page when it changed.
- An unknown enum value falls back to the default; a syntax error makes the gateway fail to start and reports the line number; `--check` reports both kinds of problem.

## Let an agent manage the config (MCP)

The gateway ships an MCP server that wraps the management API into 9 tools. Mount it into omp / Claude Code / Codex and tell the agent "switch the translation model to deepseek, key is …", "disable the omp plugin" or "which engine tier has been failing lately" — it does so without reading a README or editing files, and every step returns something verifiable:

| Tool | What it does |
|---|---|
| `tcn_status` | Version, uptime, plugin counts, engine chain (which model each tier is configured with, ok / failed / median latency over the last 100), latest record |
| `tcn_config_get` | The whole config (secrets masked) with every key's description and range; `key` for one key; `group` for one group (`"policy"` is the translation policy) — far shorter than the whole config |
| `tcn_config_set` | Takes effect immediately and is written back to `config.json5`. One key: `key` + `value`; several at once: `set: { "policy.min_words": 3, "policy.min_chars": 8 }` — all or nothing. Unknown keys and wrong types are refused with what is expected; secrets are write-only |
| `tcn_plugins` / `tcn_plugin_toggle` | List plugins, enable / disable |
| `tcn_scripts` / `tcn_script_set` | List scripts, toggle / set options / reload |
| `tcn_records_search` | Search translated source / target text / rids |
| `tcn_translate` | Translate a sample; returns the translation, which tier did it, latency and every attempt — to verify a change actually took effect |

MCP is served by the gateway itself at one address, independent of where anything is installed:

```bash
pi mcp add tcn --url http://127.0.0.1:18080/mcp                  # pi
claude mcp add --transport http tcn http://127.0.0.1:18080/mcp   # Claude Code
o2ctl mcp mount tcn --url http://127.0.0.1:18080/mcp             # omp
```

Other clients take the same address (`{"type":"http","url":"http://127.0.0.1:18080/mcp"}`); Settings › "MCP 与应用" lists one line per client to copy. Clients that can only spawn a process use the stdio form, `tcn-gateway mcp` (gateway address from `TCN_GATEWAY_URL`, default `http://127.0.0.1:18080`).

It runs inside the gateway process — no subprocess, no extra port; tools call the management API over loopback in about 3 ms each. Only loopback `Host`s and local `Origin`s are accepted (DNS rebinding, web pages driving an agent's tools). It manages config, plugins, scripts and records only — **it never touches anything sent to a model**.

**No typing model names by hand**: Settings detects a local Ollama or magpie; one click fills the address and key into the own-model or fallback tier, and the model is picked from a dropdown fetched from the gateway's `/models` (loopback addresses only; for remote APIs type the model name).

## Records and search

Every translation (translated / skipped / failed) appends a record to `records/records.jsonl` (`records.dir` is configurable). Records hold metadata only: time, `rid`, plugin, engine, duration, cache hit, each tier's outcome, skip reason. **Source and translation live in the cache** (`data/translate-cache.db`); the record points at them with its `cache_key`. Skipped / failed entries additionally keep the first 120 characters of the source.

```bash
curl -s 'http://127.0.0.1:18080/records?limit=50&with_text=1'   # latest 50 (max 500), with source and translation
curl -s 'http://127.0.0.1:18080/records?plugin=orca'            # filter by plugin
curl -s 'http://127.0.0.1:18080/records/search?q=build'         # search source / translation / rid / plugin / engine, newest first
```

The "Records" view of the admin UI shows the same data: search box, plugin filter, row count. "Overview" shows statistics over the last 100 records (translations, cache hit rate, P50 / P95 latency) and the latest one; "Translate" lets you translate a sentence and watch each tier of the engine chain.

## Development and checks

`checks/all.sh` runs every offline check: no network, no real hosts; the same entry point is used locally and in CI.

```bash
checks/all.sh          # everything; prints ALL CHECKS PASSED on success
checks/all.sh --fast   # only the checks that do not need Chrome
```

It runs `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets -- -D warnings` and `cargo test --workspace`; `checks/kit-sync.py` (the three `_bsc_kit.py` copies are byte-identical) plus its `--selftest`; `checks/dsh-demo/kit-test.js` (pure functions of the dsh plugin: splitting / pre-screening / truncation); `checks/codex-hook.py`, `checks/claude-hook.py` and `checks/hermes-plugin.py` (hook and plugin contracts against a fake gateway); `checks/install-wizard.py` (install wizard: install → idempotent → uninstall, in a sandbox HOME); `checks/omp-links.py` (needs bun on PATH, skipped otherwise); `checks/orca-mockcdp.js` (daemon against a mock CDP and a mock gateway); `checks/inject-sel.py` and `checks/orca-browser.js` (page script and selectors in a real Chrome; not run with `--fast`).

End-to-end checks drive the real hosts: they go online, but the model is a local fake upstream (no model quota spent), and the config directories are isolated under `.work/` — your own `~/.omp`, `~/.hermes`, `~/.codex` and `~/.dsh` are never touched:

| Script | What it verifies | Needs |
|---|---|---|
| `checks/omp-demo.sh` | real omp TUI: translation appears, code blocks untouched, translation absent from the model's history | omp, tmux |
| `checks/omp-display.sh` | rendering of display / link settings in real omp; assertions in `checks/omp-display-assert.py` | omp, tmux; run after `omp-demo.sh` passes |
| `checks/codex-demo.sh` | real Codex TUI (isolated `CODEX_HOME`): `↳ Hook · …`, translation absent from history and from the saved session | codex, tmux |
| `checks/hermes-demo.sh` | real Hermes TUI (isolated `HERMES_HOME`): translation card appears; first run copies the runtime into the sandbox (about 1.4 GB) | hermes, tmux |
| `checks/dsh-demo.sh` | isolated `DSH_HOME` + fake model + real browser: translation card appears | dsh, Google Chrome, node ≥22 |
| `checks/ui-rust.js` | admin UI in real headless Chrome against the real gateway: every view and the settings page | Chrome (`CHROME` overrides the path) |

They start the release build of the gateway through `start_gateway` in `checks/lib.sh` (`TCN_GATEWAY` points at a different binary if you need one).

CI (`.github/workflows/checks.yml`) has three jobs: `rust` (stable: fmt / clippy / test), `python` (3.10–3.13: adapter hook checks) and `node` (18 / 20 / 22: syntax checks, dsh pure functions, mock CDP, page script and selectors in a real Chrome). End-to-end checks depend on locally installed hosts and are not part of CI.

## Repository layout

```text
aiThink2cn/
├── Cargo.toml · Cargo.lock     # Rust workspace; the only member is crates/tcn-gateway
├── package.json                # npm workspaces: packages/orca-injector, packages/omp-bilingual
├── start.sh                    # gateway + page-injection daemon
├── config.json5                # runtime config (not committed; generated by --write-defaults)
├── plugins/                    # the seven built-in plugin manifests (<name>/tcn-plugin.json5); the switch state is not committed
├── crates/tcn-gateway/         # the translation gateway (Rust)
│   ├── src/                    # http.rs endpoints · config.rs config · registry.rs config registry · policy.rs what to translate
│   │                           # router.rs routing / single-flight / backpressure · engine/ engine chain · mask.rs masking · guard.rs guard
│   │                           # cache.rs SQLite cache · records.rs JSONL records · plugins.rs + manifest.rs plugin manifests
│   ├── tests/                  # integration tests: protocol contract, CLI, cache keys, each module
│   └── ui/                     # admin UI: index.html · ui.css · ui.js · nav.js (compiled into the binary)
├── packages/                   # the six adapter directories (see the table above)
├── checks/                     # offline and end-to-end checks
├── scripts/install.py          # install wizard
├── scripts/build_app.py        # builds the macOS app tcn.app + DMG
├── apps/tcn-app/               # the tcn.app shell (main.swift) and icon generator (gen_icon.swift)
└── docs/                       # architecture, runtime architecture, UI spec
```

At run time the gateway also creates `data/` (cache), `records/` (records) and `logs/` (daemon log); like `config.json5`, none of them is committed.

## Known limitations

- Translation quality is that of a public translation service; for better results configure your own model under `translator`.
- Hermes shows **one whole card**, not per-paragraph interleaving; Codex and Claude Code fire only **at the end of a whole turn** and translate only the final reply; Codex's reasoning is encrypted and unavailable.
- Orca / WorkBuddy rely on CDP injection: they must be cold-started with a debugging port; WorkBuddy's page selectors have not been verified against the real page.
- Login-free translation depends on the availability of public endpoints; when every channel fails the gateway returns `{ zh: null, miss }` and the adapter shows nothing and does not retry.

## Further reading

- [`AGENTS.md`](AGENTS.md): repository guidelines — architecture, code conventions, host contracts.
- [`docs/core-architecture.md`](docs/core-architecture.md): core architecture and protocol (endpoints, request / response semantics, routing, engine chain, records).
- [`docs/architecture-runtime.md`](docs/architecture-runtime.md): runtime architecture — configuration, plugin lifecycle, the closed loop.
- [`docs/ui-spec-magpie.md`](docs/ui-spec-magpie.md): the admin UI's visual specification.
- [`PRODUCT.md`](PRODUCT.md): product positioning and principles.

## Community

Please read the [code of conduct](CODE_OF_CONDUCT.md) (Contributor Covenant 2.1) before taking part; for security issues use the [private reporting channel](SECURITY.md) instead of a public issue.

## License

[MIT](LICENSE). The login-free translation channels are ported from [WhiteBr1ck/agy-powertools](https://github.com/WhiteBr1ck/agy-powertools) (MIT); the admin UI's shell and navigation motion are ported from [yetone/magpie](https://github.com/yetone/magpie) (MIT). Attribution and the original license texts are in [NOTICE](NOTICE).
