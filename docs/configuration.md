# Configuration reference

Standalone Kodrik and the gateway read `config.toml` from the data directory,
which defaults to `~/.kodrik`. Pass `--data-dir /path/to/kodrik` to use another
directory for configuration and state. Restart the process after changing the
configuration. The flag does not move existing files.

If `config.toml` is missing, an interactive `kodrik`, `kodrik ask`, or
`kodrik gateway` launch offers first-run setup. It asks for a model ID, an
optional OpenAI-compatible API URL, and an API key without echoing it. Setup
never replaces an existing file. An interactive first launch of the gateway
sets up local-only web chat at `http://127.0.0.1:8080/`; set the owner password
with `kodrik web set-password` in the same data directory. For unattended
launches, create the file in advance.

`--data-dir` is global and can go before or after a command, including nested
commands. Use the same directory for the gateway and its administrative
commands, for example:

```sh
kodrik --data-dir /path/to/kodrik gateway
kodrik web set-password --data-dir /path/to/kodrik
kodrik invites list --data-dir /path/to/kodrik
kodrik runs --store web list --data-dir /path/to/kodrik
kodrik request-restart 12345 --data-dir /path/to/kodrik
```
Settings are literal TOML values; environment-variable interpolation is not
implemented. Keep API keys and bot tokens out of the repository.

## Minimal configuration

```toml
[gateway]

[provider.openai]
type = "openai"
api_key = "your-key"

[model.smart]
provider = "openai"
model = "your-model"
```

At least one model provider and the `gateway` table are required. An empty
gateway table allows terminal use without Telegram.

## Remote client configuration

Running `kodrik` without flags opens the remote TUI when `[remote]` is set in
`config.toml`. Use `kodrik --local` to force local TUI. A legacy `remote.toml`
on its own does not change the default mode; use `kodrik --remote` to migrate it.

`kodrik connect` and `kodrik --remote` read `[remote]` from the default
`config.toml`, or from a TOML file supplied with `--remote-config` (which must
also contain `[remote]`). Settings, including `[remote.mcp.<name>]`, stay nested;
the device credential remains separate. If `[remote]` is absent, a legacy
default `remote.toml` migrates automatically; the old file is kept, `skill_roots`
is discarded and no skills are selected. For custom legacy files, manually move
keys into `[remote]`, excluding `skill_roots`. See [Remote TUI](remote-tui.md#configure-and-pair)
for defaults, pairing/revocation and HTTPS rules.

When `[remote]` is missing, interactive `kodrik connect` and `kodrik --remote`
ask for the server URL and show the pairing code (after attempting the legacy
default-file migration described above). If the configuration exists but the
device credential is missing, interactive `kodrik --remote` offers pairing
with the configured server.

## Providers and models

Each `[provider.<name>]` defines a named connection. Kodrik defaults to the OpenAI
Responses API over HTTP. Multiple models can reference the same connection.

| Field | Required | Meaning |
| --- | --- | --- |
| `type` | Yes | `"openai"`, the supported adapter |
| `api_key` | Yes | API credential |
| `api_base` | No | Custom API base URL; omitted uses the adapter's OpenAI default |
| `protocol` | No | `"responses"` (default), `"websocket"` or `"chat_completions"` |
| `tool_discovery` | No | `"compatible"` (default) or `"native"`; see below |

Use `protocol = "chat_completions"` for servers implementing only
`/chat/completions`. This mode uses compatible tool discovery. The server must
support tool calls and the input types you use. Restart Kodrik after changes.

Use `protocol = "websocket"` for Responses over WebSocket. Kodrik sends only
new input when the previous output, history and request settings match on
the same connection. It sends full history over HTTP if the handshake fails
or the server rejects an expired response ID.

On the official OpenAI endpoint, Kodrik sends `store = false` and requests
encrypted reasoning on reasoning models. Encrypted items associated with tool
calls are stored in session history and replayed only for the same endpoint
and model. GPT-5 models other than Chat and Pro default to medium effort and
automatic summaries. Explicit effort takes precedence. Compatible endpoints
keep their existing defaults.

### Tool discovery and prompt caching

The default `tool_discovery = "compatible"` uses stable `mcp_search` and
`mcp_call` function definitions. Search returns the selected tool schemas in
conversation history instead of changing the request's top-level tool list.
Actual calls retain the tool's normal access checks, approvals and replay policy.

Set `tool_discovery = "native"` on a provider whose upstream model and route
support client-executed Responses API `tool_search`:

```toml
[provider.openai]
type = "openai"
api_key = "your-key"
tool_discovery = "native"
```

Native discovery returns definitions in the `kodrik` namespace with
`defer_loading`, appending them to history. The native Codex/Responses routes in
OmniRoute and 9Router preserve this representation in the versions checked for
this implementation. A route that translates Responses to Chat Completions does
not preserve native discovery semantics; use `"compatible"` there. The router's
name alone does not establish upstream support. Kodrik does not retry a failed
native request using another protocol.

Restart the process to apply the setting. Existing sessions remain readable;
changing discovery mode changes the wire representation and causes a one-time
prefix change. Compaction also replaces part of the prefix, and a tool whose
definition is no longer in the compacted context may need to be discovered again.
Conversation requests include an opaque `prompt_cache_key` that stays stable
for the same conversation generation and model. This helps the provider route
repeated requests to the same cache, but does not guarantee a particular hit
rate: matching prefixes, upstream routing and cache retention still matter.

### Model profiles

Each `[model.<role>]` sets `provider` (the connection name), `model` (the API
model ID) and optionally `context_window_tokens`, `reasoning_effort` and
[token prices](#optional-token-prices).
`context_window_tokens` is a positive integer used by the web chat usage indicator.
It defaults to `250000` (also for legacy model configs and IDs without a profile),
is not discovered from the provider, and does not change the actual API limit or
the `sessions.compact_threshold_tokens` setting.
Supported effort values are `none`, `minimal`, `low`, `medium`, `high`, `xhigh`,
and `max`; choose a value accepted by the selected model and endpoint. If omitted,
the endpoint default applies except for the GPT-5 defaults described above.

Use `smart` for regular conversations, `fast` for routine work and background
calls, `deep` for complex reasoning, and `vision` for work that depends on images
or screen contents. Only configured roles appear in the model picker. Configure
at least `fast` or `smart`. If only `smart` is configured, it also fills `fast`.

The example uses [OpenAI Standard rates](https://developers.openai.com/api/docs/pricing)
as checked on November 24, 2026, for requests with up to 272,000 input tokens.
These rates are for estimates, not invoices: Kodrik does not apply long-context
or service-tier adjustments, cache write charges, or tool fees.

```toml
[provider.openai]
type = "openai"
api_key = "your-key"
# api_base = "https://your-provider.example/v1"

[model.fast]
provider = "openai"
model = "gpt-6-luna"
reasoning_effort = "low"
# context_window_tokens = 250000

[model.fast.rates]
input_usd_per_million = 0.10
cached_input_usd_per_million = 0.01
output_usd_per_million = 0.50

[model.smart]
provider = "openai"
model = "gpt-6.2-sol"
reasoning_effort = "medium"

[model.smart.rates]
input_usd_per_million = 2.00
cached_input_usd_per_million = 0.10
output_usd_per_million = 10.00

[model.deep]
provider = "openai"
model = "gpt-6.2-astra"
reasoning_effort = "medium"

[model.deep.rates]
input_usd_per_million = 8.00
cached_input_usd_per_million = 0.40
output_usd_per_million = 40.00

[model.vision]
provider = "openai"
model = "gpt-6.1-terra"
reasoning_effort = "medium"

[model.vision.rates]
input_usd_per_million = 1.00
cached_input_usd_per_million = 0.05
output_usd_per_million = 5.00
```

Existing configurations still work. New `[model.fast]` and `[model.smart]`
override the matching legacy role. Among legacy tables, `[provider.fast]`
takes precedence over `[provider.system_one]` and `[provider.smart]` takes
precedence over `[provider.primary]`. Auto starts on `smart` with `[model.smart]`;
otherwise it keeps the original `fast` default. The `fast` fallback to `smart`
is resolved at startup, not as a retry after a provider error. See
[model routing](sessions.md#model-routing-and-cost).

The **AI review** tool mode uses `fast` to review calls and describe actions
that require confirmation. **Always ask** uses `fast` only for descriptions;
every call still requires approval even if its description is unavailable.
Configure a fast model to reduce the
delay before tool execution. All tool
calls from one model response share one review request, with a separate decision
for each call. Reviews have a 15-second timeout, no retries and a bounded output;
failure requires user confirmation. See [command approvals](usage.md#command-approvals).
The default mode is **AI review**. In **Profile → Tool audit in new conversations**, choose
**Allow all**, **AI review**, **Always ask**, or **Read only** for new sessions. Existing sessions
keep their mode, which can be changed in the chat header. These persistent settings
are stored per user, separately from TOML.

### Optional token prices

Set rates under the model profile (or under the provider table in legacy configurations).
Values are finite, nonnegative USD amounts per million tokens. See `[model.fast.rates]`
and the other profiles in the example above.

The table and individual prices are optional. Leave a price unset if you don't
know it; totals can be partial when applicable rates are missing. Set a rate
to `0` only when that token category is free.

### Live voice sessions

On macOS 14+, `kodrik live` opens Kodrik Live.app next to the executable,
in `~/Applications` or in `/Applications`. Build with `scripts/build-live-macos.sh`
and run `target/release/kodrik live`. For `cargo run --bin kodrik -- live`, first
build with `KODRIK_BUILD_PROFILE=debug scripts/build-live-macos.sh`.
An explicit `--data-dir` opens a new instance for that directory.
The app starts the bundled `kodrik live --bridge` itself. On other platforms
`kodrik live` still runs the loopback bridge. Its stdout endpoint contains a private token;
do not share it. There is no standalone browser page. Voice in the TUI and
Web Chat is not yet available.

During a call, you can preview profile entries locally and select one to share
with Classic on subsequent delegations. Revoking access stops future sharing
but cannot retract data already sent.

You can also allow requests to mute or unmute Mac audio output, not the
microphone. Each change requires separate confirmation within 30 seconds.
Both permissions reset when the call ends.

The bridge reuses the smart connection (fast if absent), including the API key and API base. No `OPENAI_API_KEY` is required. The endpoint must support `POST /live/sessions` under the API base and WebRTC client delegation. The default voice model is `gpt-live-1.2`. To override it:

```toml
[model.live]
model = "gpt-live-1.2"
# provider = "openai" # optional named connection override

[model.live.rates]
usd_per_minute = 0.12 # illustration only; replace with your provider's rate
```

Omit the rates table to hide the estimate. The native client estimates USD from connected seconds, not provider billing records. It excludes setup time and delegated text calls. Live does not replace the smart/fast model for delegation.

## Telegram

Add a named gateway to the minimal configuration:

```toml
[gateway.telegram]
type = "telegram"
token = "your-bot-token"
```

The gateway accepts private messages only from the configured owner and users
admitted through a one-use invitation. Groups are disabled. Guest mode in private
chats is available to those same users, authenticated by the sender rather than
the other person's chat ID. Both directions of a private conversation share one
guest session, memory, datasets and virtual filesystem, identified by the sorted
pair of participant IDs. Other pairs and personal spaces remain separate.
Each model turn checks the current caller's access, even if the other participant
has lost access. Sender ID, name, username and quoted reply context reach the agent.
The name `telegram` is configurable; multiple named gateways are supported.
Run `kodrik gateway` to start polling. Create a separate link manually for each
person using `kodrik invites create --label "Alice"`; see
[owner-managed invitations](web-chat.md#owner-managed-invitations).
Each admitted user gets personal memory, skills, history, attachments and background
tasks, shared by private Telegram chats and web login. Only admitted users' saved
spaces and background tasks load on startup. CLI/TUI always uses the configured
owner. Other users use Bashkit's virtual filesystem.

To grant native shell access to your private chat, configure its positive user ID
and the matching gateway name:

```toml
[owner]
interface = "telegram"
user_id = 123456789
```

The gateway name must exist in the configuration. Without `[owner]`, all Telegram
users still require invitations and use Bashkit; CLI/TUI retain native access. Bashkit has no host
filesystem, inherited environment or network access, and never falls back to the
real shell. Wikipedia and optional web research remain separate tools. See [Storage](storage.md)
for paths and the one-time migration of existing owner data.

## MCP servers

Add named MCP servers using Streamable HTTP:

```toml
[mcp.rustrak]
type = "http"
url = "https://rustrak.suinly.com/mcp"

[mcp.rustrak.headers]
Authorization = "Bearer YOUR_TOKEN"
```

`type` and `url` are required; `headers` is optional and accepts HTTP header
names and literal string values. Add another `[mcp.<name>]` table for each server.
Restart Kodrik after changes. Environment-variable interpolation is not supported.
Keep tokens in the local configuration, outside the repository.

### OAuth for HTTP MCP

Add an `oauth` table to enable authorization code login with S256 PKCE.
Use HTTPS except for loopback testing. Do not combine OAuth with `Authorization`
or `Host` headers.

```toml
[mcp.docs]
type = "http"
url = "https://docs.example.org/mcp"

[mcp.docs.oauth]
# client_id = "registered-client-id"
# hosted_base_url = "web" # optional, public clients only
# scopes = ["read"] # fallback when the server does not advertise scopes
redirect_port = 8765
# issuer = "https://auth.example.org" # select an advertised issuer
# client_secret_env = "DOCS_CLIENT_SECRET" # confidential clients only
```

An explicit `client_id` takes precedence. By default, register the loopback URI
`http://127.0.0.1:8765/callback` (adjust the port as needed). For a public client,
`hosted_base_url = "web"` requires `[web]` with `enabled = true` and an HTTPS
`base_url` in the same file. Kodrik preserves the path prefix and appends
`/oauth/mcp`: `https://example.org/app/` becomes `https://example.org/app/oauth/mcp`.
Alternatively, set `hosted_base_url` to a trusted HTTPS base without credentials,
query or fragment. Kodrik appends `/callback` to the resulting base.
Deploy the routes first (see `deploy/mcp-oauth/README.md`). The browser forwards
the code to the local listener; the CLI exchanges it for tokens.

Without a client ID, Kodrik uses `<hosted_base_url>/client.json` if the server
supports client metadata documents and the base is configured. Otherwise it
uses dynamic registration if available. If neither applies, set `client_id`.

Run `kodrik mcp login docs` on the machine running Kodrik. Open the printed
link in a browser on that machine within five minutes, then restart Kodrik.
For a browser on another machine, use `kodrik mcp login docs --manual` and paste
the full redirect URL into the hidden prompt. Never share that URL.
For confidential clients set both `issuer` and `client_secret_env`; the token
endpoint must share the issuer's origin. Provide the environment variable at
login and during refresh. Never put the secret in the config or MCP headers.
Only use trusted configurations: shell tools can access the process environment.

Kodrik sends bearer tokens and refreshes them before expiry when the server
supplies both an expiry and a refresh token. It does not replay a failed tool
call. For 401 or 403 `insufficient_scope`, log in again. Kodrik prefers scopes
from the saved Bearer challenge, then protected resource metadata, then the
configured fallback. Tokens are
stored unencrypted in private files under `mcp-oauth` in the data directory.
`kodrik mcp logout docs` forgets the current configuration's tokens locally;
it does not revoke them at the issuer. Log out before changing or removing the
configuration. An OAuth client
for a third-party API alone does not turn it into an MCP server.

Kodrik initializes each configured server and discovers all pages of tools at
startup. A connection or discovery failure stops startup with the server name;
initialization and discovery share a 30-second deadline per server. Tool calls
have a 60-second deadline. Use the final endpoint URL: redirects are not followed.
URLs must use HTTP(S), without embedded credentials or a fragment.

Tools appear as `mcp__rustrak__<tool>`. The complete name must be at most 64 ASCII
letters, digits, underscores or hyphens; invalid or duplicate names fail startup.
The complete catalog stays in the application. The model initially receives
`mcp_search`, not all MCP schemas. It searches server/tool names and descriptions;
matching schemas become available on the next model request. Search defaults to
8 matches and accepts a limit of 1–16. Use an exact qualified name to find one
function. Queries use words from the original names/descriptions; English
keywords usually work best for English MCP catalogs.

Up to 32 recently discovered MCP tools remain advertised alongside built-ins,
within a total budget of 128 functions. Searching again reloads an older tool.
Selections are reconstructed from successful search results in saved history,
including after compaction and restart, and are not shared between conversations.
The complete catalog remains searchable. This uses ordinary function calls and
requires no native `tool_search` support from the provider.

The selected server input schemas are passed through with non-strict function calling.
Text, structured results and `isError` are preserved in tool results and history.
Headers are not included in tool definitions, search results or arguments.

Only the owner's foreground agent receives these tools (CLI/TUI and the owner's
personal chats). Isolated users, guest spaces and proactive research do not
connect to the configured servers. Calls use the server token's permissions,
including write operations. Calls are never marked safe for crash replay, and
HTTP failures or expired MCP sessions do not automatically repeat the request.
Local metadata searches are read-only and safe to repeat during recovery.
A timeout may leave the remote operation's outcome unknown. If the server expires
an MCP session, restart Kodrik to reconnect.

This version supports HTTP tools only. stdio, the legacy HTTP+SSE transport,
OAuth login flows, prompts, resources and interactive tool responses are not
implemented.

## Sessions

```toml
[sessions]
compact_threshold_tokens = 250000
compact_background_margin_tokens = 50000
restart_limit = 5
```

| Field | Default | Meaning |
| --- | --- | --- |
| `restart_limit` | `5` | Consecutive crashed attempts in one semantic phase before parking; `0` disables automatic recovery |
| `compact_background_margin_tokens` | `50000` | Start preparing a summary this many tokens before the blocking threshold; `0` disables background only |
| `compact_threshold_tokens` | `250000` | Automatically summarize old context at this estimated input size; `0` disables, otherwise at least `4096` |

Legacy `sessions.auto_switch` and `sessions.idle_minutes` keys are accepted but
ignored; they no longer control runtime behavior. The foreground agent must
search for a suitable personal session when a message starts an unrelated topic,
then switch to it or create a new dialogue if none fits. System One does not
route sessions. See [Sessions](sessions.md) for handoff behavior and restrictions.

For a nonzero threshold, the background margin must be smaller than the threshold.
If an existing configuration uses a threshold of 50,000 or less, explicitly set
a smaller margin (or `0`); the default margin would fail validation.

Choose a compaction threshold below your model's context window, leaving room for
output and estimation error. It is not an automatically discovered model limit.
See [context compaction](sessions.md#automatic-context-compaction) for estimation
and failure handling.

## Companion

All values below are defaults; the section may be omitted:

```toml
[companion]
learning_enabled = true
proactive_enabled = true
timezone = "Europe/Moscow"
proactive_hour = 12
quiet_start = 22
quiet_end = 9
# Optional explicit recipient: set both fields together.
# interface = "telegram"
# chat_id = 123456789
```

| Field | Meaning |
| --- | --- |
| `learning_enabled` | Review successful substantive conversations for durable lessons |
| `proactive_enabled` | Allow at most one daily research/delivery attempt while the gateway runs |
| `timezone` | IANA timezone used for live agent clock context and the proactive schedule |
| `proactive_hour` | Earliest local hour for the daily attempt |
| `quiet_start`, `quiet_end` | Quiet-hour interval; hours must be 0–23 and differ |
| `interface`, `chat_id` | Explicit gateway key and positive private chat ID |

Without an explicit recipient, initiative goes to the configured owner's private
chat. Without an owner, initiative stays disabled with a warning until a recipient
is specified. For an explicit recipient, `interface` is the key from
`[gateway.<key>]`, such as `telegram`, and `chat_id` must be positive. Invalid
explicit recipients produce an error. The bot must be able to send to that chat.

Research also requires an active interest and at least ten minutes without
gateway activity. These are not configurable fields. See [Companion](companion.md)
for cancellation, budgets and daily-attempt semantics.

## Web research

Set `backend` to switch without deleting either URL:

```toml
[research]
backend = "searxng" # "searxng", "degoog", or "provider"
searxng_url = "https://search.example.com/"
degoog_url = "http://127.0.0.1:4444/"
obscura_path = "/usr/local/bin/obscura"
```

| Field | Default | Meaning |
| --- | --- | --- |
| `backend` | Automatic | `searxng` and `degoog` use their configured URL and local Obscura for page fetching. `provider` uses `POST /v1/search` and `POST /v1/web/fetch` on the default chat model’s provider, using its `api_base` and bearer API key. |
| `searxng_url` | None | SearXNG HTTP(S) base URL; required when `backend = "searxng"` |
| `degoog_url` | None | DeGoog HTTP(S) base URL; required when `backend = "degoog"` |
| `obscura_path` | `"obscura"` | Local executable path or program name resolved from the service PATH |

When `backend` is omitted or set to `"auto"`, Kodrik uses the only configured search URL, or the
model provider if neither URL is set. When both URLs are set, select an explicit backend.

Base URLs may include a reverse-proxy path prefix or private-network address.
Kodrik appends `/search` for SearXNG or `/api/search` for DeGoog below that path.
Credentials, query strings and fragments are rejected in backend base URLs;
API requests do not follow redirects. SearXNG and DeGoog requests do not use
the chat provider’s API key. `obscura_path` must be nonempty and names one
executable, not a shell command with arguments. Unknown `[research]` fields are
rejected. Restart to apply configuration; see [Web research](web-research.md) for
SearXNG JSON setup, the Obscura requirement, limits and examples.

## Web pages

The server is disabled unless enabled explicitly:

```toml
[web]
enabled = true
listen = "0.0.0.0:8080"
base_url = "https://pages.example.com"
```

| Field | Default | Meaning |
| --- | --- | --- |
| `enabled` | `false` | Enable the page server in gateway mode and foreground publication tool |
| `listen` | `"0.0.0.0:8080"` | Internal HTTP socket address; numeric IP and port |
| `base_url` | None | Required when enabled; external HTTPS URL, optionally with a path prefix |
| `trusted_proxies` | `[]` | Exact proxy socket IPs permitted to supply a single client IP in `X-Forwarded-For`; never trust arbitrary clients |
| `max_event_streams_per_user` | `4` | Concurrent live chat connections per user, shared by web tabs and Chrome sidepanels; integer 1–64. The server-wide ceiling remains 64. Restart to apply. |

`base_url` cannot contain credentials, query or fragment. Percent-encoded path
prefixes and double-slash paths are unsupported. HTTP is permitted only for localhost or loopback
development URLs. Proxy requests must preserve any configured path prefix.
Unknown `[web]` settings are rejected. Set the password using
`kodrik web set-password`; it is not stored in configuration. See
[Web pages](web-pages.md) for publication, access modes and proxy setup.

## Project instructions, personality and system prompt

Kodrik reads an optional `AGENTS.md` from the directory it was launched from
and includes its contents in the main agent's system instructions. This applies
to CLI/TUI and the owner's private Telegram/web chats. Isolated users and groups
never receive the host's project instructions. Parent directories and nested
directories are not searched; tool calls with a different `workdir` do not change
the instruction source. Relative paths in the file refer to its directory.

The file must be UTF-8 and at most 32768 bytes. Missing or blank files add no
instructions and are not created automatically. Read errors, invalid UTF-8 and
oversized files fail session initialization rather than silently omitting rules.

Project instructions are saved with the session's system prompt and survive
compaction and restarts. Delegated agents do not inherit that prompt; pass
relevant project rules in the delegated task. Existing sessions
keep their saved instructions, including sessions created before `AGENTS.md`
support. Use `/new` after adding, editing or removing the file to load the current
version. Project instructions do not grant extra tool permissions.

For an attached [remote TUI](remote-tui.md#local-skills-mcp-and-data-disclosure),
the laptop project's `AGENTS.md` is a separate temporary layer (UTF-8, up to
64 KiB), not the server launch directory's saved instructions. Changes invalidate
that live catalog and require explicit detach/reattach; `/new` alone does not
transfer local access. Selected local skills behave the same way.

Edit `SOUL.md` in the current [space directory](storage.md#chat-spaces) to change personality, then start a fresh session.
The file is created once and preserved on later starts.

For an advanced base-prompt override, put `system_prompt` at the top level,
before any TOML table:

```toml
system_prompt = "Your custom base instructions."
```

This override applies only to CLI/TUI and the owner's private chat. Isolated chats use the default base prompt and their own personality and memory. The override still receives Kodrik's memory guidance and session context. Existing
sessions retain their saved snapshots. Restart and use `/new` to load changes.

## Editing the complete configuration through the web API

The web settings page uses a sectioned form for all supported configuration fields,
including defaults, optional values, named providers, Telegram gateways and MCP
servers/headers. Desktop navigation and a mobile section selector show one section
at a time without discarding edits in other sections. Less common fields are under
Advanced settings; named connections are expandable cards. Technical keys can be
shown with Show configuration keys. A sticky save bar saves the complete form.
Secrets use password inputs; the configuration is loaded only
after explicit owner disclosure and is never saved in browser storage.

The form uses owner-only `GET /api/config/form`, returning `{values, revision}`.
`values` is the structured configuration with effective defaults and original
unrecognized/legacy keys retained. `PUT /api/config/form` accepts the same shape;
JSON null means an absent optional value. The same origin, revision, validation,
body-size, symlink, backup and permissions rules described below apply. Invalid
saved configuration returns 422 on form reads. Saving the form reformats TOML and
removes comments; the previous original source is retained in `config.toml.bak`.
Unknown keys are retained by the form roundtrip, but are not presented as supported
settings. The raw-source API remains available for compatible clients.


The owner-only `GET /api/config` returns JSON with `config` (the complete literal
TOML source, including comments and **all secrets**) and `revision` (the SHA-256
hex digest of the file's actual UTF-8 bytes). Routes are relative to the configured
web URL prefix. Authentication uses the existing web-session cookie and the
current `AuthStore` owner profile; invited users cannot read or write this API.
Responses, including errors, have `Cache-Control: no-store`. Clients should keep
the entire editor masked until the owner explicitly reveals it; do not persist
its contents in browser storage, analytics or logs.

`PUT /api/config` accepts the same JSON shape, with the last read `revision` and
the new `config` string. It additionally requires exactly one matching `Origin`
header and limits the complete request body to 256 KiB. It returns the saved
source and its new revision. A stale revision returns HTTP 409: fetch again and
reconcile changes rather than overwriting another edit. Missing/expired sessions
return 401, nonowners or invalid origins return 403, invalid configuration or
request JSON returns 400, oversized bodies return 413, and file-access failures
return 500. Errors never include source excerpts or submitted secrets; parser
errors may include a line number.

Saving validates the typed configuration and existing sessions, owner, web,
research and companion rules, requires a resolvable `fast` role, valid model
references, and nonempty provider names, model IDs and API keys, and checks provider/MCP URL and MCP
header syntax locally.
It does not contact providers, Telegram, search services or MCP servers, and it
cannot verify credentials or reachability.

Writes are serialized within the running process and compare the revision with
the source read from disk immediately before saving. The previous complete source
is atomically replaced into `config.toml.bak`, then the new source is atomically
replaced into `config.toml`, using temporary files in the same directory. Both
files are mode 0600 on Unix and are synced to disk. Keep the backup private: it
contains the old secrets. Invalid requests and revision conflicts leave both
files unchanged. A filesystem failure between the two replacements can update
the backup without updating the main file; the main file is never truncated.
An external editor is not covered by the in-process lock: avoid writing the file
externally at the same instant as an API save.
Saving a symlinked `config.toml` is rejected rather than silently replacing the
link; edit its managed target on the host instead.

Saving does not apply settings to the running gateway. Restart it to load the
saved configuration; retain access to the host in case changed web, owner or
provider settings prevent reconnecting.
