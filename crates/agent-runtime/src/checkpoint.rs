use super::{Arc, ExecutionOwnership};

/// The host supplies its own history, durable cursor and tool intent types.
pub trait CheckpointStore<Session, RunRecord, ToolExecution>: Clone + Send + Sync {
    fn guard_compaction_storage(
        &self,
        run: &str,
    ) -> impl Future<Output = anyhow::Result<()>> + Send;
    /// Commit history, run and tool atomically at the expected revision. Keep
    /// ownership until the write finishes even if the caller drops the future.
    fn commit_owned_step(
        &self,
        expected_revision: i64,
        session: &Session,
        run: &RunRecord,
        tool: Option<&ToolExecution>,
        ownership: Option<Arc<ExecutionOwnership>>,
    ) -> impl Future<Output = anyhow::Result<()>> + Send;
    fn load_run(
        &self,
        id: &str,
    ) -> impl Future<Output = anyhow::Result<Option<(RunRecord, Session)>>> + Send;
    fn audit_run(
        &self,
        run: &RunRecord,
        category: &'static str,
    ) -> impl Future<Output = anyhow::Result<()>> + Send;
}

/// Keep one guard per durable cursor. A cancelled write can still have committed.
#[derive(Default, Debug)]
pub struct CommitGuard {
    uncertain: bool,
}
impl CommitGuard {
    pub fn is_uncertain(&self) -> bool {
        self.uncertain
    }
    /// Call only after reloading durable state or proving the transaction never started.
    pub fn reconciled(&mut self) {
        self.uncertain = false;
    }
    /// The future must be lazy: do not spawn the write before calling this method.
    pub async fn commit<T>(
        &mut self,
        write: impl Future<Output = anyhow::Result<T>>,
    ) -> anyhow::Result<T> {
        anyhow::ensure!(
            !self.uncertain,
            "Previous durable commit is unconfirmed; recovery required"
        );
        self.uncertain = true;
        let value = write.await?;
        self.uncertain = false;
        Ok(value)
    }
}

/// A new policy cannot retroactively make an interrupted operation repeatable.
pub fn may_replay(saved_safe: bool, current_safe: impl FnOnce() -> bool) -> bool {
    saved_safe && current_safe()
}
