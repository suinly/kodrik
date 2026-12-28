use crate::agent::session::{Session, SessionId};

#[async_trait::async_trait]
pub trait SessionStore: Send + Sync {
    /// Custom session-only stores do not provide durable execution checkpoints.
    fn runtime_store(&self) -> Option<&super::SqliteSessionStore> {
        None
    }

    async fn active_id(&self, conversation: &SessionId) -> anyhow::Result<SessionId>;
    async fn new_session(&self, conversation: &SessionId) -> anyhow::Result<Session>;
    /// Select a fresh ID without saving a session until its first message.
    async fn prepare_session(&self, _conversation: &SessionId) -> anyhow::Result<Session> {
        anyhow::bail!("Draft sessions are not supported by this store")
    }
    async fn list(&self) -> anyhow::Result<Vec<Session>>;
    async fn select(&self, conversation: &SessionId, id: &SessionId) -> anyhow::Result<Session>;
    async fn load(&self, id: &SessionId) -> anyhow::Result<Option<Session>>;
    async fn save(&self, session: &Session) -> anyhow::Result<()>;
    async fn delete(&self, id: &SessionId) -> anyhow::Result<()>;
}

// Keep the original host trait usable by custom stores and callers importing
// only SessionStore. Built-in adapters implement the portable contract directly.
pub(super) trait RuntimeCapability {
    fn runtime_store(&self) -> Option<&super::SqliteSessionStore> {
        None
    }
}

#[async_trait::async_trait]
impl<T: agent_session::SessionStore<Session> + RuntimeCapability> SessionStore for T {
    fn runtime_store(&self) -> Option<&super::SqliteSessionStore> {
        RuntimeCapability::runtime_store(self)
    }

    async fn active_id(&self, conversation: &SessionId) -> anyhow::Result<SessionId> {
        agent_session::SessionStore::active_id(self, conversation).await
    }
    async fn new_session(&self, conversation: &SessionId) -> anyhow::Result<Session> {
        agent_session::SessionStore::new_session(self, conversation).await
    }
    async fn prepare_session(&self, conversation: &SessionId) -> anyhow::Result<Session> {
        agent_session::SessionStore::prepare_session(self, conversation).await
    }
    async fn list(&self) -> anyhow::Result<Vec<Session>> {
        agent_session::SessionStore::list(self).await
    }
    async fn select(&self, conversation: &SessionId, id: &SessionId) -> anyhow::Result<Session> {
        agent_session::SessionStore::select(self, conversation, id).await
    }
    async fn load(&self, id: &SessionId) -> anyhow::Result<Option<Session>> {
        agent_session::SessionStore::load(self, id).await
    }
    async fn save(&self, session: &Session) -> anyhow::Result<()> {
        agent_session::SessionStore::save(self, session).await
    }
    async fn delete(&self, id: &SessionId) -> anyhow::Result<()> {
        agent_session::SessionStore::delete(self, id).await
    }
}
