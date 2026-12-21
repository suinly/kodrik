# Herdr App from chat

Use the built-in `herdr-app` skill to list panes and agent status in an open
Herdr desktop window. It can read a selected pane's current screen or send one
normal work prompt to an explicitly selected idle agent. It doesn't control the
window, start agents, automate approvals, or work with the legacy `herdr` CLI.

On the desktop where Herdr is open, make `herdr-app`, `hc` (Herdr Core) and
`python3` available on the Kodrik executor's `PATH`. The App and `hc` must refer
to the same local Core session. The integration uses that device's existing
shell and command audit settings, not a new permission or service. It doesn't
operate on Herdr spaces on other machines or on hidden Core terminals.

- **Local chat:** Start `/new` to refresh the skill catalog. If you use an
  explicit skill allowlist, include `herdr-app`.
- **Gateway chat:** On the desktop, include `herdr-app` in `[remote].skills`
  and allow shell access. Attach that desktop to the intended personal
  conversation using [Remote TUI](remote-tui.md). Use the same conversation in
  the TUI, Web Chat, or private Telegram. Without the active desktop lease and
  shell grant, the skill must not fall back to the gateway host.

For example:

> List my local Herdr App panes and agent status.

> Read the current screen in the Review pane, `p123` / `t7`, and summarize it.

> Send the agent in `p123` / `t7` this prompt: “Review the test changes and report findings without editing files.”

Use the IDs from your own listing, not the example IDs. Pane screen text and
prompt arguments can reach the configured model and be retained in chat history;
don't request reads from screens showing credentials or send secrets in prompts.
Output reads do not request scrollback. Normal prompts are limited to one line.

The App's displayed status is a snapshot. Sending also checks live Core state
and uses `hc send --if idle`; an App badge of `done` does not necessarily mean
Core `done`. If Core itself reports `done`, it cannot be targeted by this guarded
route: `hc 0.1.23` supports only `idle` and `working` for `--if`. Handle blocked,
busy, or uncertain panes directly in Herdr. Status reporting does not detect
every dialog; do not use the integration for responses to dialogs. If delivery
is uncertain, inspect the pane before authorizing a new prompt.

Command contracts were checked against `herdr-app 0.1.21` and `hc 0.1.23`;
see the official [App guide](https://github.com/herdrdev/herdr-app/blob/v0.1.21/defaults/AGENTS.md)
and [Core command reference](https://github.com/herdrdev/herdr-core/blob/v0.1.23/docs/commands.md).
