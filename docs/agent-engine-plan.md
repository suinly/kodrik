# Reusable Agent Engine (B) Implementation Plan

**Goal:** Kodrik and an independent Rust application run the same engine, without either application depending on the other.

**Architecture:** Applications compose engine contracts with adapters. The engine owns mechanics; Kodrik supplies policy, identity, authorization, credentials, billing, memory, sandbox, UI, delivery and provider selection. Keep the Cargo workspace; neither a modular monolith (A) nor a public plugin SDK (C). No publishing, dynamic loading or external API stability commitment.

**Tech Stack:** Rust, Cargo workspace, Tokio, existing Serde contracts. SQLite is an adapter, not an engine requirement.

**Spec:** Independent installations and live interaction (19 Dec 2026). Baseline `4a14c4f`. This file tracks implementation and acceptance, not just intentions.

## Global constraints

- `agent-protocol`: calls, results and images. `agent-messages`: history. `agent-context`: context and token budgets. `agent-session`: session persistence contracts.
- `agent-tools`: tool contracts. `agent-llm`: generation, streaming and usage. `agent-core`: ordered model/action/finish loop. `agent-runtime`: lifecycle, ownership, checkpoints, stop and recovery. No dependency back to Kodrik. Enforce edges in `tests/architecture.rs`.
- No migration, change to public CLI/imports or weakening of isolation. Preserve normal, wakeup and resumed runs on one driver. No direct SQL, provider names or product event types in that driver.
- Use existing tests as characterization before moves; add a failing test before new behavior. Run `cargo check --workspace --locked --all-targets` and `cargo test --workspace --locked -- --test-threads=4` before closing an integrated phase. Review staged diff and commit each verified unit. Record unfinished work here.

## Review focus

1. Steering arriving during streaming must not discard an answer already started.
2. An unapproved or unavailable tool must not run, even on resume.
3. An uncertain non-replayable call must never be dispatched automatically.
4. Stop must not release worker ownership early or silently overwrite an unconfirmed commit.
5. Disconnecting a second installation must not expose history or break local operation.

## 1. Separate the Classic host

- [x] Keep `agent_core::Host` dispatch in `src/agent/core.rs`; move generation, model routing, authorization and execution into focused `src/agent/core/` modules. Preserve pending-call order, approval before effects, audit and checkpoint boundaries.
- [x] Run `cargo test -p kodrik --lib agent::core` and workspace gate. Review steering, overflow, audit failures, permission denial and model overrides. Commit the split.

## 2. Portable runtime

- [x] In `crates/agent-runtime`, expose one public run entry for `agent_core::Host`, with replaceable lifecycle events, cancellation and ownership. Test success, stop and fatal error without a DB; allow only necessary graph edges.
- [x] Move generic checkpoint persistence contracts from `src/agent/run_state.rs` and recovery decisions behind host-supplied types. Keep SQLite transactions and lock acquisition in Kodrik. Verify uncertain commits, recovery limits, interrupted tools and lock retention with in-memory and SQLite fixtures. Commit after both pass.

## 3. Prove independence

- [x] Build a runnable minimal agent example using the runtime, a scripted provider, memory history and a registered tool. Do not copy the loop from `agent-core` or depend on `kodrik`. Assert the next model input contains the matching result and the final answer is 714 for 42 × 17.
- [x] Run the example offline, inspect `cargo tree` for absence of Kodrik/SQLite and exercise substitution of provider, tool and event sink in tests. Commit the example and command.

## 4. Use the same API in Kodrik

- [x] Route `ClassicRun` through the same public entry as the example, retaining host-specific effects and persistence. Check normal, wakeup, stop and recovery paths; no second loop or privileged engine internals.
- [ ] Confirm remote CI (Linux workflow includes architecture tests).
- [x] Run local workspace suite and `cargo build --release --locked`. Verify persistent history reopens unchanged. Commit integration and evidence.

## 5. Installation and Live boundary

- [ ] Exercise two isolated local installations with identical session IDs, independent stores, tools and permissions. Stop one and verify the other can still answer. Preserve remote TUI as an explicit separate mode.
- [ ] Verify Classic and Live share authorized capabilities without sharing their control loops. Test local delegation, interruption and denied access. Selective memory exchange must be opt-in, never transcript replication. Treat new network services, credential use and real-device rollout as separate deployment decisions.
- [ ] Review the complete dependency graph and record actual coverage versus live-device checks. Do not close this stage on unit tests alone.

Offline smoke test: `cargo run --locked --offline -p minimal-agent` prints `714`. Inspect `cargo tree --locked -p minimal-agent` for the application boundary.

## Current local checks (`verify/engine-installations`)

- `cargo check --workspace --locked --all-targets` and offline workspace tests: 1823 passed, 12 ignored, including architecture and remote TUI checks.
- `tests/installations.rs` runs two real CLI processes with separate homes, data directories, profiles, models and fixture keys against a loopback provider. The same webhook call reaches audit on one host and is unavailable on the other. The latter answers after the former is killed. CLI session IDs are random; identical session IDs are covered separately by the recovery process test.
- Native app build and `--self-test` passed without a paid call. Profile selection and audio requests are opt-in. Invalid selections grant nothing. Local checks do not prove provider media exchange, system audio changes, screen capture, CuaDriver effects or physical Mac/server disconnect behavior.
- Pending: Linux CI for this revision and authorized device checks. Historical entries below describe earlier revisions, not current configuration.

## Verification log and remaining work (2026-12-28)

- `21c7531`: 27 Classic tests before and after the split; 1792 workspace tests passed.
- `a28b01d`: generic checkpoint contract and observable loop. 1794 passed. Cancellation before polling emits nothing; dropping a started future reports `Dropped`, not a confirmed user stop.
- `ec11d4c`, `fb46411`: example and Kodrik use `agent_runtime::run`. The example returned 714 without a Kodrik or SQLite dependency. Local release build passed; remote CI not run.
- [x] `independent_stores_do_not_share_replay_permissions_or_history`: two runners in one process, separate SQLite directories, same conversation and call IDs, opposite replay policies. After dropping one runner the other answers; reopened histories remain distinct. Workspace: 1796 passed, 12 ignored.
- [x] Runtime follow-up from review: share the unconfirmed-write guard and safe replay decisions across hosts, test a second durable consumer. Today the shared entry drives the loop, not the entire durable runner. Ownership, stop and persistence are composed separately. Keep policy and database transactions in the host.
- [x] Live integrated via `integration/engine-live`. See current local checks above; hardware acceptance remains separate.
- [x] Shared `CommitGuard` and `may_replay`: lost acknowledgement with a file-backed write, cancellation and policy checks; 1799 workspace tests passed, 12 ignored. The caller must supply a lazy write and reconcile against authoritative state. The file test does not implement a full second checkpoint backend.
- [x] Isolated compatibility check: `agent-realtime` from `aa878cc` with current core, tools and protocol passed 9 offline tests. This excludes the Live application adapter.
- [x] `independent_process_finishes_after_peer_is_killed`: two local test processes with identical IDs and separate SQLite roots. After killing the first during execution, the second completed and its answer was present only in its own reopened history. Workspace: 1800 passed, 0 failed, 12 ignored. This is not a two-device deployment.
- Live integration preflight (`git merge-tree`, no branch merge): conflicts in Cargo.toml, Cargo.lock, src/agent/core.rs, src/bootstrap.rs, src/commands/mod.rs and src/main.rs. Resolve in isolation before checking delegation and access denial.
- Shared `persist` and `prepare_recovery` coordinate revision, recovery budget, parking and audit ordering for Kodrik and a separate single-writer atomic file fixture. 1801 passed, 12 ignored.
- `integration/engine-live`: selective port of the voice adapter from `1eddb7d` with `agent-realtime` from `aa878cc`. `kodrik live` needs OPENAI_API_KEY and the configured Classic provider. Audio goes to OpenAI; recent transcript excerpts go to Classic on delegation. No owner context, tools, screen or desktop control. Local WebSocket + fixture provider covered duplicate IDs, attempted memory calls and queued cancellation. Mixed audio/video SDP rejected. Workspace: 1813 passed, 12 ignored.
- Classic and Live now check the effective tool registry before audit, re-review and authorization. Local WebSocket tests verify that cancellation and disconnect drop an active generation future; this does not prove remote provider cancellation. Each call accepts up to 4096 unique delegation IDs without eviction. Workspace: 1815 passed, 12 ignored. Still open: real WebRTC, authentication tests, explicit scoped grants and device validation.
- Live session grants (all off on entry): local preview and explicit read-only USER.md selection for Classic delegations, browser-selected single window to OpenAI over WebRTC, macOS output mute/unmute only with a fresh one-use local confirmation (30s). Revocation cannot retract data already sent or undo dispatched actions. Workspace: 1816 passed, 12 ignored. Web: 346 passed using CHAT_TEST_BINARY. Browser tests simulate media and transport; real WebRTC, OS audio changes, authentication and multiple installations remain to be verified. No desktop input control.
- Experimental Mac input: separate local window picker (TextEdit, Notes, Calculator by display name). The model proposes a verb and optional text; the caller selects the accessibility element and approves once within 30 seconds. CuaDriver uses a fresh window tree without screenshots, background delivery only. The video picker is independent. A driver response is not proof of the effect. Still to verify on hardware: window metadata, field targeting, scroll, interruption during dispatch, and postconditions using a disposable document. No broad app support or global input.

- `crates/live-engine` owns WebRTC offer construction, transcript timing, replay protection via `agent-realtime`, bounded delegation and timeouts. The host supplies the delegate, authentication, revocable grants, and cancellation of running work. Swift uses the loopback bridge; the standalone page is retired. Future TUI and Web Chat adapters must bind jobs to an authorized dialogue without importing private context into the voice provider by default. The native bridge still uses isolated delegation sessions.
