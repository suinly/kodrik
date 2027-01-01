# Development

## Classic agent loop

Run the loop with a scripted model and an in-memory tool from the repository root.

```sh
cargo run --locked -p agent-core --example minimal
cargo test --locked -p agent-core
```

The [example](../crates/agent-core/examples/minimal.rs) doubles 21 and checks that
the next model step sees 42. It needs no credentials, database or running server.

[agent-core](../crates/agent-core/src/lib.rs) drives the sequence of model steps
and ordered calls. Implement `Host` to try a different model or tool set.
`generate` can also supply pending calls after a restart. In `execute`, save
each tool result before returning, including failures the model can handle.
Returning an error stops the run immediately. Override `finish` to handle
input that arrived during generation.

Kodrik's [ClassicRun](../src/agent/core.rs) implements this interface for
ordinary conversations, wakeups and recovery. Keep product-specific tools,
permissions, billing and checkpoints on that side of the interface.

## Conversation history

[agent-messages](../crates/agent-messages/src/lib.rs) uses `agent-protocol`
for tool exchanges and images. `Message<File>` takes the host's attachment
reference, not a storage backend. Kodrik supplies `FileAttachment` in
[message.rs](../src/agent/message.rs) and keeps wakeup visibility and context
truncation there. Use `tool_boundaries` to avoid splitting a group of calls
and results. Run `cargo test --locked -p agent-messages` independently.

## Tool data and execution

Use [agent-protocol](../crates/agent-protocol/src/lib.rs) directly for `ToolCall`,
`ToolResult`, `ToolOutput` and `Image` in saved history or provider adapters.
It depends only on Serde and serde_json by default. Reading stored image data
does not validate it. Enable `image-input` for `Image::from_bytes` when accepting
new images. Check the standalone format with `cargo test --locked -p agent-protocol`.

`agent-tools` depends on `agent-protocol`, enables `image-input` and re-exports
the data types for existing tools. Keep execution and replay policy out of the
protocol. `agent-core` needs neither crate; the host connects them.

Implement [`agent_tools::Tool`](../crates/agent-tools/src/lib.rs) in a separate
Rust crate to share a tool between hosts. The [Echo test](../crates/agent-tools/tests/shared.rs)
uses one tool directly and through the classic loop. Run it with
`cargo test --locked -p agent-tools`. Neither path needs a Kodrik server.

Within Kodrik, `crate::agent::tools::Tool` re-exports the same trait.
Register implementations in `ToolRegistry` in [bootstrap](../src/bootstrap.rs).
The host must check availability, permissions and remote leases before
dispatch. Calling `Tool::execute` directly bypasses those host checks.
Keep the default `ReplayPolicy::Never` unless repeating an interrupted call
is safe. Use `Image::from_bytes` to validate image output.

## Build and test

Use a current stable Rust toolchain and Node.js 22.22.3+ on 22.x, 24.15+ on 24.x,
or 26+. From the repository root:

```sh
npm ci --prefix web
npm run build --prefix web
cargo build --locked
cargo test --locked
cargo clippy --all-targets --locked
cargo fmt --check
git diff --check
```

The Nuxt static build is embedded by the Rust build. For browser and protocol tests:

```sh
npm exec --prefix web -- playwright install chromium
npm test --prefix web
```

These tests start a local Axum server with a deterministic fake model and a
temporary data directory. They validate the real SSE snapshot reader and
Chromium flows without provider credentials. Rebuild frontend assets before
running them. Test screenshots are written to the system temporary directory.

Some tests use local network listeners for provider fixtures. An environment
that blocks loopback binding cannot run those tests successfully; rerun them
in an environment that permits local listeners. Those failures do not establish
a provider integration regression.

## Homebrew distribution

Homebrew formula generation, release validation and maintainer setup are described
in [Homebrew releases](homebrew.md#maintainer-setup). Run
`brew ruby scripts/test-homebrew.rb` to check generated formulas and launchd
settings with Homebrew's real Ruby libraries, and `actionlint` to validate the
release workflows. Neither check installs Kodrik or starts a service.

## Source map

| Path | Responsibility |
| --- | --- |
| `src/main.rs`, `src/commands/` | CLI dispatch, one-shot mode, TUI and gateway entry points |
| `src/config.rs`, `src/bootstrap.rs` | Configuration, providers, tools and service assembly |
| `src/agent/core.rs`, `runner.rs` | Agent execution and conversation lifecycle |
| `src/agent/subagents.rs`, `tools/subagents.rs` | Parent-bound child sessions, durable input, lifecycle controls and tool schemas |
| `src/agent/context.rs` | Prompt and session context snapshots |
| `src/agent/session/` | Transactional SQLite sessions, checkpoints and legacy JSON import |
| `src/agent/system_one.rs`, `command_audit.rs`, `group_reply.rs` | Independent decisions, batched tool audit and durable approvals, and group participation policy |
| `src/agent/llm/` | Provider contract and OpenAI Responses and Chat Completions adapters |
| `src/agent/tools/` | Tool schemas, execution and registration |
| `src/agent/memory.rs`, `companion.rs`, `learning.rs` | Explicit memory and automatic learning |
| `src/agent/skills.rs`, `skills/builtin.rs` | Skill discovery and embedded-bundle installation |
| `src/gateway/` | Event handling and proactive scheduling |
| `src/interfaces/` | Interface abstraction and Telegram transport |
| `src/web/` | Page publication, owner authentication, chat API and SSE projection |
| `web/` | Nuxt 4 / Nuxt UI frontend, static build and browser tests |
| `skills/`, `build.rs` | Built-in skill bundle and rebuild tracking |

Paths abbreviated after a comma are relative to the same directory as the first
path. Most tests live next to their implementation in `#[cfg(test)]` modules.

## Request flow

1. A command or gateway submits input to the agent runner. For ordinary group
   messages the gateway first asks System One whether to reply, before any
   visible activity. Silent inputs are saved without starting the agent.
2. In private Telegram, the foreground agent handles an unrelated incoming
   topic using `session_search`, then `switch_session` to a
   suitable existing personal dialogue or a new one if none fits. The handoff
   uses the durable run transition, not a System One routing decision. Other
   interfaces do not automatically switch dialogues.
3. The agent loads or reuses context snapshots, adds the current time in
   `companion.timezone` before each model call and executes requested tools.
   The clock is live context, not a persisted snapshot.
4. Messages and session state are persisted; substantive successful turns may
   trigger a separate learning review.

The proactive gateway path uses a separate agent with history and encyclopedia
tools, plus web search/reading when configured, with the same live clock context. It shares the primary
provider, but has bounded calls and output. See [Companion](companion.md) for its delivery semantics.

## Extending the agent

Implement the `Tool` trait under `src/agent/tools/` and register the tool in
`src/bootstrap.rs`. Registration for the foreground agent does not automatically
grant access to proactive research. Keep that tool set explicit.

Use System One for bounded choices with a clear validation and fallback policy;
group participation and command/tool review are its consumers. A new consumer should define its own
state, question, criteria and error handling rather than embedding side effects
in the decision provider.

Tool review runs before the common tool execution checkpoint, so native tools,
Bashkit, MCP and child agents use the same gate. Batch verdicts require exact ID coverage;
malformed or failed decisions require confirmation for every call in that batch.
Approval records are bound to immutable tool names and arguments and a live run in SQLite. Human
decision endpoints are session-scoped and are not exposed as model tools.
Session audit settings live separately from transcript/checkpoint payloads and
are bound to the session generation. Child agents read the current parent setting.
New session generations capture the user's profile default atomically with their
first save; the fallback is Trusted. Trusted skips review, Review batches System One
requests, and Ask requires a human decision for every shell call without a reviewer.
An Ask record is re-reviewed when switching to Review; reviewed Safe records need
human approval in Ask. Reason codes are localized at each interface boundary.
The execution-intent transaction rechecks both the verdict and session setting;
if either changed, the agent returns to the approval gate before starting a tool.
Claimed invocations no longer accept approval decisions.

Update the relevant feature page and [configuration reference](configuration.md)
when behavior or settings change. See [Documentation conventions](publishing.md) for
documentation checks and structure.

## Durable recovery fixtures

[Durable recovery](durable-recovery.md) maps each crash boundary to its executable
test and describes the optional checkpoint benchmark. The new process gates and
fault injection live in `src/agent/durable_fixture.rs` under `cfg(test)`; no
production flag can activate them. `storage_recovery_tests.rs` checks real backup,
restore and migration. These suites require disposable child processes; the
process/service fixtures also require local HTTP listeners. A sandbox denial is
not a passing test and must be rerun with appropriate execution permissions.

## Horizon browser experiment (stage 0, hybrid)

The standalone `gpui-client` defaults to synthetic messages. Rust stores the feeds.
GPUI draws Blob; the Ink-only browser host owns the bottom-aligned feed, scroll,
selection and controls. DOM coordinates anchor Blob below the last reply.
It does not replace Web Chat. Reload to restart the simulated ESP32 task.

```sh
cd gpui-client
rustup target add --toolchain 1.100.1 wasm32-unknown-unknown
cargo install wasm-bindgen-cli --version 0.2.131 --locked --root target/tools
cargo test --locked
./build-web.sh
python3 -m http.server 8768 --bind 127.0.0.1 --directory target/site
```

In another terminal run `cd gpui-client && node smoke.mjs` with Chrome and
`web`'s Playwright dependencies installed. This macOS test uses the clipboard.
Screenshots: `target/{375,1280}.png` and `target/{375,1280}-sent.png`.

Chrome 159.0.8154.113 on macOS (WebGPU), 375×760 and 1280×800: multiline
input, draft restoration, simulated streaming, mouse selection and clipboard
round-trip passed. Chrome now exposes the streamed reply as StaticText in the
main feed. The previous canvas-only version failed this check; the separate
transcript dialog is no longer needed.

Run `node compat.mjs` for CDP composition (raw and character Enter), Tab order,
accessible control names, reduced motion, simulated keyboard resizing and an
isolated WebGL2 gradient. Chrome 159 passed these checks; screenshots are in
`target/compat/`. Physical mobile keyboards, native IMEs, Safari/iOS, Firefox
and screen reader navigation remain unverified. Debug WASM is about 79 MiB.

The preview defaults to synthetic messages. `?horizon=1&id=<web-session-uuid>`
selects a single owner session and requires an authenticated same-origin gateway.
The static server alone does not provide API routes. Run `node live.mjs` against
that server for a Chrome test with intercepted API calls, and `node --test
transport.test.mjs` for snapshot, reconnect and acknowledgement handling.
Reconnecting restores observation, not paused work. Session-wide stop is not
used because it could cancel a successor run.

For a live preview, after building the site, run `node preview.mjs https://your-gateway.example`
from `gpui-client` with Chrome and the web project's Playwright installed.
Use only a trusted build and gateway: local assets run with the authenticated
site's permissions in an isolated Chrome window. Sign in normally there.
Only this window serves `/__horizon/` locally. The temporary picker filters
up to 100 sessions to personal web conversations. Sends and stops are real.
Close the window to discard the browser context. No gateway deployment is needed.
Run `node --test *.test.mjs` for transport and loopback login/reload tests.

On macOS, build the debug gateway (`cargo build --locked` at the repo root)
and preview, then run `python3 -I test-gateway.py` from `gpui-client`. Open
its printed URL or pass it to `node gateway.mjs '<URL>'` to drop a send
acknowledgement and reload mid-stream. Use synthetic input only: this loopback
proxy supplies a temporary authenticated session, not a login screen. The
sandboxed gateway uses a temporary data directory and a local fake provider.
Stop with Ctrl+C. `--check` exits after the initial provider round trip.

## Horizon acceptance checks

Use the isolated macOS fixtures from the repository root. Rebuild after edits:
Gateway embeds the web files, whereas the preview tests use `gpui-client/target/site`.

```sh
cargo build --offline --locked
cargo test --offline --locked -p kodrik --lib -- horizon telegram_spaces chat::tests::approvals telegram_questions
(cd gpui-client && node --test *.test.mjs)
python3 -I gpui-client/restart-gateway.py
python3 -I gpui-client/test-gateway.py --hosted
python3 -I gpui-client/test-gateway.py --hosted --webkit
PLAYWRIGHT_BROWSERS_PATH="$PWD/gpui-client/target/pw" web/node_modules/.bin/playwright install firefox
CFFIXED_USER_HOME="$(mktemp -d /private/tmp/kodrik-ff.XXXXXXXX)" \
  PLAYWRIGHT_BROWSERS_PATH="$PWD/gpui-client/target/pw" python3 -I gpui-client/test-gateway.py --hosted --firefox
```

2026-12-31: 29 selected Rust tests and 18 client tests passed. Hosted Chromium
159.0.8154.113 and WebKit 27.2 passed enrollment, photo preview, send, reload,
isolation and reversible enrollment. Firefox revision 1555 failed before navigation
(`Could not find profile folder`). WebKit with an iPhone user agent is not iOS.
Restart during model streaming recovered the original run with one visible answer;
the model was called twice. This does not prove exactly-once external actions.

2027-01-01: Adding `--branch` to the hosted commands above verified explicit
thread creation, browser Back/Forward with independent in-memory drafts, and
return via the header without another submission in Chromium 159, WebKit 27.2
and Firefox 157. The client suite also verifies focus on a main-feed search
result selected from a thread. Drafts are not persisted across reloads.

2027-01-01: Chromium 159.0.8154.113, Firefox 157.0 and WebKit 27.2 passed both
hosted scenarios. On this Mac the temporary `CFFIXED_USER_HOME` above resolved
Firefox startup. Append `--read-sync` to each hosted command for the second test:
two isolated contexts (375×760 and 1280×800) use the same test account. Neither
marks the reply read while search is open. Closing search on the first sends one
acknowledgement; the second clears its badge and retains its draft. This tests
the shared Gateway, not two physical devices or Telegram delivery.

Still required: on a physical iPhone test IME composition, keyboard resize, focus,
selection and Back with a draft. With two approved devices and a private test link,
verify unread clearing, simultaneous answers, notification suppression and unlinking.
The local Telegram tests simulate message bindings; they do not send real messages.
