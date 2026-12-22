<picture>
  <source media="(prefers-color-scheme: dark)" srcset="web/public/chat/logo-dark.svg">
  <img src="web/public/chat/logo.svg" alt="kodrik logo" width="312" height="84">
</picture>
<hr>

[![M8ven Score](https://m8ven.ai/badge/mcp/suinly/kodrik)](https://m8ven.ai/mcp/suinly/kodrik?s=readme)
[![Release](https://img.shields.io/github/v/release/suinly/kodrik)](https://github.com/suinly/kodrik/releases/latest)
[![Release](https://github.com/suinly/kodrik/actions/workflows/release.yml/badge.svg)](https://github.com/suinly/kodrik/actions/workflows/release.yml)
[![Stars](https://img.shields.io/github/stars/suinly/kodrik?style=flat)](https://github.com/suinly/kodrik/stargazers)
[![License: MIT](https://img.shields.io/badge/License-MIT-blue.svg)](LICENSE)

Kodrik is a personal AI companion built in Rust. It supports broad conversations,
remembers preferences, learns reusable procedures and explores interests.
Programming is one of its abilities. Use it in a terminal, through Telegram or in
the browser, with personal history, memory and skills shared across interfaces.

- Persistent memory, personality and searchable conversation history.
- Skills for reusable workflows, including skill creation and self-update.
- Saved conversations, automatic context compaction and agent-directed handoffs
  to existing or new dialogues when the topic changes.
- Image understanding from local files, Telegram photos and browser uploads;
  PDF, Office and text/code attachments in Telegram and web chat.
- Structured datasets for diaries and trackers, with queries and summaries.
- Tables, charts and interactive UI in browser chat; persistent public/private
  pages and dashboards, including private forms that save dataset records.
- Browser chat with streaming responses, tool details, cancellation, search,
  pinned dialogs and message editing that preserves previous conversation branches.
- Shared personal dialogs in Telegram and the browser, with a Telegram session picker
  and web sign-in through Telegram or the owner password.
- Optional remote TUI to the server agent with explicitly attached, temporary
  device files, shell, skills and HTTP MCP; access ends when TUI disconnects.
- Optional daily Telegram initiative based on saved interests and one-shot reminders.
- Web search and page fetching through a compatible default model provider, or self-hosted SearXNG/DeGoog with local Obscura.

Images and documents are sent to the configured model provider for analysis.
Images require a vision-capable model; documents require file-input support.
PDF page images also require vision support.

## Quick start

Source repository: [suinly/kodrik](https://github.com/suinly/kodrik).

You need credentials for a model and endpoint supporting the OpenAI Responses API
and tool calling. An endpoint that only supports Chat Completions is insufficient.

### Install with Homebrew (Apple Silicon)

The Homebrew package currently targets macOS 14 Sonoma or newer on Apple Silicon.
This is the package's chosen support floor; older macOS versions have not been
validated. Intel Macs are not included in this release pipeline.

```sh
brew install suinly/tap/kodrik
kodrik --version
```

The executable includes the web frontend and built-in skills. Rust, Node.js and a
source checkout are not required. Installation does not create your configuration
or start a background service. Continue with **Configure and run** below.

### Install on Windows (x64 or ARM64)

Use the interactive PowerShell installer (installation and provider/optional
Telegram configuration), or download a ready-made Windows ZIP. Follow the
[Windows installation guide](docs/windows.md#install-a-ready-made-windows-zip)
for the one-command installer, checksum verification, first launch and updates.
The installer automatically selects the latest published stable release for your architecture.
No Rust or Node.js is needed for the ZIP installation. Windows support is under
development; see the guide's current limitations.

### Install on Linux (x86_64 or ARM64)

Use the [Linux installation guide](docs/linux.md) to install or update a prebuilt
package without sudo, Rust or Node.js. Packages require glibc 2.39+ and OpenSSL 3;
the same installer handles updates and can enable an optional systemd user
gateway service. Configuration and history are preserved. Linux packages become
available with the first published release containing the new Linux artifacts;
earlier releases do not include them.

### Build from source

Native Windows build instructions and CI artifact details are available in
[Windows support](docs/windows.md). Windows support is under development;
the existing Homebrew distribution remains macOS-only.

Source builds require a current stable Rust toolchain with Rust 2024 edition
support, npm, and Node.js 22.22.3+ on 22.x, 24.15+ on 24.x, or 26+.

From the repository root, build the frontend before Rust; web assets are embedded
in the executable, so no Node.js server is needed at runtime:

```sh
npm ci --prefix web
npm run build --prefix web
cargo build --release --locked
export PATH="$PWD/target/release:$PATH"
```

The final command makes the built `kodrik` executable available in this shell.
You can also invoke `./target/release/kodrik` directly from the checkout.

### Configure and run

Run `kodrik` from an interactive terminal. On first launch, Kodrik asks for
a model ID, an optional OpenAI-compatible API URL, and an API key (hidden as
you type). It saves a private `config.toml` and opens the terminal UI.
`kodrik ask` and `kodrik gateway` also offer setup when the file is missing.
First-run gateway setup enables web chat only on `127.0.0.1:8080`.

For non-interactive use, create the private state directory and configuration
before launching:

```sh
install -d -m 700 ~/.kodrik
```

Create `~/.kodrik/config.toml`:

```toml
[gateway]

[provider.openai]
type = "openai"
api_key = "your-key"

[model.smart]
provider = "openai"
model = "your-model"
```

Replace the model and API key placeholders and run
`chmod 600 ~/.kodrik/config.toml`. The empty `[gateway]` table is
required even for terminal-only use. For a custom endpoint, set `api_base` under
`[provider.openai]`; see [Configuration](docs/configuration.md).

Launch the terminal UI or ask a single question:

```sh
kodrik
# Or ask a single question:
kodrik ask "What should we explore today?"
```

To use a different directory for configuration and state, put `config.toml`
there and run `kodrik --data-dir /path/to/kodrik` (or
`kodrik --data-dir /path/to/kodrik gateway` for the gateway). Without the flag,
Kodrik still uses `~/.kodrik`.

Kodrik uses [Catppuccin](https://catppuccin.com/palette/) colors for text and
highlights while preserving the terminal background.
It defaults to Mocha and uses Latte when the last value in `COLORFGBG` is
`7` or `15`.

Type `/` to browse commands. Filter by command prefix or a word in the
current interface language. Enter runs the selection, Tab completes it and
Esc closes the menu. Use `/new` for a fresh conversation and `/sessions`
to reopen a saved one. The welcome screen lists up to three recent or pinned
sessions for this project. In terminals at least 100 columns wide and 12 rows
high, the session picker previews the selected conversation after a short pause.
Use `/stats` for exact token counts and the cache percentage. Press Esc or
start typing to dismiss the report.
Multiple terminal UI instances keep independent session selections. Type `@` in
the message composer to find files in the local launch directory by name or path.
Use the arrow keys to select a result, Enter or Tab to insert its relative path
without sending the message, or Esc to close the list. File contents aren't attached.
Launch from the directory where you want shell and file tools to work.

Consecutive successful reads and searches from the same tool and device can
appear as one row. Use Ctrl+T to expand or collapse received commands and results inline
in the conversation. The editor and normal chat scrolling remain available;
there is no separate viewer. Output omitted by the tool itself cannot be
restored; truncation markers and temporary-file paths remain visible.
Tool headers separate the device and completion status from the command.
Commands use a soft-blue `$` line; output stays neutral, with an amber stderr
label. The compact view keeps the tail of both streams, and Ctrl+T reveals the
full received arguments and result.

To keep the agent and memory on a server instead, pair your device with
`kodrik connect`, then launch `kodrik --remote`. Local access starts detached and
requires `/attach` followed by `/attach yes`. See [Remote TUI](docs/remote-tui.md)
for its separate configuration, data disclosure and cleanup limits; shell/MCP
are not sandboxed. There is no remote `ask` mode.

The web, TUI and Telegram interfaces support English and Russian. See
[Interface languages](docs/languages.md) for detection and manual selection.

### Telegram and browser chat

To enable Telegram, add a bot to `~/.kodrik/config.toml`:

```toml
[gateway.telegram]
type = "telegram"
token = "your-bot-token"
```

To enable browser chat and published pages locally, add:

```toml
[web]
enabled = true
listen = "127.0.0.1:8080"
base_url = "http://127.0.0.1:8080/"
```

Set the owner password if using password login, then run the gateway:

```sh
kodrik web set-password
kodrik gateway
```

Open [the local chat](http://127.0.0.1:8080/app/chat) and sign in with the owner
password or through your configured Telegram bot. The gateway serves both
Telegram and the enabled web interface; terminal mode does not start the server.
For remote access, configure HTTPS following [Web pages](docs/web-pages.md).

When Kodrik asks a question with choices in Telegram or web chat, choose a
button or write your own answer. In Telegram, reply directly to the question
message to send your own text. Work that does not depend on the answer can
continue in the meantime. Your answer returns to the original conversation;
choosing an option does not approve any tool action.

The owner can manage Bearer-authenticated webhooks from **Webhooks** in the chat
sidebar or ask the agent to manage them using its `webhooks` tool.
Each delivery starts a separate agent conversation using your saved
instruction. See [Webhooks](docs/webhooks.md) for request examples and limits.
The owner agent can use `messages` to send text to the owner's Telegram chat or
an existing/new web conversation, including when started by a webhook.

For a Homebrew installation, run the gateway in the background after configuration:

```sh
install -d -m 700 ~/.kodrik/workspace ~/.kodrik/logs
brew services start suinly/tap/kodrik
brew services info suinly/tap/kodrik
```

Stop the foreground gateway first. Run the service commands as your regular user,
without `sudo`. The background gateway works in `~/.kodrik/workspace` and writes
logs to `~/.kodrik/logs/`. If you previously used the source installer, follow
[migration instructions](docs/homebrew.md#migrate-from-the-source-installer)
before starting the brew service.

Configuration and state live in `~/.kodrik/`. Each user shares personal history,
memory and skills between Telegram and web; CLI/TUI always uses the configured
owner. Access requires an owner-issued invitation; groups are disabled. The owner
and invited users can invoke guest mode in private chats with other people. Each
pair shares guest history, memory, lists and sandboxed tools, separate from their
personal memory and files. The agent identifies each speaker by Telegram user ID.
Invited users use Bashkit with a persistent
virtual filesystem; CLI/TUI and the configured owner's personal chats retain
native shell and file tools. Set `[owner]` to link your Telegram identity to the
owner's state and native tools; without it, all Telegram chats use Bashkit.
Create a separate link for each person with `kodrik invites create --label "Alice"`.
See [invitations](docs/web-chat.md#owner-managed-invitations) and [Configuration](docs/configuration.md).

### Source-based macOS service installation

With the build requirements above and a code-signing identity named `Kodrik Local`
available in your keychain, run `./scripts/install-macos.sh` from the checkout.
The installer requires this identity and stops if signing fails. For a manual
build without service installation, use the commands above. Homebrew installations
use `brew services` instead; do not run this installer over a brew-managed service.

The installer builds and installs `~/.local/bin/kodrik`, creates a configuration
template if needed, and manages the per-user gateway LaunchAgent. On a fresh
install, fill in `~/.kodrik/config.toml`, configure Telegram and/or web, then rerun
the installer to start the gateway. Re-running installs the current checkout and
restarts the service. Logs live in `~/.kodrik/logs/`. Add `~/.local/bin` to your
shell's `PATH` for terminal use. See [Operations](docs/operations.md).

### Updates and releases

Homebrew installations update with `brew upgrade suinly/tap/kodrik`. Finish active
conversations before restarting the service; see the
[update procedure](docs/homebrew.md#update-and-restart) for preserving running
processes and verifying restart. Configuration and history remain in `~/.kodrik/`
when the package is upgraded or uninstalled.

Linux installations update by rerunning `install-linux.sh`; the running gateway
is restarted separately. See [Linux updates](docs/linux.md#update-and-restart).

Homebrew release binaries use ad-hoc signing, without Apple notarization.
Maintainers can follow [GitHub setup and release steps](docs/homebrew.md#maintainer-setup):
a version tag creates a tested draft release, publication opens a formula PR in
the tap, and merging that PR makes the version available through Homebrew.
Releases can also be built and verified locally before uploading their artifacts.

## Documentation

### Built-in skills

Kodrik embeds `skill-creator`, `self-update`, and `web-pages` in the executable.
See [Skills](docs/skills.md) for user-installed skills, discovery, and overrides.

### Guides

Start at the [documentation index](docs/index.md), or go directly to:

| Task                                       | Guide                                                                                |
| ------------------------------------------ | ------------------------------------------------------------------------------------ |
| Install and launch                         | [Getting started](docs/getting-started.md)                                           |
| Install with Homebrew or publish a release | [Homebrew](docs/homebrew.md)                                                         |
| Configure models or Telegram               | [Configuration](docs/configuration.md)                                               |
| Find commands and shortcuts                | [Using Kodrik](docs/usage.md)                                                        |
| Connect a device to the server agent        | [Remote TUI](docs/remote-tui.md)                                                      |
| Understand memory and learning             | [Memory](docs/memory.md) · [Companion](docs/companion.md)                            |
| Manage sessions and context                | [Sessions](docs/sessions.md)                                                         |
| Create reusable workflows                  | [Skills](docs/skills.md)                                                             |
| Send photos or inspect screenshots         | [Images and vision](docs/vision.md)                                                  |
| Keep diaries and structured records        | [Datasets](docs/datasets.md)                                                         |
| Create tables, charts and forms            | [UI documents](docs/ui-documents.md)                                                 |
| Publish pages and dashboards               | [Web pages](docs/web-pages.md)                                                       |
| Chat in the browser                        | [Web chat](docs/web-chat.md)                                                         |
| Search the web and read links              | [Web research](docs/web-research.md)                                                 |
| Back up state or understand crash recovery | [Storage](docs/storage.md) · [Durable recovery](docs/durable-recovery.md)            |
| Update or troubleshoot                     | [Operations](docs/operations.md) · [Troubleshooting](docs/troubleshooting.md)        |
| Contribute to the code or documentation    | [Development](docs/development.md) · [Documentation conventions](docs/publishing.md) |

## License

Kodrik is licensed under the [MIT License](LICENSE).
Third-party components retain their respective licenses.
