pub(crate) mod activity;
pub(crate) mod branches;
mod core;
pub(crate) mod handoff;

#[cfg(test)]
mod json;
mod owner_migration;
mod runtime;
pub(crate) use runtime::{MAX_ASYNC_QUESTIONS, read_async_questions};
mod sqlite;
#[cfg(test)]
pub(crate) use sqlite::VERSION;
pub(crate) mod picker;
mod store;
mod titles;
pub(crate) use branches::init_branches;
pub(crate) use owner_migration::{checkpoint_owner_destination, stage_personal_sessions};
pub(crate) use agent_runtime::ExecutionOwnership;
pub(crate) use sqlite::save as save_in_transaction;
pub(crate) use sqlite::{DATABASE, ownership_lock, select as select_active};

pub use agent_session::SessionId;
pub use core::Session;
pub(crate) use core::{CompactionBlock, FinishedWork, TokenUsage};
#[cfg(test)]
pub use json::JsonSessionStore;
pub use sqlite::SqliteSessionStore;
pub use agent_session::SessionStore;
pub use store::RunnerStore;

#[cfg(test)]
mod sqlite_tests;
