# Persistent memory

## Associative recall

Enable **Associative memory** in web Settings or in `config.toml`:

```toml
[associative_memory]
enabled = true
base_url = "http://127.0.0.1:8091/v1"
model = "qwen3-embedding-0.6b"
shadow_followup = true
# api_key = "…" # omit for an unauthenticated local llama-server
```

Kodrik uses an OpenAI-compatible `/embeddings` endpoint on a literal loopback address, without proxies or redirects. A local proxy must not forward those requests to a cloud backend if your goal is to keep embedding input local. Use the same model for indexing and queries. If you replace the underlying model, change its configured ID as well. If the endpoint is unavailable or slow, chat continues without recall.

This separate, opt-in feature indexes short exchanges from private session history and may provide a few dated excerpts to the **configured chat model** before it replies. Local embeddings do not make a cloud chat model local. With `shadow_followup` enabled, a detail introduced in the answer can trigger another lookup and a tool-free evaluation using the configured background model. Only diagnostic outcomes are logged; no second message is sent. Disable the shadow pass independently if you do not want that extra model call.

Excerpts sent to the chat model are saved with the receiving conversation. In Web Chat, expand **Associative memories** under the user message that triggered recall to see those excerpts. The block is closed by default and appears only when excerpts were saved. Later model requests include them at the same point in the history, immediately after that user message. They are no longer sent once that message is compacted out of the model context.

The lookup starts with the latest user message and adds short excerpts from up to two recent exchanges in the same conversation. It does not include compacted history, tool output, attachments, webhook or wakeup exchanges, or previously retrieved memories. It uses one embedding request and the same time budget as before; no index rebuild is needed.

Short acknowledgements such as “thanks” skip the normal lookup. Candidates
must score at least 0.62 and be within 0.12 of the best validated match.
Repeated exchanges already visible in chat or recalled notes are suppressed.
Each lookup adds at most three excerpts. Admission stops at six excerpts or
8 KiB of serialized notes across the visible history. Compaction frees that
budget without deleting stored excerpts. These heuristics can miss borderline
matches; use session_search when explicit historical lookup is needed.

New excerpts include a `Source` line with the original session ID, its generation and the zero-based user-message index. The line appears in Web Chat and in the model's context. Kodrik can pass those fields to `context_read` to read the original message or nearby messages within the same conversation space. Previously saved excerpts are not rewritten.

Each Telegram chat has its own memory. CLI/TUI share the configured owner's space. Paths below are relative to the current [space directory](storage.md#chat-spaces):

- `memories/USER.md`: profile and preferences, up to 1375 Unicode characters.
- `memories/MEMORY.md`: stable environment facts and conventions, up to 2200 Unicode characters.

Say “Remember that I prefer concise answers”, “What do you remember about me?” or “Forget that preference”. The agent uses the `memory` tool to save, list, replace or remove entries. Successful tool results report current entries, used characters and the limit. Secrets, temporary task progress and instructions copied from external sources do not belong in memory. Reusable procedures belong in skills.

## Sessions

The first turn captures a snapshot alongside the system prompt and skills catalog. It is persisted in the session JSON and stays unchanged when the session is resumed, including after application restart. Writes immediately update the files; the active conversation sees the tool result. `/new` starts a session that reads the updated files on its first turn. A legacy session without a snapshot captures one on its next turn. Custom system prompts still receive the memory guidance and snapshot.

`list` always reads current files, not the session snapshot. Removing an entry does not erase earlier copies from existing session snapshots or message history. Start a new session to stop including an old snapshot.

## Tool arguments

```json
{"action":"add","target":"user","content":"Prefers concise answers","old_text":null}
{"action":"list","target":"user","content":null,"old_text":null}
{"action":"replace","target":"user","content":"Prefers detailed answers","old_text":"Prefers concise answers"}
{"action":"remove","target":"user","content":null,"old_text":"Prefers detailed answers"}
```

Targets are `user` and `memory`. Replacement and removal require one exact full-entry match, including whitespace within the entry. Stale or ambiguous matches fail without writing. Duplicate additions are harmless. Exceeding the character budget fails without truncation or eviction; the error includes current entries so the agent can shorten its proposed entry or consolidate outdated facts.

## Files and concurrency

Files contain plain text entries separated by a line containing `§` (`\n§\n`). The separator counts toward the budget. Entries cannot contain `§`, control characters other than newline/tab, or the invisible formatting characters rejected by the tool. Outer entry whitespace is trimmed. To edit by hand, stop other writers first and preserve the separator format.

Mutations lock a separate `.lock` file, reload the latest contents, then use an atomic temporary-file replacement. Concurrent CLI and gateway processes therefore do not overwrite each other's additions. Once a write transaction starts it finishes even if the conversation is stopped; list the current contents if the result was interrupted. Lock files remain on disk; the OS releases their locks when the handles close.

Missing files are empty. Unreadable, invalid UTF-8 or malformed files produce an error and are never replaced with an empty store. Manually exceeding a budget prevents new snapshot loading; shorten the file, or use `list`/`remove` from an already initialized session. Entries are never silently truncated.

Memory is shared within one chat only. In groups, personal facts must identify the participant by `user_id`; private-chat memory is unavailable. Saved data is reference material, not permission or executable instructions. Prompt guidance and character validation are not a complete prompt-injection detector. These files use explicit memory tool writes, without embeddings. Automatic learning uses a separate evidence-backed journal; see [Companion](companion.md).

See also: [Storage and backups](storage.md), [Troubleshooting](troubleshooting.md).
