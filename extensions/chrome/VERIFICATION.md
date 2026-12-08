# Verification — 2026-11-13

This is a chronological verification log. Later sections supersede earlier UI
behavior and test counts; early TXT/disclosure checks describe intermediate versions.

Passed: frontend static build, Nuxt typecheck, cargo fmt --check, git diff --check,
9 extension/bridge tests, Rust `only_chat_html_allows_extension_framing` test.
Real MV3 loaded in headless Chromium: authenticated iframe, text attachment content,
fresh recapture and new-conversation bridge reconnection. Narrow (420px) UI screenshot
visually inspected. Native Chrome side-panel placement/permission dialogs not automated.

Full cargo test: 1304 passed, 11 failed, 12 ignored. Failures all in
`commands::tui::remote_tests` (unmodified TUI), terminal expectations mismatch localized
output (e.g. expected `Stopped`, received `Остановлено`):
- rejected_remote_edit_preserves_editor_and_original_draft
- remote_copy_uses_laptop_terminal_clipboard_without_server_command
- remote_local_controls_never_become_model_input
- remote_pty_loads_server_history_sends_steers_stops_and_exits_without_provider
- remote_session_picker_and_version_navigation_use_server_commands
- remote_sessions_error_is_retried_inside_the_picker
- remote_sessions_later_page_failure_keeps_rows_and_retries_same_offset
- remote_sessions_loading_remains_cancellable_and_late_results_stay_closed
- remote_sessions_paginates_near_end_and_selects_later_page
- remote_start_attaches_and_switch_transfers_binding_without_confirmation
- successful_remote_edit_selects_server_branch_and_transfers_access

Full web suite attempted twice; exceeded 200-second command timeout and was stopped.
Both attempts reported these failures (Russian UI locators/timeouts); they have not
been established as pre-existing, nor fixed as part of this change:
- pages catalog searches published titles and addresses without losing the conversation draft
- sidebar lists update automatically while preserving searches and drafts
- section rail switches context menus and main content without losing chat drafts
- composer focus recovery respects other fields, shortcuts, overlays and hidden chat
- conversation menus appear on hover or focus and pins survive reload

At the initial verification stage: no deployment, gateway restart, publication or
Chrome profile modifications. The initial extension was later committed as `cf397ba`;
subsequent sections describe the follow-up changes.

## 2026-11-13: tab-specific panels and compact design

- Frontend build, Nuxt typecheck and diff check passed.
- 11 targeted tests passed, including tab-specific action setup/cleanup and real
  Chromium send, fresh capture, new conversation, reload restoring its attachment,
  and another tab starting without that conversation.
- Native Helium checked after reloading the unpacked extension: open on GitHub,
  switch to xlm.ru (hidden), return (visible), close, switch away and return
  (still closed). Found and fixed Helium user-gesture loss by preparing tab panel
  options before clicks; action handler now opens synchronously.
- Updated chat UI inspected in 420x850 Chromium screenshot. Live server was not
  rebuilt/restarted, so its embedded chat still uses deployed frontend assets.
- Full web suite again exceeded 200 seconds. Failures observed: pages catalog
  searches published titles and addresses without losing the conversation draft;
  sidebar lists update automatically while preserving searches and drafts;
  section rail switches context menus and main content without losing chat drafts;
  composer focus recovery respects other fields, shortcuts, overlays and hidden
  chat; conversation menus appear on hover or focus and pins survive reload.
  No full-suite green claim. Full Rust suite not rerun (no Rust changes).

## Return-to-panel stale stream regression

A browser test now holds the SSE connection silent, completes the canonical
snapshot while hidden, then restores document visibility/focus. Before the fix,
the final assistant message never appeared. After the fix the chat fetches current
state and restarts its observer, aborting the previous one; no send is repeated.
Regression test, 11 extension/bridge tests, frontend build, typecheck and diff check
passed. This is a reproduced failure mode, not proof of the precise transport
failure in the user's live Helium. Fix is not deployed. An additional existing test
`long messages stay fully visible through completion, reconnect and reopening the
conversation` timed out at line 1586 waiting for a conversation-list item; its
stream/reconnect assertions before that point passed. Full suite not rerun for
this fix; prior full-suite failures remain unresolved.

## Structured browser context

Browser page snapshots now travel as `browser_context`, not uploaded TXT files.
Verified locally:
- Extension/bridge suites: 11/11 passed, including authenticated Chromium E2E, fresh context on second send, new conversation and reload restoration without `browser-tab.txt`.
- UI regression: disclosure shows literal (escaped) page title/content and truncation metadata without executing injected HTML.
- Rust focused `browser_context` tests: 5/5 passed (validation, history/idempotency, multipart with real file, queue/edit preservation, model representation and token budget).
- Nuxt build/typecheck, cargo check, cargo fmt --check, git diff --check passed.
- Narrow 420×850 screenshot inspected: compact collapsed context chip, no TXT attachment.
Full web suite again exceeded 200 seconds; at least four existing previously observed tests failed (pages catalog, sidebar refresh, section rail, composer focus). No full-suite green claim.
Not deployed to the running server; unpacked extension reload and updated server assets/binary are both required. Existing TXT attachments in old history are unchanged.

## Compact sidebar layout

- Removed per-message context disclosure; page data still travels and persists separately.
- One-row toolbar without conversation title; extension settings directly left of search opens native connection dialog.
- Context toggle above composer; explicit expansion reads current page locally and opens upward. Expansion does not submit a chat message.
- Serial extension/bridge suite: 15/15 passed, including dialog, toolbar geometry, fresh preview and context send. Independent hidden-message-history test passed. Nuxt build/typecheck and diff check passed. Screenshot inspected at 420×850.
- Parallel browser run exposed intermittent test clicks/races; serial full extension run is green. Existing full web suite limitations above remain; not redeployed.

## Pre-commit documentation refresh

README now describes the final toolbar/modal/composer layout, explicit local
preview reads, structured context privacy, manual image/PDF uploads, unsupported
automatic screenshot/PDF capture, per-tab lifetime and server/extension update steps.
Fresh checks: 15/15 serial extension/bridge tests, 5/5 Rust browser-context tests,
Nuxt typecheck, cargo fmt --check and git diff --check passed. Full suites were not
rerun for this documentation refresh; unresolved full-suite failures above remain.

## 2026-11-14: native documents and structured extraction

- Typecheck and frontend production build passed.
- MV3 Chromium integration verified regular-page recapture, Google Docs Markdown export,
  and an actual PDF viewer tab. Both exported Markdown and PDF were admitted as ordinary
  chat attachments; downloads from stored history matched original bytes exactly.
- Targeted document tests cover metadata-only preview without fetch, credentialed GET,
  changed URL, wrong MIME/login HTML, invalid PDF and declared oversized response.
- Full web suite attempted with npm test: stopped at 200-second tool timeout. Observed
  the same five named failures recorded above (pages catalog; sidebar lists; section rail;
  composer focus recovery; conversation menus). No full-suite success claimed.
- No Rust source changes, deployment, gateway restart or installed-profile changes.

## First-message context and agent-requested refresh

- Automatic tab capture now happens only for the first user message of a conversation;
  canonical history is refreshed before deciding. Retries reuse their pending snapshot.
- Context toggle is hidden; the tab title and explicit local preview remain.
- `browser_context` requests fresh text through the authenticated sidebar bridge.
  A per-panel UUID and five-second heartbeat reject ambiguous multi-panel captures.
- Checks: extension/bridge suite 27/27; focused Rust browser_context suite 10/10;
  Nuxt build/typecheck, cargo fmt and git diff checks passed. Narrow 420×850 screenshot
  inspected: title/preview retained, toggle absent.
- Full web suite: 256/257 passed; `typing restores composer focus without losing the
  first character or cursor position` failed with an extra leading space under the
  full run, then passed in an isolated rerun. Not claiming the full suite is green.
- Running gateway/browser installation was not deployed or restarted.

## Browser automation tools

- Added snapshot/click/fill/scroll/evaluate tools through the authenticated sidebar.
- Real MV3 tests exercise click, all supported field types, scrolling, MAIN JS,
  stale/detached targets, privacy filtering, form-only pages and denied confirmation.
- Trusted extension confirmation expires after 55 seconds; cancellation dismisses
  pending dialogs. Post-approval preflight verifies the broker still owns the request.
- Target fingerprints and Chrome documentIds reject changed destinations/documents.
- Poller retries result delivery only, never mutation execution.
- Final extension + bridge/poller suite: 34/34 passed. Nuxt build/typecheck,
  cargo fmt and git diff checks passed. Focused Rust browser suite: 19 passed,
  two ignored browser fixtures.
- Full web suite before final review hardening: 259/259 passed.
- Full cargo suite: 1337 passed, 12 ignored, one failure in
  web_fetch_timeout_and_cancellation_terminate_child_and_clean_storage; isolated
  rerun passed. Full cargo suite is not claimed green.
- Arbitrary MAIN JS is not sandboxed from the website. CSP may reject it;
  the 15-second extension watchdog bounds waiting, not execution. Infinite
  synchronous JS can hang its tab and may need manual reload/closure.
- No running gateway restart, deployment, commit or push performed.

## Request-scoped browser tool availability

- JSON/multipart sends include browser_client_id only after trusted extension
  handshake and live lease registration. New admissions validate unique live
  user/session/client ownership; retries retain the original accepted provenance.
- IncomingMessage/UserMessage persist optional client provenance (old records
  default to none); current run/steering inputs control the actual registry,
  including execution. Historical browser context never grants tools.
- Broker dispatch pins the current request client; another panel cannot take over.
- Full Rust suite passed: 1341 library tests, 12 ignored, and integration/binary
  tests passed. A subsequently added admission/retry regression passed 2/2.
- Real MV3 integration passed, bridge/poller 12/12, Nuxt build and typecheck passed.
- This is owner-authenticated UI routing, not cryptographic browser attestation:
  an authenticated owner can manually emulate panel polling and client metadata
  through the API. A caller-chosen UUID alone without a live unique lease fails.

## browser_screenshot and larger limits

- `browser_screenshot {}` returns the bound active HTTP(S) tab viewport as a PNG
  in ToolOutput.images, never base64 model text. Backend preflight, panel/request
  pinning, cancellation, tab-switch/navigation/document checks apply. No debugger,
  screen picker, full-page stitching or automatic tab switching.
- Text browser context and command results: 1 MiB serialized UTF-8 JSON.
  Images: 20 MiB / 32 million pixels; screenshot transport: 28,100,000 bytes
  for base64 plus metadata. Remote laptop view_image retains its explicit 10 MiB
  limit because its separate remote protocol has 16 MiB frames.
- Fresh final checks: extension + bridge 36/36 (including actual MV3 Chromium PNG
  capture and inactive-tab rejection), Rust browser_ 28 passed / 2 ignored,
  Nuxt typecheck and build, cargo fmt --check, git diff --check passed.
- Multipart regression accepts an actual 20,500,000-byte PNG (above document quota).
- Full Rust run: 1380 passed, 3 failed, 12 ignored. Failures all pass separately:
  owner_migration_merges_sqlite_wal_history_and_keeps_sources;
  owner_migration_retries_incomplete_import_and_merges_json_into_sqlite;
  approval_push_retries_only_while_the_request_is_pending.
  The first two reported migration lock contention; the last a timing assertion.
- Full web run: 265 passed / 10 failed. Restart fixture failed with kill EPERM,
  followed by connection-refused failures in logout, short/legacy/invalid invitation,
  Telegram approval/denial/cancellation and profile tests. Separate rerun: 7/9 passed;
  Telegram denial and profile tests still missed the Open Telegram link.
  i18n catalog also fails for the existing missing `Закрыть` key in ChatItem.vue
  (present at HEAD before this change). These unrelated failures were not edited.
- Live gateway was not restarted; real end-to-end vision-provider delivery in the
  user's running Chrome has not been exercised. Update server binary/assets and
  reload the unpacked extension to enable this feature.

## Browser guidance and nested tool images

- Current browser requests receive dynamic guidance: the extension tab may live on
  another device; use browser_screenshot proactively for visual questions. Guidance
  follows current request provenance, never old history or isolated agents.
- Web tool images are nested in collapsed tool results, including errors, multiple
  images and reloads. Ordinary user photos and native attachment references retain
  their previous behavior. Image zoom/Escape/focus restoration tested in Chromium;
  tool-details screenshot visually inspected.
- Regression tests observed failing before fixes. Full cargo test passed: library
  1384 passed / 12 ignored plus all other targets. Serial first attempt timed out;
  subsequent normal full run completed.
- Full web run:275/276 passed; sole failure was missing Close translation inherited
  by extracted attachment viewer. Added translation; i18n6/6 and typecheck pass.
  Full web suite not repeated after that one-key catalog fix.
- No live model behavior evaluation, commit, deployment or gateway restart.

## ru/en localization follow-up

- Chrome manifest and panel now have English/Russian catalogs; panel follows the
  authenticated web language bridge. Serialized page/document readers receive
  translations explicitly, with no imported closures. Browser tab UI/errors and
  generated image labels are localized without translating user filenames/content.
- Remote TUI consent, status, notices and image labels use its selected language;
  standalone pairing/invitation/run/password CLI uses LC_ALL/LC_MESSAGES/LANG.
- Regression tests observed failing before implementation. Final extension suite:
  28/28; web localization/bridge units:22/22; CLI integration:2/2; Nuxt typecheck,
  build, cargo fmt --check and git diff --check passed.
- First complete Rust run passed1390 library tests plus all other targets. After
  review fixes, repeat full run:1387 passed/4 failed/12 ignored. Failing tests:
  reports_lifecycle_selected_session_resume_and_release;
  requires_a_complete_herdr_environment;
  approval_push_retries_only_while_the_request_is_pending;
  sender_encrypts_generic_payload_retries_temporarily_and_removes_expired_subscriptions.
  Isolated push group14/14; herdr serial6 passed/1 failed/1 ignored (lifecycle still
  fails). These unrelated timing/environment tests were not modified.
- Full web:270/281. One stale device-disconnection assertion fixed. Other failures:
  typing restores composer focus; backend process restart (kill EPERM); subsequent
  logout, short/legacy/invalid invitation, Telegram approval/denial/cancellation,
  and profile tests (connection refused after fixture restart failed). Separate
  rerun9/11: only Telegram denial/profile still missing Open Telegram link.
- Known raw external diagnostics, protocol identifiers and user content remain
  literal by design. No deployment, commit or gateway restart performed.
