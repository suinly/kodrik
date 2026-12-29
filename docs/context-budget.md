# Service context budget

## Current behavior

A new bundled session stores the short base instructions. During a run, the
host adds relevant guidance for the channel, wakeup mode and registered tools.
Private Telegram routing follows actual handoff eligibility, not just session
origin. The rendered instructions are reused across tool steps and discarded
on handoff. History, remote evidence, browser and audit state are request-local.
Discovery indexes appended messages within a run; it does not cache permissions
or availability. Recovery reconstructs the index from saved messages.

Named-reader catalogs list skill names and quoted descriptions. The session
keeps the path map for read_skill. Sandboxed and delegated shell readers still
need paths. Common description lead-ins are shortened without cutting late
triggers. Saved snapshots are not migrated; start a new session to pick up
new defaults. Companion lessons matching memory after conservative formatting
normalization are omitted from the prompt only. Distinct or conflicting values
are retained. Prefer explicit memory over inferred lessons.

Compared with `b5c8253`, the bundled base and progress instructions went from
11,570 to 2,738 UTF-8 bytes. Including clock and image guidance plus all
applicable capability blocks for an interactive TUI (datasets, show_ui,
publish_page, research, wakeups and delegation), the static text went from
12,612 to 4,588 bytes. This source-text comparison excludes personality,
project rules, user snapshots, skill catalogs, history, dynamic developer notes
and tool schemas. It does not measure provider tokens, cache hits or latency.

For an end-to-end comparison, use fresh sessions with identical model, tools,
permissions and fixtures. Replay a simple question, multi-step repository task,
private Telegram handoff, deferred tool lookup and a compacted follow-up. Score
correctness and tool choice separately from first-token and total latency,
model request count, cached and uncached input tokens. Compare cold and warm
runs separately. Do not replay real side effects.

## Historical measurements (before run-scoped instructions)

For an anonymized three-turn test session, replaying the snapshot rendering gives:

| Block | Before (characters) | After (characters) |
| --- | ---: | ---: |
| Skills catalog | 12,699 | 9,975 |
| Companion | 7,722 | 2,074 |
| All saved instruction blocks | 37,534 | 29,162 |

This is a 22.3% reduction in saved instruction characters, not a measured token
or cost reduction. Tool schemas and dynamic instructions are additional.

Enable `RUST_LOG=kodrik::agent::llm::openai=debug` to record instruction, tool-schema
and message byte counts and tool count for each request. Contents are never logged
by this diagnostic. Provider usage remains the source of actual token counts;
bytes cannot be converted reliably to tokens. Use fresh comparable sessions for
before/after provider measurements.

Further work should follow these measurements: deferred built-in tool schemas and
task-specific instruction modules need behavior checks for tool discovery, chat,
nutrition, coding, pages and GUI. They are not part of this first reduction.

## Deferred built-in schemas

Foreground agents now load heavy built-in schemas through the existing
`mcp_search` mechanism. Its description lists exact built-in names and purposes.
Record/page, companion, wakeup/webhook, messaging/media and encyclopedia schemas
are deferred. Shell, patch, image viewing, memory, session search, planning,
web research and child-agent controls remain directly advertised.

Deferral affects model advertisement only, not authorization, auditing or replay.
Removed tools are also removed from discovery; owner-only tools remain absent in
isolated/invited registries. Recent selections are reconstructed from paired
successful search calls/results in session history, bounded to 32 tools. A
compacted-away selection can be searched again. Remote scope discovery uses the
same catalog and still checks live lease availability.

With the same copied local profile and identical one-shot prompt, provider input
usage changed from 12,248 to 7,988 tokens (34.8% lower, neither request cached).
Tool schema bytes fell from 41,796 to 14,947 (64.2% lower); initial tool count fell
from 25 to 14. The small instruction change is included in this comparison.
A separate read-only live check successfully searched for `datasets`, loaded its
schema on the following request and listed an empty test store. Discovery adds
an extra model round trip when a deferred tool is first needed, so this does not
promise a 34.8% saving on tool-heavy turns.

## Compact default instructions

The default prompt was rewritten from 11,481 to 7,908 characters (31.1% smaller).
This pass consolidates repeated trust, permission, verification and recovery
rules; it does not add a task classifier or move safety rules into optional skills.
Group/guest attribution, managed-data/page boundaries, research privacy,
wakeup/subagent restrictions and planning/reporting requirements remain explicit.
Custom system prompts and frozen sessions are unchanged. This is a text-size
measurement, not a provider-token or model-behavior benchmark.
