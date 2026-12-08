# Rust navigation pilot (KOD-35)

Run locally with Python 3.9+ and `rust-analyzer` on PATH. Use only a trusted
Cargo workspace: rust-analyzer reads workspace configuration and invokes Cargo.
The pilot requests offline Cargo metadata and disables build scripts, procedural
macros and check-on-save. This is not a sandbox, and results can omit code that
depends on those features. No remote tool, language-server manager or edits
are implemented.

```sh
python3 scripts/rust-navigation.py . \
  src/remote/local.rs:299:11 src/remote/local.rs:590:50 \
  src/commands/tui/remote.rs:550:32 src/commands/tui/remote.rs:709:65
```

Inputs use one-based lines and Unicode character columns; output is JSON with
workspace-relative paths and zero-based LSP ranges (UTF-16 columns, exclusive
end). Only files inside the workspace are returned. The script starts one
server per invocation, waits for index readiness, then queries every position.
Missing analyzer or an index timeout produces an error, not empty results.
An empty result is inconclusive for source files not loaded by Cargo or code
excluded by the active configuration. Process-tree cleanup was implemented for
POSIX; the pilot was verified on macOS only.

## Comparison on Kodrik

macOS, rust-analyzer 1.95.0, checkout `f352aad`. Text baseline:
`rg -o -w SYMBOL src -g '*.rs' | wc -l`. LSP references exclude the definition.

| Task | Definition | LSP references | Text matches |
| --- | --- | ---: | ---: |
| Trace manifest validation across the remote stack | `src/remote/protocol.rs:364` | 17 | 18 |
| Find the implementation of the file range selector | `src/remote/local/file_search.rs:39` | 1 | 2 |
| Trace registered worktree validation | `src/commands/tui/remote.rs:448` | 5 | 6 |
| Find callers of the Remote TUI `project_root` method, not unrelated fields | `src/commands/tui/remote.rs:535` | 11 | 84 |

The first three tasks had the same counts after excluding the definition;
text search was sufficient there. For `project_root`, LSP removed 72 unrelated
matches. Startup to readiness took 62–64 s across two runs; each pair of
requests took 0.06–0.97 s after readiness. These are pilot observations, not a
benchmark across platforms.

**Recommendation:** keep text search as the first choice for one-off lookups.
Use the Rust pilot for ambiguous names or several related queries in one run.
Do not add other languages until repeated use justifies a longer-lived index.
