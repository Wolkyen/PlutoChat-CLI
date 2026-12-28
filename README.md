# PlutoChat CLI

Terminal client for the **Wolkyen API** (`Pluto 1.8`, `Pluto 1.8 Lite`, `Minico M2`) and **Local Mode** (`llama.cpp`), made by [Wolkyen](https://wolkyen.com).

Single native Rust binary (~2.4 MB, ~4.5 MB RAM) with zero runtime dependencies.

## Features

- **Cloud & Local Mode (`/model` & `/local`):** Switch between `Pluto 1.8`, `Pluto 1.8 Lite` (`Fast` / `Ultrafast`), `Minico M2`, and private on-device GGUF models (`Nanbeige 4.3 3B`, `Spark X2.6 4B`, `LFM3 1.7B` in `Q4_K_M` with 64k Q8 KV cache, 16k output limit, temp `0.3`, and 60s idle auto-unload) via auto-detected `CUDA`, `Vulkan` (AMD & Intel GPUs), `Metal` (macOS), or `CPU` `llama.cpp`.
- **Built-in tools (`bash`, `web_fetch`, optional Fly search):** Strict `y`/`n`-approved `bash` (PowerShell on Windows, with disk-backed 128 MiB-capped `/undo` snapshots and a scrollable full-command viewer), clean plain-text `web_fetch` (2,000-char cap, no Fly key needed), and optional [Fly API](https://wolkyen.com/fly-api) web search + ephemeral `/fly answer "prompt"`.
- **Headless one-shot mode (`pluto oneshot "<prompt>"`):** Runs tasks with auto-approved bash (after `y`/`n` confirmation) and prints only the final answer, with dedicated Oneshot settings in `/settings`. Supports **stdin piping** (`cat error.log | pluto oneshot "explain this"`), **`--json`** machine-readable output, and **`--yes`** to skip confirmation for scripting.
- **Session persistence:** Conversations auto-save as JSONL to `~/.config/plutochat/sessions/` and resume on launch. Browse, resume, branch, or delete past conversations with `/sessions`, name them with `/save <name>`, and reload them with `/load <name>`. Fully toggleable in `/settings` (auto-save + resume-on-launch).
- **In-conversation search (`Ctrl+F`):** Search the scrollback with live match highlighting, match count, and jump-to-match navigation.
- **Signed self-updater (`pluto update`):** Auto-detects 6 OS/arch targets, verifies offline Ed25519-signed checksums, and updates in-place while keeping your settings and encrypted API keys.

## Setup

### Linux (Debian / Ubuntu / Arch / etc.) & macOS

```bash
git clone https://github.com/Wolkyen/PlutoChat-CLI.git
cd PlutoChat-CLI
./install.sh
```

### Windows (PowerShell)

```powershell
git clone https://github.com/Wolkyen/PlutoChat-CLI.git
cd PlutoChat-CLI
.\install.ps1
```

The installer checks for Rust (installing it if needed), compiles the release binary, and sets up:

- `pluto`
- `plutochat`
- `plutocli`

Prebuilt binaries for Linux (`x86_64`, `i686`, `arm64`, `armv7`), macOS (Apple Silicon), and Windows (`x86_64`) are also available on [GitHub Releases](https://github.com/Wolkyen/PlutoChat-CLI/releases).

## First-Launch Setup & API Keys

Run `pluto`:

1. **Wolkyen API key (highly recommended, optional):** Get an API key at [wolkyen.com/wolkyen-api](https://wolkyen.com/wolkyen-api) and paste it at the `>` prompt (verified via `GET /v1/pluto/health`, no tokens spent), or press `Enter` and confirm `y`/`n` to continue in Local-only mode.
2. **Fly API key (optional):** Get a key at [wolkyen.com/fly-api](https://wolkyen.com/fly-api) for live web search and `/fly answer`, or press `Enter` to skip and add it later in `/settings` or with `/fly`.
3. **Local Mode (optional):** Auto-detects dedicated NVIDIA (`CUDA`), AMD/Intel (`Vulkan`), macOS (`Metal`), or `CPU` hardware, installs `llama.cpp` to your chosen directory, checks available VRAM/RAM with 64k Q8 KV cache + 1 GiB headroom, and recommends a `Q4_K_M` model.

Keys are encrypted on-device and stored locally at:
- **Linux / macOS:** `~/.config/plutochat/config.json` (`0600`)
- **Windows:** `%APPDATA%\plutochat\config.json`

Saved conversation sessions (JSONL, `0600`) are stored at:
- **Linux / macOS:** `~/.config/plutochat/sessions/`
- **Windows:** `%APPDATA%\plutochat\sessions\`

API docs: [Wolkyen API](https://wolkyen.com/docs/wolkyen-api) · [Fly API](https://wolkyen.com/docs/fly-api)

## CLI Commands

All subcommands work identically with `pluto`, `plutochat`, and `plutocli`:

| Command | Action |
|---|---|
| `pluto` | Launch the interactive TUI |
| `pluto update` | Check GitHub Releases, show space needed, confirm `y`/`n`, and update in-place |
| `pluto oneshot "<prompt>"` | Headless mode with auto-approved bash (requires bash ON + `y`/`n` confirmation) |
| `pluto oneshot --json "<prompt>"` | Same, but prints the final answer as a JSON object (for scripting) |
| `pluto oneshot --yes "<prompt>"` | Skip the `y`/`n` confirmation (for non-interactive scripting) |
| `cat file.log \| pluto oneshot "explain this"` | Pipe stdin into the prompt ( fenced as a code block ) |
| `pluto --reset-key` | Re-enter your Wolkyen API key |
| `pluto --version` / `--help` | Print version or help |

## TUI Controls & Slash Commands

Type `/` in chat to open the interactive command menu (`↑`/`↓` select, `Tab` complete, `Enter` run, `Esc` dismiss).

| Key / Command | Action |
|---|---|
| `Enter` | Send message |
| `Shift+Enter` / `Alt+Enter` / `Ctrl+J` | Insert new line |
| `Up` / `Down` / `Alt+Up` / `Alt+Down` / `PageUp` / `PageDown` / Mouse wheel & scrollbar | Scroll conversation (`Home`/`End` jump to top/bottom) |
| `y` / `n` | Approve/deny bash commands and confirm `/retry` or `/undo` |
| `v` | Open/close scrollable full-command viewer (when truncated) |
| `Esc` | Cancel active stream or running tool |
| `Ctrl+C` | Cancel active stream/tool, or quit |
| `Ctrl+L` or `/clear` | Clear conversation (saved session is kept in `/sessions`) |
| `Ctrl+F` | Search within the conversation (live highlight, `Enter`/`↓` next match, `Shift+Enter`/`↑` prev, `Esc` close) |
| `/local` | Switch to your configured local GGUF model (unloads automatically after 60s idle) |
| `/local reset` | Pick & download a new local model and delete the old GGUF file |
| `/local cpu` / `/local gpu` | Switch between GPU and CPU/RAM `llama.cpp` (with RAM fit check; GPU systems only) |
| `/model` or `/models` | Open model picker (supports `Tab` completion after `/model `) |
| `/model Pluto 1.8` / `/model Pluto 1.8 Lite` / `/model M2` | Switch active model directly |
| `/effort` / `/effort low` / `/effort high` | Toggle or set reasoning effort on `Pluto 1.8`, `M2`, and supported local models (`Low` / `High`, default `High`) |
| `/speed` / `/speed fast` / `/speed ultrafast` | Toggle or set speed mode on `Pluto 1.8 Lite` (`Fast` default, `Ultrafast` Pro) |
| `/fly answer "prompt"` | Direct Fly 1.8 Lite answer (ephemeral, not in AI memory) |
| `/theme` or `/theme <name>` | Cycle or switch UI theme (`Tab` autocomplete) |
| `/retry` | Confirm `y`/`n`, revert last turn's edits, and regenerate response |
| `/undo` | Confirm `y`/`n`, pop last turn, and revert non-read-only bash file changes (disk-backed, 128 MiB cap) |
| `/sessions` | Browse saved sessions — `Enter` resume, `b` branch, `d` delete, `n` new |
| `/save <name>` | Name & save the current session |
| `/load <name>` | Load a saved session by name or id |
| `/settings` | Open interactive settings menu (`Esc` saves & closes) |
| `/key` | Update Wolkyen API key |
| `/fly` or `/fly <key>` | Add or update optional Fly API key |
| `/fly clear` | Remove Fly API key |
| `/quit` or `/exit` | Quit |

## License

Licensed under the [Apache License 2.0](LICENSE) — © 2026 [Wolkyen](https://wolkyen.com).
