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

use super::{Recovery, RunPhase};
/// Borrow the durable fields in place; hosts retain their serialized record layout.
pub struct Cursor<'a, Q, P> {
    pub id: &'a str,
    pub revision: &'a mut i64,
    pub phase: &'a mut RunPhase<Q, P>,
    pub interrupted: &'a mut Option<RunPhase<Q, P>>,
    pub attempts: &'a mut u32,
    pub active: &'a mut bool,
    pub manual: &'a mut bool,
}

pub async fn persist<S, R, T, Q, P>(
    store: &impl CheckpointStore<S, R, T>,
    guard: &mut CommitGuard,
    record: &mut R,
    session: &S,
    ownership: Option<Arc<ExecutionOwnership>>,
    tool: Option<&T>,
    cursor: fn(&mut R) -> Cursor<'_, Q, P>,
) -> anyhow::Result<()> {
    anyhow::ensure!(
        !guard.is_uncertain(),
        "Previous durable commit is unconfirmed; recovery required"
    );
    let c = cursor(record);
    if !matches!(
        c.phase,
        RunPhase::Cancelled
            | RunPhase::Failed { .. }
            | RunPhase::Parked { .. }
            | RunPhase::EnvironmentPaused { .. }
    ) {
        store.guard_compaction_storage(c.id).await?;
    }
    let expected = *c.revision;
    *c.revision = expected
        .checked_add(1)
        .ok_or_else(|| anyhow::anyhow!("Checkpoint revision exhausted"))?;
    guard
        .commit(store.commit_owned_step(expected, session, record, tool, ownership))
        .await
}

/// Record the recovery decision before auditing it or letting the host dispatch work.
pub async fn prepare_recovery<S, R, T, Q, P>(
    store: &impl CheckpointStore<S, R, T>,
    guard: &mut CommitGuard,
    record: &mut R,
    session: &S,
    ownership: Option<Arc<ExecutionOwnership>>,
    limit: u32,
    cursor: fn(&mut R) -> Cursor<'_, Q, P>,
) -> anyhow::Result<bool> {
    let c = cursor(record);
    let resume = match c.phase.recovery(*c.attempts, *c.active, *c.manual, limit) {
        Recovery::Wait => return Ok(false),
        Recovery::Terminal => anyhow::bail!("Cannot recover terminal run"),
        Recovery::Park(n, reason) => {
            *c.attempts = n;
            *c.interrupted = Some(std::mem::replace(
                c.phase,
                RunPhase::Parked {
                    reason: reason.into(),
                },
            ));
            false
        }
        Recovery::Resume(n) => {
            *c.attempts = n;
            true
        }
    };
    *c.manual = false;
    *c.active = resume;
    persist(store, guard, record, session, ownership, None, cursor).await?;
    store
        .audit_run(record, if resume { "recovery" } else { "park" })
        .await?;
    Ok(resume)
}
