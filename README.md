# PlutoChat CLI

A fast, minimalist terminal client for **Wolkyen Pluto 1.8** (`pluto-1.8`), made by [Wolkyen](https://wolkyen.com).

Built in Rust as a single native binary (~2.3 MB, ~4.5 MB RAM) with zero runtime dependencies.

## Features

- **Minimal TUI:** Non-sticky ASCII title, auto-extending multi-line input, streaming Markdown answers, live `thinking... Xs` timer, and real-time `tok/s` readout.
- **Controlled `bash` tool:** Pluto 1.8 can request shell commands, and every command pauses for your explicit `y` / `n` approval before running (unlimited commands per turn, no arbitrary timeout, `Esc` / `Ctrl+C` cleanly cancels).
- **Optional Fly web search:** Add a [Fly API](https://wolkyen.com/fly-api) key during onboarding or via `/fly` to give Pluto 1.8 live web search (up to 2 searches per turn, automatic `fly-1.8-lite` fallback on `502`).
- **On-device BYOK:** Keys are verified without running a model request and stored locally (`0600` permissions on Unix).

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

The installer checks for Rust (installing it if needed), compiles the release binary, and sets up three commands in your `PATH`:

- `pluto`
- `plutochat`
- `plutocli`

## First-Launch Onboarding & API Keys

Run `pluto` to start:

1. **Pluto 1.8 API key (required):** Create a key scoped to **`pluto-1.8`** at [wolkyen.com/wolkyen-api](https://wolkyen.com/wolkyen-api) and paste it at the `>` prompt. PlutoChat validates it against `GET /v1/pluto/health` (no tokens spent) before saving.
2. **Fly API key (optional):** Create a key at [wolkyen.com/fly-api](https://wolkyen.com/fly-api) to enable live web search, or press `Enter` to skip and add it anytime later with `/fly` or `/fly <key>`.

Keys are saved locally at:
- **Linux / macOS:** `~/.config/plutochat/config.json` (`chmod 600`)
- **Windows:** `%APPDATA%\plutochat\config.json`

API references: [Wolkyen API Docs](https://wolkyen.com/docs/wolkyen-api) · [Fly API Docs](https://wolkyen.com/docs/fly-api)

## Controls & Commands

| Key / Command | Action |
|---|---|
| `Enter` | Send message |
| `Shift+Enter` / `Alt+Enter` / `Ctrl+J` | Insert new line |
| `Up` / `Down` / `PageUp` / `PageDown` / Mouse wheel | Scroll conversation |
| `y` / `Enter` | Approve requested bash command |
| `n` / `Esc` | Deny requested bash command |
| `Esc` | Cancel active stream or running tool |
| `Ctrl+C` | Cancel active stream/tool, or quit |
| `Ctrl+L` or `/clear` | Clear conversation |
| `/key` or `pluto --reset-key` | Update Pluto 1.8 API key |
| `/fly` or `/fly <key>` | Add or update optional Fly API key |
| `/fly clear` | Disable web search |
| `/quit` or `/exit` | Quit |

## License

Licensed under the [Apache License 2.0](LICENSE) — © 2026 [Wolkyen](https://wolkyen.com).
