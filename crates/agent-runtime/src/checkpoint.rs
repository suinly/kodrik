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
