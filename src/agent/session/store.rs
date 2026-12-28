use super::{Session, SqliteSessionStore};

/// The runner needs persistence and, optionally, durable execution checkpoints.
pub trait RunnerStore: agent_session::SessionStore<Session> {
    fn runtime_store(&self) -> Option<&SqliteSessionStore> {
        None
    }
}
