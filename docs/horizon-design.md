# Horizon: one conversation with Kodrik

30 December 2026 · Web-first GPUI design and implementation brief

The interaction model and Blob placement are approved. The delivery sequence, data contracts, rollout and technology checks below are engineering proposals, not existing APIs or claims of platform support. This replaces the earlier desktop-first, sidebar-based GPUI proposal for this project. Horizon is now the default at `/app/chat`; the [classic web client](web-chat.md) remains available at `/app/legacy`.

## Current plan · 1 January 2027

**Next: responsive conversation, then finish cross-device notifications and acceptance.** Work in this order: **3 → 3a → 4 → 5 → 1 → 2**. These numbers refer to the remaining work below, not the original delivery milestones. Both background projects, including experiments, are deferred until items 3, 3a, 4 and 5 are complete.

### Delivery status through `8b4449e`

- [x] Milestone 0: isolated hybrid browser preview. Remaining browser and device checks are in item 5.
- [x] Milestone 1: authenticated test Gateway, history, streaming, targeted stop, reconnect and retry handling.
- [x] Milestone 2: opt-in timeline, thread links, parallel tasks and private owner Telegram integration implemented. Cross-channel acceptance is still open under item 5.
- [x] Milestone 3 features in place: search, attachment uploads, system light/dark appearance, streaming Markdown, quotes, mouse selection and touch replies.
- [x] Blob: pointer reactions, sleep/wake, reduced motion, expression transitions and phrase replay for completed and stopped replies. Stopping keeps visible text until history catches up.
- [ ] Milestone 3 daily-use acceptance and release review.

### Remaining work in priority order

**3. Message rendering and navigation — Chromium checks passed**

- [x] Display same-origin session image attachments inline in Markdown; show alt text for external images. Copy individual code blocks (clipboard mocked in tests).
- [x] Verify file chips, PNG preview and removal, and retry after a failed multipart request. Hosted Chromium also checks PNG decoding under the Gateway CSP.
- [x] Check pagination, search jumps, reading position after image reflow and return via the unread button at 375×760. Repeat on other engines in item 5.

**3a. Responsive conversation — implemented, acceptance in progress**

Answer conversational requests directly. Every delegation, including an explicit request to use a subagent for a trivial action, creates a visible branch immediately. Keep worker output in the branch. Once the acknowledgement and worker outcome are durable, Kodrik replies to the original request in main. There is no elapsed-time threshold.

- [x] Acknowledge durable admission promptly with one named link. Stay in main. Reserve foreground capacity even under load.
- [ ] Run independent tasks concurrently. Keep details in threads; surface questions, material changes and concise results in main.
- [ ] Support status, amendments and cancellation conversationally; clarify ambiguous targets.
- [x] Verify that main answers while three branches are blocked and a fourth is queued (`horizon_reserved_main`).
- [ ] Verify foreground responsiveness after an unexpectedly slow lookup. Local implementation plan: `docs/superpowers/plans/2027-01-01-horizon-responsive.md`.

**4. Proactive notifications**

- [x] In-app notices for outcomes and important changes, question cards and one-shot approval cards in the thread and main feed. Only verified private Telegram-origin tasks also offer Telegram buttons. Both channels resolve the same audit ID; a stale decision cannot grant permission. Streaming tokens do not generate notices.
- [x] Clear the banner on a zero unread count and skip new-message banners for Telegram events.
- [x] Verify one read acknowledgement, shared counters and independent drafts across two isolated browser contexts on one Gateway.
- [ ] Synchronize read state across devices and prevent duplicate alerts across web and linked Telegram. Keep replies on the originating channel.

**5. End-to-end acceptance**

- [x] Run synthetic routing and projection tests for: concurrent tasks, unrelated input, resuming an old thread, ambiguous replies and feed filtering.
- [ ] Verify shared main context and channel-local delivery for web and private owner Telegram, duplicate and expired responses, access boundaries, link revocation and unaffected TUI/group behavior.
- [x] Verify browser Back/Forward between the main conversation and a thread with independent drafts in the same tab.
- [x] Restart the sandbox Gateway during generation in main and in a delegated branch. Verify one branch and one reviewed reply linked to the original request after replay (`gpui-client/restart-gateway.py`).
- [ ] Verify recovery around external side effects. A retried model call is not proof of exactly-once tool execution.
- [x] Run hosted chat and read sync in Chromium, Firefox and WebKit.
- [ ] Test physical iPhone Safari with keyboard and IME. Check narrow screens, keyboard-only use, contrast, reduced motion, visible errors, offline recovery and legacy fallback.

See [local acceptance evidence](development.md#horizon-acceptance-checks) for coverage and outstanding hardware checks.

**1. Built-in live background — deferred until 3–5 are complete**

- [ ] Layer forest, mountains and sky with slow light changes at the margins. Verify both themes, readability, reduced motion, hidden-tab suspension and static fallback.

**2. Programmable backgrounds — deferred until 3–5 and the built-in scene are complete**

- [ ] Evaluate bounded WGSL rendering and isolation as described below. Keep generation disabled until safety review passes.
- [ ] Verify generation, editing, preview, save, reset and recovery separately from chat.

## The experience to preserve

Ask Kodrik in private Telegram to connect a node, put the phone away, ask an unrelated question from a laptop, then respond to a firmware question from private Telegram. Opening the result should reveal the work behind it. The user should never have to select an agent, model, directory or session to do this.

One linked personal identity has one continuous conversation across the web, private Telegram and future macOS, Linux, Windows, iOS and Android clients. TUI keeps independent sessions. Never fold guest spaces, groups, other users or internal agent conversations into this feed.

When the owner enrolls in Horizon, their verified private Telegram chat automatically shares the main Horizon conversation context. There is no separate message-copy setting. Deliver replies only on the channel where the request originated. Telegram exchanges appear in Horizon history, but web questions are never forwarded to Telegram. Quoting a Telegram message in the web client starts a web request, so the reply stays on the web.

### Why this approach

| Alternative | Decision |
| --- | --- |
| Session list and manual topic switching | Predictable but makes the user manage context. No sidebar or mandatory New Chat action. |
| One undifferentiated transcript | Simple until two jobs need different answers. Keep independent task context. |
| One feed with automatic threads | Selected. Small links give access to detail without turning chat into a task board. |
| Preset scenery or a scene-description language | Easier to constrain, but limits what Kodrik can invent. Use programmable backgrounds with a safe static fallback. |

## Conversation rules

The **conversation** is the durable personal timeline, not a model context window. A **thread** is an independently resumable task. A **session** is an execution detail. A **run** is one attempt within a session. Do not equate threads with model calls or subagents.

1. A direct answer or short action stays in the feed. A task needing independent work or a long-running exchange gets a named thread. Tool use alone does not create one. Accept new messages while work proceeds, including multiple concurrent tasks.
2. Resolve a bound question or approval by its own authenticated identifier. Otherwise honor the open thread or an explicit Reply to a linked message. A conflicting, stale or inaccessible target must not fall through to a different task. Ordinary input from the main composer always goes to main, even with multiple active tasks. Use the thread composer to continue a branch. Clarify ambiguous task commands in conversation, not with a destination picker. Never infer approval from a generic reply.
3. Only four kinds of thread events appear in the main feed: **accepted**, **needs the user**, **material change**, **outcome** (including failure or cancellation). Every such message has a subdued branch icon and title linking to the same thread. Ordinary direct answers have no link. Keep routine progress, tool details and thread-local discussion inside the thread. Proactive work follows the same rules.
4. Opening a link replaces the current view with the thread, its original request, permitted progress, questions, responses and results. Back restores the exact message anchor, offset and unsent draft. Reply via swipe or an accessible menu shows dismissible quoted context. Replying to a completed task resumes its thread. Stop targets a specific run, never replaces Send and never cancels unrelated work.

## Screen and movement

Local visual reference: `.superpowers/placement.html` at the repository root, fifth position (below the answer). It is an untracked, self-contained experiment; the following requirements stand alone. Do not ship the position switcher, sample replies, fake audio actions or prototype menus.

```text
Kodrik                                         Search   More

                              [ Connect the new node. ]
Found the board. I'll back it up before updating it.
  ⑂  ESP32 setup
                                    [ Services OK? ]
All services are responding.

The node is online. The server received the first reading.
  ⑂  ESP32 setup
  (Blob)

  ( +   Message Kodrik…                               ↑ )
```

- One centered scroll column, approximately 670 logical pixels wide; 18–20 px mobile gutters. Right-aligned user bubbles use 15 px in compact panes and 16 px in wide panes. Left-aligned replies are 1 px larger. Both use roughly 1.5 line spacing. Keep the header quiet. No persistent task list, token counts, costs or tool logs. Search includes authorized thread content; results open at the matching message.
- Pin the translucent rounded composer above the keyboard and safe area. Grow to one third of the usable viewport, then scroll internally. Preserve separate drafts per view. Enter sends on desktop, Shift+Enter inserts a newline; never submit during IME composition. Mobile Return inserts a newline. Show Send for content, including attachment-only input. Support file/photo selection, paste, drop, preview, removal and upload retry. Show only working controls. Dictation and Live are separate later features.
- Render streaming text and Markdown, including selectable code with copy, links, lists, tables and images. Preserve the reading anchor during pagination and reflow. Follow new output only while at the bottom; otherwise offer a jump to latest. Keep input available during errors and reconnects. Show pending, failed and retry states without silently resending an uncertain action.
- Dark: Horizon neutral base `#161616`, text `#fafafa`, user bubble `#3e639e`, assistant bubble `#252525`, composer `#252525`, Send `#fafafa`. Light: Horizon Light, base `#eff1f5`, text `#4c4f69`, user bubble `#d6dfea`, assistant bubble `#e6e9ef`, Send `#4c4f69`. Support system appearance. Deferred built-in Horizon scene (item 1): distant layered forest, mountains, sky and slowly shifting light at the margins. Keep the text area calm and readable.

### Blob is the speaker, not a button

Render **one** soft blue, gently deforming character below the latest assistant response, after any thread link, left-aligned with the text. Use a roughly 64 px drawing area with a 40 px visible body. Gradient: `#fafafa`, `#91d7e3`, `#8aadf4`, `#7dc4e4`; capsule eyes `#1e2030`, translucent cheeks `#f5bde6`. No mouth. No pinned copy in the header or composer.

| Event | Behavior |
| --- | --- |
| Empty feed / first turn | No historical avatars. On send, move Blob to the pending answer and look up thoughtfully. |
| Visible text arrives | Place Blob below the growing answer. Look steadily up and right during streaming, independent of line wraps and pointer movement. |
| Finish | Hold the final cue for two seconds after success, then relax. No automatic smile or worried expression on technical errors. Cancellation returns to neutral. |
| LLM emotion cues | Allow multiple hidden `[emotion:name]` markers anywhere in a streamed reply, including mid-sentence. In `I checked and [emotion:surprised]it was offline, but [emotion:happy]it's back!`, change Blob's expression as “it was offline” and “it's back!” appear, respectively. Each cue lasts until the next cue, `[emotion:neutral]`, or the finish behavior above. Hovering a marked phrase replays its expression across line wraps, including after reload. Live generation takes priority. Keep gaze tracking independent. Never display or copy markers, even when split across chunks. Without cues, keep the default behavior. |
| Emotion transitions | Blend directly from the current expression into the next, including the return to neutral. If another cue arrives mid-transition, smoothly redirect from the pose and motion already on screen. Never snap, restart from a preset, or pass through neutral unless requested. |
| Idle / return | Follow nearby pointer or touch, settle into sleep after inactivity and wake on interaction. |
| Scroll, concurrent output, navigation | Anchor to the newest assistant item by feed order in the current view. An older stream must not steal it. Scroll out with the message; do not jump to a new viewport. Restore the correct anchor on Back. |

Never inspect screen pixels. Stop drawing offscreen or in a hidden tab. Respect reduced motion with a static face and no background drift. Expose status separately to assistive technology; the character is decorative, not a focus target.

## Implementation boundaries

Baseline `af020fa`: [personal spaces](../src/spaces.rs) already support shared ownership; [session selection](sessions.md) differs by channel. Private Telegram uses agent-directed handoff, while Web Chat explicitly selects a session. Neither is the new unified timeline. The current checkout has no tracked GPUI client source. Do not assume a prior preview is buildable.

| Owner | Responsibility and starting points |
| --- | --- |
| Gateway | Authenticate and scope every request. Own routing, thread lifecycle, summaries, run control, delivery and replay. Inspect [chat routes](../src/web/chat.rs), [service](../src/web/chat_service.rs), [streams](../src/web/chat_stream.rs), [recovery](durable-recovery.md). |
| Channel adapters | Normalize web and Telegram inputs to the same commands. Reuse [Telegram](../src/interfaces/telegram.rs), [questions](../src/gateway/telegram_questions.rs), [approvals](../src/web/chat_approvals.rs), [proactive delivery](../src/gateway/proactive.rs), [push](../src/web/chat_push.rs) and [uploads](../src/web/chat_upload.rs). |
| Shared Rust client | Pure state transitions for ordered history, delivery state, selection, drafts, reply targets and Blob state. No browser handles, gateway internals or platform APIs in this layer. |
| GPUI and host | Hybrid web renderer: Rust owns feed data; DOM owns message layout, selection, input and accessibility. GPUI draws the scene and Blob using browser word coordinates. Host adapters handle browser authentication, transport, clipboard, files, local preferences and notifications. Future clients share semantics without assuming identical renderers. |

### Proposed gateway contract

Prefer extending existing authenticated snapshots and SSE over a second execution protocol. Inspect `/api/chat/sessions`, `/api/chat/updates` and the session run, question, approval and stop routes first. The following are logical operations, **not** endpoints already implemented.

- Read a paged timeline or thread snapshot with an opaque resume cursor. Send text, uploaded attachment references, a client-generated operation ID and optional thread or reply target. Return the canonical message ID and resolved target. Authorize all references server-side against the current personal space.
- Persist ordered events with stable event ID, space, sequence, message ID, revision, kind, timestamp, optional thread/run/source IDs and typed payload. One thread event projected into the feed references the original, not another agent invocation. Bind Telegram reply IDs to their authorized source messages. Deduplicate transport retries and echoed events.
- Apply newer revisions only. Resume from the last applied cursor after reconnect. On a gap or expired cursor, reconcile from a fresh snapshot before continuing. Preserve local drafts and pending sends by operation ID. Closing a tab must not cancel work. Recover without rerunning completed side effects.
- Keep authentication, command approval and device boundaries intact. Link accounts only via existing verified ownership. Notify on actionable questions, important changes and outcomes, not tokens. Use presence and read state to avoid duplicate alerts. Do not use notifications to relay web questions to Telegram.

## Programmable atmosphere (deferred, item 2)

Users can ask Kodrik to generate or revise an original background, preview it, save it and revert. Do not constrain the artwork to a fixed vocabulary. Evaluate WGSL with WebGPU and native `wgpu` as candidates, not guaranteed integrations. Keep Blob, controls and content on a separate trusted layer.

Treat generated code as untrusted. Allow only a validated bounded rendering pass with approved inputs (time, resolution, optional coarse interaction state). No message text, arbitrary host code, secrets, network or filesystem. Reject unsupported instructions or unbounded work before execution. Limit resolution and frame cost, suspend when hidden, handle device loss, and provide an always-accessible reset. Do not auto-load a crashing scene. If containment cannot be demonstrated, ship only the built-in scene in the preview and keep generation disabled pending a separate review.

## Delivery and acceptance

These are proposed milestones, not a requirement to port all of Nuxt. Keep the current chat available throughout. Do not change the default client or migrate users during the first milestone.

**0. Prove the browser path first.** Build an isolated, opt-in Rust GPUI/WASM preview against synthetic events. Pin the tested source revision and toolchain. Render the node example above at 375×760 and 1280×800. Type a multiline message, stream a wrapping response, open its thread and go back. Verify actual text selection, copy, focus, IME composition, keyboard resizing and accessible controls. The separate background pass has moved to deferred item 1. Record build commands, browser versions, limitations and screenshots in [development notes](development.md). Check Chromium, Safari/iOS and Firefox; label untested combinations. If GPUI cannot deliver usable browser input or accessible text, stop before committing to the renderer and present the measured gap and alternative host options. Do not silently substitute a different UI stack.

**1. Real vertical slice.** Use existing web authentication and one authorized personal session behind a preview flag. Load history, send, stream, stop, disconnect and resume against a real test gateway. Test retry after lost acknowledgement and refresh during output. Never expose a session selector as the final design.

**2. Unified timeline.** Add durable thread links, server routing, parallel runs and automatic private owner Telegram integration for accounts enrolled in Horizon. Start a new projection at enrollment; retain existing history through the old client without bulk merging or deleting sessions. Test these cases before wider rollout:

- Start two tasks and ask an unrelated question. Only the four allowed event types cross into the feed. Reply to an older result; only that thread resumes. Short follow-ups in main stay in main.
- Continue a web conversation in the owner’s private Telegram chat and vice versa. Verify shared context without duplicate delivery. A web question stays on the web and resolves once when answered there. A duplicate answer, expired approval, foreign account, guest or TUI target cannot affect the run. Verify original TUI and group behavior independently.
- Restart the gateway while a task is active. Restore history and final results without duplicated work. Back restores scroll and draft. Revoking a link stops access and notifications.

**3. Daily-use candidate.** Add attachments, search, proactive notifications, light/dark appearance and the full Blob lifecycle. Verify long histories, narrow screens, reduced motion, keyboard-only navigation, visible errors, contrast, safe fallback and offline recovery. Test generated themes separately before enabling them. Preserve legacy access to unsupported pages, forms and tools; never display fake working controls. No separate admin console, native packages, Live audio or full Nuxt component parity in the first web release.

**Release gate:** opt-in users can complete the opening scenario without switching sessions. Disabling the preview restores the existing UI and routing without erasing any new messages or thread history. The default route now automatically enrolls users; opening the classic dashboard does not disable Horizon. Exact crate names, storage layout, transport encoding and motion timing are implementation choices.
