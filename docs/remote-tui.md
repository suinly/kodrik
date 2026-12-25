# Remote TUI and temporary laptop access

Remote TUI connects to a running gateway. The agent, model credentials,
memory, conversations and background tasks stay on the server. The laptop runs
the terminal client and a temporary local executor, not a second agent. There is
no independent local conversation store or automatic project upload.

The TUI loads complete history once, then receives incremental SSE updates
(`events?incremental=true`). Existing messages remain locally in memory; new
messages and tool results update them without replacing a large response with a
truncated tail. UTF-8-safe chunks are assembled atomically and checked against
the previous history. Run status is sent separately and does not retransmit the
message history. After a connection loss, displayed history remains visible
while the new stream initializes a fresh complete history. Assembly is bounded
to 64 MiB. The legacy paginated snapshot API remains available to older clients.

This mode is currently Unix-only. The owner and invited accounts can each pair
their own devices and access only their own personal conversations. Guest spaces
and groups cannot attach devices. An attached personal conversation can also be
used from Web Chat or the account's private Telegram chat. Invited accounts keep
their existing server-side sandbox; device access adds only the tools approved
on that device. Selecting another conversation in one interface does not move
the environment to it.

The footer shows the context token count and the percentage of the selected
model's context window (e.g. `25K · 5%`) when the server reports both values.

When launched inside Herdr, remote TUI reports working, approval-blocked and idle
states and releases the pane on exit. Herdr's restart command preserves remote
mode, the selected server session and an explicit `--remote-config` path. The
same session can also be reopened manually:

```sh
kodrik --remote --remote-session SESSION_ID --remote-config /path/to/client-config.toml
```

Without `--remote-session`, startup opens a new draft as usual. Resuming a session
does not bypass the existing local-environment consent checks.

## Configure and pair

On the server, configure the model and enabled web server as usual and keep
`kodrik gateway` running. Pair using the account that will use the device; see
[Configuration](configuration.md) and [Web chat](web-chat.md).

On the laptop, run:

```sh
kodrik connect https://kodrik.example.com/
```

Kodrik prints the link and code first. In an interactive terminal on macOS or
Linux, copy the code, then press Enter to open the browser. You can also
follow the printed link manually. Sign in to the account you want to use,
enter the eight-character code shown in the terminal, and select **Approve
connection**. Approve only requests you started yourself. The link contains a
request ID, not the code or a credential. It expires after five minutes.

After approval, Kodrik saves remote settings in `~/.kodrik/config.toml` and a
private device credential. It never overwrites existing settings or credentials. You can omit
the URL if the server is already configured. Pairing authorizes the device to
use your server account, not the agent to access a laptop project; the TUI asks
for that separately.

### Manual configuration

Remote client settings live in `[remote]` in the default `~/.kodrik/config.toml`.
Alternatively, pass `--remote-config /path/to/client-config.toml` to use a TOML file
containing `[remote]`. For example:

```toml
[remote]
server = "https://kodrik.example.com/"
label = "My laptop"
credential_file = "remote/device.json"
allow_shell = true
skills = []
optional_mcp = []
```

In custom files, every remote setting remains nested under `[remote]`, including
`[remote.mcp.NAME]`. The credential remains separate. If the default config has
no `[remote]`, a legacy default `remote.toml` is migrated automatically and kept;
legacy `skill_roots` are discarded and no skills are selected automatically.
For a custom legacy file, manually move keys into `[remote]` and do not move
`skill_roots`. Pairing does not load local provider credentials or require a
local LLM key. Values are literal: neither `${VARIABLE}` nor `~` is expanded
inside paths. Relative credential paths resolve from the config file's directory.

| Setting | Default / meaning |
| --- | --- |
| `server` | Required HTTP(S) base URL, with a trailing `/` |
| `label` | System hostname (falls back to `"Device"`); display label, not an identity or permission |
| `credential_file` | `"remote/device.json"`, relative to the config file |
| `allow_shell` | `true`; include local shell in the access request. Set `false` to exclude it. |
| `skills` | Empty; skill names allowed for sharing. Empty/absent shares none. |
| `[remote.mcp.<name>]` | Selected laptop-side Streamable HTTP MCP servers |
| `optional_mcp` | `[]`; names from `mcp` whose connection failure may be omitted with a warning |

HTTPS is required except for loopback HTTP, such as `http://127.0.0.1:8080/`.
Do not put credentials, a query or fragment in `server`. A reverse-proxy prefix
is supported, for example `https://kodrik.example.com/kodrik/`; use the final
base URL and proxy its API, SSE and WebSocket routes without redirects.

Protect the configuration, especially if adding MCP headers:

```sh
install -d -m 700 ~/.kodrik
chmod 600 ~/.kodrik/config.toml
kodrik connect
# Or choose a different client configuration:
kodrik connect --remote-config /absolute/path/to/client-config.toml
```

Without a URL argument the terminal prints the server profile URL (`/app/profile`
beneath the base URL), a request UUID and an eight-character comparison code.
Sign in to the desired account, open **Device connections**, enter the UUID and code from this terminal,
compare them, check the comparison confirmation and approve. Approve only a
request you initiated. Pairing expires after five minutes; the one-use token is
saved to `credential_file` with mode `0600` in a private directory. Device
credentials expire after 30 days and are not owner passwords or model keys.

Use **Revoke access** for that device in the same profile to revoke its active
connections. Closing the profile page does not revoke anything. There is no
device-revoke CLI command. Pairing never overwrites an existing credential:
after revoking an old or expired device, explicitly remove its local credential
before pairing again. If token delivery was interrupted, inspect/revoke the
possibly registered device before starting a new request; an uncertain token
response is not automatically retried.

## Launch, select and attach

Start in the laptop project directory you intend to share:

```sh
cd /path/to/project
kodrik  # uses [remote] from config.toml
# Or:
kodrik --remote --remote-config /absolute/path/to/client-config.toml
```

An interactive terminal is required. The TUI shows the server and connection
status below the logo and opens a new draft unless resuming an explicitly selected
server conversation.
The launch project attaches automatically. For a new or changed environment
grant, the TUI first shows the server, project and capabilities with an
**Allow / Reject** keyboard picker, like a command approval. Use arrows and
Enter; Esc rejects. Rejection leaves history available, but sending from the
terminal requires a connected environment. Web Chat and Telegram are unaffected.
An unchanged saved grant needs no further confirmation.

The environment can connect to a new draft before its first message. A confirmed
attachment shows `connected`, while the empty draft stays out of saved history.
Its operation provenance is journaled before local tools and approvals are exposed, after
the first message saves the conversation; attaching alone does not save it.

| Remote TUI input | Action |
| --- | --- |
| `/sessions` | Search titles, IDs and messages in saved conversations previously attached to this project directory on this device; pages fit the terminal height |
| `/models` | Search the server provider's model catalogue; ↑/↓ and Enter select, Esc cancels; the default entry resets the override. Changes apply to the next model request, even within an active run |
| `/new` | Create and select a server conversation |
| `/attach` or F5 | Reconnect the current conversation's project; F5 leaves the composer draft untouched |
| `/worktree` | Show the current project directory and worktree commands |
| `/worktree use <path>` | Attach an existing registered worktree of the launch repository to this conversation |
| `/worktree reset` | Return this conversation to the launch directory without deleting the worktree |
| `/detach` | Revoke this environment binding and clean up local work; pause sending from the terminal |
| `/retry` | Check an unconfirmed message/edit using its original request ID; not a tool retry |
| `/older` | Load another server history page; PageUp also requests older history |
| `/audit`, `/audit allow-all`, `/audit review`, `/audit ask`, `/audit read-only`, `/audit status` | Inspect/change the current server session's command audit mode (`/audit trusted` still works) |
| `/approvals`, `/approve <id>`, `/deny <id>` | Refresh pending approvals or decide one for this session |
| Click a tool group, then a call | Show the group's calls, then open the selected call's arguments and result inline |
| Ctrl+T | Expand/collapse complete received tool arguments and results inline; keep the normal editor and scrolling |
| Esc while working, with no menu/editor open | Stop the current server request |

Only consecutive calls to the same tool share a group, so the transcript keeps the original call order.
When a run finishes, its **Finished** row shows the duration and local completion
date and time before the final answer. Click it to reveal or hide the indented
tool calls and reasoning markers, which are collapsed by default.
Newly completed runs keep their **Finished** rows when you reopen the conversation.

Worktree choices survive conversation switches and reconnects within the running
TUI, not a TUI restart. Paths may be absolute or relative to the launch directory.
Switch while idle; the new directory uses the regular project-specific access
confirmation. Relative reads, searches, patches and commands then default to that
directory. Worktrees separate checkouts, not OS permissions. Kodrik does not
create or remove worktrees through these commands.

The session picker opens immediately with a loading indicator. Near the end,
it loads the next page automatically. Esc closes it even during a request;
on a list error, existing rows remain available and `r` retries that page.
Use matching client and gateway versions: older gateways do not support this
paginated session-list API.

In slash-command suggestions, Enter runs the highlighted command directly;
Tab only completes its name. `/language`, `/audit` and `/models` open keyboard choices.

When Kodrik asks a question, use ↑/↓ or j/k and Enter, or click a choice. Select
**Your own answer** to type a reply in a separate field, then press Enter to
send it. Esc returns from the field to the choices; Esc on the choices stops
the waiting run. The accepted answer appears under a quote of the question in
the transcript. Your regular chat draft is not sent or changed.
Model selection is saved on the server for this conversation only, and requires
an idle conversation with no queued requests. It does not change the laptop's
provider configuration or grant additional local access.
This also works before the first message after startup or `/new`: choosing a
model keeps the conversation a draft, and the first request uses that choice.
Bare `/approve` and `/deny` open the full pending-call review, without deciding
anything until a separate explicit choice.

The terminal reviews one pending approval at a time and preserves its complete
arguments. `/approve` and the trust shortcut require that approval to be
displayed first. If an approval exceeds the 512 KiB terminal review envelope,
the TUI keeps the busy state and approval ID but disables Allow: review the full
call in Web Chat or reject it with `/deny <id>`. Live output and operation
evidence have separate projection limits and cannot remove Stop or approval
controls; full durable results remain in server history.

The project root is the canonical launch directory. File read, patch and image
tools are included. Use paths from the device's filesystem (for example,
`C:\Projects\example` for a Windows device connected to a Linux gateway).
Relative tool paths are resolved on the device, not on the gateway.
`view_image` can open PNG, JPEG and WebP files outside the project (for example,
screenshots in `/tmp`) with the device's OS permissions, even when shell access
is disabled. The remote image size limit is 10 MiB. `read_file` stays limited
to the project and selected skill folders. Upgrading from a grant that scoped
images to those folders requires fresh local confirmation.
`read_file` accepts optional `start_line` and `end_line` (inclusive, one-based).
`search_files` searches the selected project for a literal `query` in text by
default, or in file names with `mode: "name"`. Use `path` to restrict the search
to a project-relative directory and `limit` to cap the result count. Both tools
work with `allow_shell = false` and can be selected in a profile without shell.
Local shell is included by default unless `allow_shell = false`
is set explicitly. The confirmation screen explains what Kodrik can do, names
the available MCP tools and skills, and explains what data can leave the device.
Use PageUp/PageDown for long details. Reject is selected by default.
The saved `.grant-*` fingerprints beside the credential are separate for each
server, device registration and project root. An unchanged configuration/manifest
needs no further confirmation. A grant without shell does not authorize it: if
an existing configuration omitted `allow_shell`, the new default requires a
fresh grant before the device attaches with shell access. Re-pairing, or
upgrading from grants stored before device scoping was introduced, also
requires fresh local confirmation. A
running TUI keeps its original account; restart it after replacing credentials.
To use multiple accounts on one laptop, use separate remote config and
credential files. Pairing alone does not grant shell or project access.

Selecting a conversation, creating one, editing a message into a new branch or
switching message versions **detaches the old binding before switching**, then
automatically attaches the selected conversation without another approval for
an unchanged grant. The previous conversation loses local access. At most one
environment can be attached to a session, and one connection serves one session.

The remote TUI does not switch dialogues automatically. An agent-directed
handoff in Telegram does not move the remote TUI's device attachment.

The remote footer shows the audit mode, model, project basename and connection
state, without the session UUID, device label or full project path. `connected`
means both server chat and this TUI's local binding are connected; `detached`
means there is no local binding; `disconnected` means
server observation or a previously attached local binding has lost connection.
Use `/attach` to recover a failed local binding. On narrow terminals connection
state takes priority over model/project details. Standalone TUI has no remote
connection label.

While attached, new explicit account messages in that same server conversation
can use the environment from TUI, Web Chat or personal Telegram, subject to the
same permissions and command audit. Tool/approval details identify the device,
project and connection generation. An old approval does not authorize a new
generation. After detaching or closing TUI, the account holder can continue the
conversation in web/Telegram, **without access to the laptop**. Server tasks
remain on the server; local operations never silently fall back to server shell.

`kodrik --local`, `kodrik --tui-slot N`, `kodrik ask "…"` and
`kodrik gateway` use standalone mode. Without `[remote]`, bare `kodrik` also uses
standalone mode. `--remote` cannot be combined
with those subcommands or `--tui-slot`; there is no remote `ask` mode. Remote TUI
supports the commands above and local interface-language commands, not every
standalone slash command.

## Local skills, MCP and data disclosure

For example, extend the `[remote]` table with selected providers:

```toml
skills = ["release-helper"]
optional_mcp = ["local_docs"]

[remote.mcp.local_docs]
type = "http"
url = "http://127.0.0.1:9000/mcp"

[remote.mcp.local_docs.headers]
Authorization = "Bearer REPLACE_WITH_LOCAL_TOKEN"
```

For [OAuth](configuration.md#oauth-for-http-mcp), replace the Authorization
header with `[remote.mcp.local_docs.oauth]` and any required client settings.
`hosted_base_url = "web"` uses the enabled HTTPS `[web].base_url` in the same
local file, not `[remote].server`. If there is no local `[web]`, specify the
public OAuth base URL directly or omit it for loopback.
After pairing, run `kodrik mcp login local_docs --remote` on the laptop, adding
`--remote-config PATH` if using a custom file. Restart the remote TUI and
attach again. Tokens are separate for each paired device and server. Login
again requires fresh permission; token refresh does not. Use
`kodrik mcp logout local_docs --remote` to remove the local credentials.

In `/skills`, move with `j`/`k` or the arrows, press `/` to search, and use Space
to toggle one skill or `a` to toggle all currently available skills (up to 64).
From the list, Enter saves and Esc clears the filter or closes the picker.
Saving a changed selection detaches the local
environment; use `/attach` to review the updated access. `[remote].skills` is a
name allowlist; empty or absent shares no skills. Discovery precedence matches
ordinary skills: the local space's `skills/`,
`~/.agents/skills`, then built-ins. Scoped readers receive additional
directories only for selected skills; existing project and shell permissions
are unaffected.
Omit `optional_mcp` for a required provider: failure then prevents attachment
rather than silently dropping it. For other configuration changes, reopen the
remote TUI and explicitly attach again.

Selected local skills and the launch project's `AGENTS.md` form a temporary live context
layer, not a server installation or a permanent replacement of server skills.
Local skill names may overlap server names; select by origin and full path.
The catalog contains metadata and hashes; skill text/resources are read on
demand on the laptop. Changed skill/project instruction contents invalidate the
catalog and require explicit detach/reattach. Old text can remain in history or
compaction, but it does not restore active instructions or permissions.

MCP connections and their transport headers stay on the laptop. The server gets
selected schemas/results, not an imported secret-bearing MCP configuration.
Server and laptop MCP use the shared `mcp_search` with distinct tool origins.
Only Streamable HTTP MCP is supported: **no stdio MCP** or local MCP process
launcher is provided by remote mode.

**Attaching discloses local data.** Device/project paths, tool/skill metadata,
project instructions, tool arguments, requested file/image contents, skill text
and command/MCP outputs can reach the server and its configured LLM provider and
remain in conversation/checkpoint history. This is not bulk project mirroring,
but output containing secrets is not automatically redacted. Review what you
share before granting access.

File and image reads check the allowed project/skill roots. To use `apply_patch`
in another directory (for example, a sibling Git worktree), set `workdir` to
that directory. The local TUI shows its resolved path and asks to allow this
patch once, always allow that patch workdir, or deny it (the default). A denied,
cancelled or expired request returns a tool error without disconnecting the
device. Patch paths still have to stay within the approved workdir. This does
not grant additional read or image access.

Persistent directory grants are stored locally alongside the device credential
in `<credential filename>.directory-grants/`, scoped to the server, attached
project, and exact patch workdir. Remove that directory to revoke all its
persistent patch-workdir grants.

These checks do **not** sandbox shell or MCP: shell runs with the local
user's privileges and inherited environment; MCP acts with its service/token
permissions. Either can affect files, networks and services outside the selected
project. Choosing a working directory is not an OS security boundary.

## Disconnect, sleep and uncertain outcomes

Native `exec_command` on the device also supports `background: true`. Use
`exec_job` on the same device with the returned `job_id` and `action: status`,
`wait` or `stop`. Its result is a snapshot, not updated after the call returns. A job spans turns but belongs to the current conversation
and device lease; detach or lost lease stops it. A launch receipt confirms the
launch, not successful completion of the command. Do not retry an uncertain
launch without checking its receipt and effects.
The agent status line shows the current conversation's active jobs on the
server and attached device next to the elapsed time. The original command row
updates automatically. To stop a job directly from the TUI, enter
`/stop-job JOB_ID` using the ID on that row.

The environment uses heartbeats every **5 seconds** and a **15-second lease**.
Disconnect, lease expiry or detected suspend/resume stops admission and initiates
cleanup. Normal exit, SIGTERM and explicit detach do the same. A child supervisor
watches the TUI lifetime pipe, including EOF after SIGKILL; it is not a persistent
daemon and accepts no new work after the TUI disappears.

Cleanup is **best effort**: owned shell process groups receive SIGTERM, then
SIGKILL after a two-second grace period. This covers ordinary children, not
arbitrary descendants escaping with `setsid`/double-fork. Network partitions,
OS suspension and scheduling can delay detection; after wake, a shell may run
before cleanup gets CPU time. There is no freeze-before-resume guarantee.
Cancelling an HTTP MCP call cannot prove that its external service stopped.
Already-written files, commits, installations or external actions are **not
rolled back**. Killing a process is not proof that it caused no effects.

Chat observation reconnects and refreshes server history automatically. After
local transport loss, attachment is retried up to fifteen times, every two seconds,
for the same session and unchanged catalog under the original explicit grant.
Each attachment establishes a **fresh generation**. `/detach` and session changes
cancel pending retries; catalog or grant changes stop automatic reconnect and
require `/attach` review. Neither reconnect nor reattach automatically resumes paused local
work. A dependent run enters `EnvironmentPaused`. In the terminal, history and
unsent drafts stay available, but sending or continuing work requires a live
device connection. Once connected, send the draft explicitly; it is not replayed.
This terminal restriction does not change Web Chat or Telegram behavior.

Server intents and laptop receipts distinguish known results from `unknown`
outcomes. Old receipts may reconcile evidence after reattach; they do not renew
old access or replay commands. Remote tool effects are not automatically replayed
even if a result was lost. Check the external system before requesting a new
effect. Keep the laptop receipt journal if reconciling an incident.

While a reply is running, press **Tab** to queue the draft for the next turn
instead of steering the current run with **Enter**. In command and file suggestions,
Tab still completes the selected item. With an empty composer, press **Ctrl+U**
to bring the last message queued from this terminal back into the editor,
without stopping the current reply. Remote queuing requires an updated server.

If sending/editing a message failed ambiguously, do not paste it again as a new
request. `/retry` first asks about the original submission ID and submits that
same input only if the server has no record. This is message deduplication,
not permission to re-execute a tool or a claim of exactly-once external effects.

## Attachments, migration and backups

Remote TUI currently has **no attachment-upload UI**. It renders saved file
references as “available in server history” when no inline preview is available.
On Unix, terminals that answer the Kitty graphics probe (such as Ghostty and
Kitty) can display compact previews of photos and tool images in the transcript.
Remote previews prioritize the 12 most recent attachments (up to 8 MiB each,
subject to the cache budget). Other terminals and unavailable previews keep
the text labels. Open Web Chat to view/download the full
attachment. A laptop pathname is not a server URL and a disconnected file
cannot be reopened from that path.

A requested UTF-8 `read_file` result (up to 1 MiB) may be saved separately when
the tool is called with `save_attachment = true`. Only a completed result with
that explicit flag creates a server `FileAttachment` (empty text creates no
downloadable file); ordinary reads do not automatically create downloadable
files. Their text can still remain in tool
history and be sent to the model. Server bytes, size and hash back the saved
reference. Unsaved local-file rows identify that the file remains on the device
when disconnected. Existing images retain their `Image.data_url` in session
JSON (up to 10 MiB per image); this does not add a remote TUI uploader.

The current session SQLite schema is **v16**. Opening an older supported schema
upgrades transactionally: v12 adds remote bindings/operations; v13 adds saved
remote-tool attachment references; v14–v16 add chat read markers, draft selectors
and lightweight sidebar metadata. Existing legacy JSON import remains a
one-time transaction and preserves original JSON bytes; imported JSON is not
subsequently authoritative. Remote mode does not copy an existing laptop's
standalone history or memory to the server. Pair/select server history rather
than treating the laptop's state as a synchronization source.

The existing owner-space migration carries remote bindings/operations from v12
and attachment metadata from v13, preserving immutable references. Referenced
source attachment files are retained, as with earlier user files; this is not
an automatic file relocation or garbage-collection pass.

Back up before first opening stores with the new binary. Older binaries reject
newer schemas; downgrade by restoring a matching pre-upgrade backup and binary,
not by editing `user_version`. Historical v6 statements/measurements in
[Storage](storage.md) describe that earlier rollout, not the current schema
ceiling; see also [Durable recovery](durable-recovery.md).

For a coordinated backup, stop writers and preserve the server state root,
including each session directory's `state.sqlite3` and any SQLite sidecars,
the store's **`attachments/`** bytes referenced by `FileAttachment` (for example,
`owner-sessions/attachments/`, not a web remote directory), and the matching
web authentication journal (`web/auth.json`, which contains device registrations)
and other journals. References use the existing absolute-path convention. An
online SQLite backup captures committed database content,
not those separate attachment/auth files. Saved references are not a substitute
for attachment bytes; do not copy just the database or assume attachment paths
can be moved to a different root without validation.

On the laptop protect `config.toml` (or the chosen client config), its credential and `.grant-*` fingerprints
(and the legacy `.grant`, if present),
plus `~/.kodrik/remote/` receipt state (`receipts.sqlite3`, sidecars and identity
marker/lock). The receipt journal is not a second conversation store. Losing it
must not be “fixed” by silently clearing unknown operation evidence. Credential
backups are sensitive: revoke a lost device instead of sharing its token.
Verify a restore with a compatible binary and reconcile effects that happened
after the backup before authorizing new work.

## Deployment verification status

The behavior above describes the implementation, not a claim of production
validation. A real two-machine run with the owner's Telegram and Web Chat,
network loss, sleep/resume and SIGKILL has **not been manually verified** for
this documentation update. Loopback/fake-service fixtures cannot establish
platform containment, actual sleep scheduling or a real deployment's proxy and
Telegram behavior. Run that manual acceptance scenario with explicit permission
before relying on it for unattended or consequential work.
