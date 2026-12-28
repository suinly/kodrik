use crate::agent::session::{ExecutionOwnership, RunnerStore, SessionId, SessionStore};
use std::sync::Arc;
use tokio::sync::OwnedMutexGuard;

pub(in crate::agent) struct Conversations {
    local: agent_runtime::ConversationLocks<SessionId>,
    sessions: Arc<dyn RunnerStore>,
}

pub(in crate::agent) struct ConversationGuard {
    _local: OwnedMutexGuard<()>,
    pub(in crate::agent) ownership: Option<Arc<ExecutionOwnership>>,
}

impl Conversations {
    pub(super) fn new(sessions: Arc<dyn RunnerStore>) -> Self {
        Self {
            local: Default::default(),
            sessions,
        }
    }

    pub(super) async fn busy(&self, id: &SessionId) -> bool {
        self.local.busy(id).await
    }

    // Recovery already owns the durable locks claimed during its scan.
    pub(in crate::agent) async fn local(&self, id: &SessionId) -> OwnedMutexGuard<()> {
        self.local.lock(id).await
    }

    pub(in crate::agent) async fn channel(
        &self,
        id: &SessionId,
    ) -> anyhow::Result<ConversationGuard> {
        let local = self.local(id).await;
        let ownership = match self.sessions.runtime_store() {
            Some(store) => Some(store.execution_lock("conversation", id.as_str()).await?),
            None => None,
        };
        Ok(ConversationGuard {
            _local: local,
            ownership,
        })
    }

    pub(in crate::agent) async fn active(
        &self,
        id: &SessionId,
    ) -> anyhow::Result<ConversationGuard> {
        self.lock_session(id, None).await
    }

    // Bound submissions and wakeups must not lock an unrelated active session.
    pub(super) async fn bound(
        &self,
        id: &SessionId,
        session: &str,
    ) -> anyhow::Result<ConversationGuard> {
        self.lock_session(id, Some(session)).await
    }

    async fn lock_session(
        &self,
        id: &SessionId,
        bound: Option<&str>,
    ) -> anyhow::Result<ConversationGuard> {
        let mut guard = self.channel(id).await?;
        if let Some(store) = self.sessions.runtime_store() {
            // Resolve the selection only after the channel is locked.
            let active;
            let target = match bound {
                Some(target) => target,
                None => {
                    active = store.active_id(id).await?;
                    active.as_str()
                }
            };
            let channel = guard
                .ownership
                .take()
                .ok_or_else(|| anyhow::anyhow!("Missing conversation ownership"))?;
            let session = store.execution_lock("session", target).await?;
            guard.ownership = Some(ExecutionOwnership::join(vec![channel, session]));
        }
        Ok(guard)
    }
}
