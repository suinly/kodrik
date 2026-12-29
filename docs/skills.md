# Skills

For rules that should apply throughout a session, put `AGENTS.md` in the directory
where you launch Kodrik. It is loaded into the main agent's system instructions;
start `/new` to pick up changes. See [Project instructions](configuration.md#project-instructions-personality-and-system-prompt)
for scope and limits. Skills below remain available on demand.

For standalone CLI/TUI and the owner's private Telegram/web chats, Kodrik combines
three skill sources at the first message of each new session. In order of
precedence (highest first):

1. `skills/*/SKILL.md` in the current [space directory](storage.md#chat-spaces)
2. `~/.agents/skills/*/SKILL.md` in the home directory of the Kodrik process
3. Built-in skills

The home catalog is read in place; Kodrik does not create it or copy skills into
it. On a server, `~` refers to the server account, not to the connecting device.

Use `/skills` in the ordinary TUI or **Settings → Skills** in the owner's Web
Chat to choose which skills are offered to the agent in new sessions. Both edit
the top-level `skills` in `config.toml` on the host where they run. Omit the
setting to enable all discovered skills (including new ones), use `skills = []`
for none, or list the skill names to enable. In the TUI, move with `j`/`k` or
the arrows. Press `/` to filter by name or description, then Enter to move to
the results. Use Space to toggle one skill and `a` to switch between all and none. In the list, Enter saves
and Esc clears an active filter or closes the picker. No restart is required.
This changes the catalog, not tool permissions. It does not change the separate
`[remote].skills` setting for sharing skills with a server.

Shared skills are not imported into isolated chats. Use `/new`
after adding, removing or changing skill metadata. Existing sessions keep
their saved catalog; older sessions without one load it on their next request.

Ordinary chats list `name: quoted description`; isolated chats keep the path
beside the name for shell reads. Common lead-ins are shortened without cutting
off examples or exclusions. Descriptions retain escaped quotes and newlines;
the catalog is reference data, not instructions. For simple tasks, skip general
process skills unless explicitly requested or required.

In ordinary chats, agents read a skill with `read_skill({"name":"code-review"})`.
To read a supporting text file on demand, use the same tool with a path relative
to the skill directory, for example
`read_skill({"name":"code-review","path":"references/checklist.md"})`.
Use `/` as the separator. Absolute paths, parent traversal and symlinks are not
allowed. This reads text; it does not execute scripts.

In remote mode, a shared device skill wins over a same-named server skill.
Use `server:code-review` to select the server copy or `device:code-review` to
require the device copy. For supporting files, keep the same explicit prefix
so that a disconnected device does not cause a switch to the server copy.
Existing sessions with a pre-upgrade server catalog need `/new` to enable
named reads of server skills. Isolated chats and delegated agents keep their
existing skill access.

In isolated chats, skills are available at `/skills` inside Bashkit. Only that
chat's on-disk skills are imported; skills created through the virtual shell stay
in its persistent snapshot. Host skill files act as seeds and overwrite matching
virtual files when importing. Imported files deleted on the host (including
forgotten learned skills) are removed from the virtual disk on the next input;
use `/new` to refresh the saved catalog. Independently created virtual files are
preserved, even inside an imported skill directory. Snapshots made before import
tracking keep untracked files because their origin cannot be inferred safely.
Skill scripts are limited to Bashkit's supported
commands: native programs such as Python, Git and the `self-update` workflow are
unavailable. The catalog states the effective skill root, overriding legacy
`~/.kodrik/skills` paths in bundled instructions.

The `~/.kodrik/skills` examples below describe the legacy local layout; with an
owner configured, use that owner's space directory instead.

## Built-in skills

The `skills/` directory in the source repository is embedded in the binary at
build time, including nested scripts and resources. Cargo watches this directory
for changes. The binary does not need the source directory at runtime.

When loading a session's catalog, Kodrik extracts the bundle into
`skills/.system/` within the current space directory (`~/.kodrik/skills/.system/`
in the legacy local layout). Isolated Bashkit spaces import the same built-in files.
Kodrik records a
fingerprint of the embedded paths and contents in
`.system/.kodrik-builtin-skills.marker`. A matching marker skips extraction.
A missing or different marker causes replacement of the entire `.system`
directory, removing outdated files. A file lock serializes installations, and
the new bundle is extracted into a temporary directory before replacing the old
one. The skills directory must be writable; installation errors fail session initialization.

Treat `.system` as a generated cache. Do not put user files there. The marker
tracks the bundled version, not edits or deletions in the extracted files. To
repair the cache, stop Kodrik processes, remove its marker and start a new session.
A symlink or regular file at `.system` is rejected rather than replaced.

A valid user skill with the same name overrides the built-in skill in the
catalog. An invalid user override is warned about and skipped, leaving the
built-in available. Updating built-ins does not overwrite user skills.

The bundle contains these core skills:

| Skill | Purpose |
| --- | --- |
| `skill-creator` | Create and validate user skills and their supporting files. |
| `self-update` | Fetch upstream changes, build Kodrik and handle a verified service restart. See [Updating and running Kodrik](operations.md). |
| `web-pages` | Create and update native pages and dashboards. |
| `herdr-app` | List local Herdr App panes and agent status, read a selected screen, or send an explicitly authorized task to an idle agent. See [Herdr App from chat](herdr-app.md). |
Ponytail, Superpowers, and Taste Skill are not bundled. You can install them
separately in `~/.agents/skills` or the current space's skills directory.
When Kodrik refreshes the built-in bundle, it removes old copies from `.system`
without touching user-installed copies. Start `/new` to refresh a saved catalog.

For example, ask:

> Use skill-creator to create a skill that writes release notes from a Git diff.

It explains Kodrik's SKILL.md format, user skill location, supporting files,
validation and session refresh requirements. It creates skills through the agent's
existing tools; no separate installation command is needed.

## User skills

The companion can also derive reusable procedures from verified conversations
and save them under descriptive names such as `deploy-docker-compose/SKILL.md`,
with evidence and an undo operation. The reviewer compares the existing catalog
by meaning and reads relevant skills before explicitly choosing to create,
update by lesson ID, or skip saving. Updates preserve the skill's name, path, ID
and source history; name collisions do not implicitly update an existing skill.
Owner edits and untracked skills are protected from automatic replacement.
See [Companion](companion.md) for learning limits and controls.

For example, create `~/.kodrik/skills/code-review/SKILL.md`:

```markdown
---
name: code-review
description: Review code changes for bugs, regressions and missing tests.
---
Read the diff and the affected callers. Report actionable bugs first, with file
paths and line numbers. Explain any gaps in verification. If no bugs are found,
say so explicitly.
```

Ask Kodrik to “use code-review to review these changes”, or let it select a skill
from its description. Skill bodies stay out of the initial context.
Kodrik loads instructions with `read_skill` in ordinary
chats or `exec_command` in isolated mode. Applying a skill again does not require
another read. For each file, Kodrik is instructed to reuse the full, unchanged
text in the current context and reread it only if the text is missing or incomplete
(including after compaction), the file changed, or the user requests a fresh read.
Supporting files and scripts are resolved relative to the skill's folder.
Scripts run through the existing tool with the same permissions as Kodrik;
skill metadata does not grant extra permissions.

The YAML header requires a string `name` matching the folder name (1–64 lowercase
ASCII letters, digits or hyphens; no leading, trailing or consecutive hyphens)
and a nonblank string `description` of at most 1024 characters. Quoted and
multiline YAML values are supported. Other metadata fields are ignored, including
`allowed-tools`. The header must be enclosed by lines containing `---`.

A missing `~/.kodrik/skills` directory is created automatically. With no user skills,
the built-in catalog is still available. Invalid skills are skipped with a log
warning; directory I/O errors fail session initialization. To see warnings in CLI/gateway, run
with `RUST_LOG=warn`. The TUI currently has no log display.

Installed user skills stay outside the repository in `~/.kodrik/skills/`. There is
no download installer or catalog reload within an existing session. This implements the basic directory format from the
[Agent Skills specification](https://agentskills.io/specification).

## Temporary laptop skills

[Remote TUI](remote-tui.md) can expose selected skill names from `[remote].skills` and the laptop
project's `AGENTS.md` to one explicitly attached server conversation. This is a
temporary live catalog, not installation into the server's skills directory or
replacement of its saved catalog. Same-name skills remain distinct by origin
and full path. Resource reads and scripts use laptop tools, not matching server
paths. Full skill text is read on demand; it can reach the server/model and
remain in history after detachment without retaining authority.

Changed skill or project-instruction contents invalidate the live catalog;
detach and explicitly attach again to refresh it. Selecting or creating another
conversation does not transfer access. Disconnect removes the active layer and
local tools. Local HTTP MCP is selected separately under `[remote.mcp]`; there is
no remote stdio MCP support. Shell/MCP privileges are not a folder sandbox.

## Vision

Local image inspection and Telegram photos are documented in [Images and vision](vision.md).

See also: [Companion learning](companion.md), [Storage and backups](storage.md).
