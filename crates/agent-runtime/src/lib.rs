//! Run lifecycle decisions. The host persists transitions and owns process-wide leases.
use serde::{Deserialize, Serialize};
use std::{collections::HashMap, hash::Hash, sync::Arc};
use tokio::sync::{Mutex, OwnedMutexGuard};

/// Retains host-provided guards until the last worker releases its ownership.
/// Acquiring the guards and deciding which resources to protect belong to the host.
#[must_use]
pub struct ExecutionOwnership {
    _guard: Box<dyn Send + Sync>,
}

impl ExecutionOwnership {
    pub fn hold(guard: impl Send + Sync + 'static) -> Arc<Self> {
        Arc::new(Self {
            _guard: Box::new(guard),
        })
    }

    pub fn join(parents: Vec<Arc<Self>>) -> Arc<Self> {
        Self::hold(parents)
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum Recovery {
    Wait,
    Terminal,
    Resume(u32),
    Park(u32, &'static str),
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum RunPhase<Question, Replay> {
    NeedModel,
    NeedTool { call_id: String },
    ExecutingTool { call_id: String, replay: Replay },
    AwaitingAnswer { question: Box<Question> },
    Parked { reason: String },
    EnvironmentPaused { reason: String },
    Completed,
    Cancelled,
    Failed { reason: String },
}
impl<Question, Replay> RunPhase<Question, Replay> {
    pub fn resets_attempts_on(&self, next: &Self) -> bool {
        !matches!(next, Self::Parked { .. }) && self.step() != next.step()
    }

    // Dispatch and execution belong to the same recovery budget.
    fn step(&self) -> Result<&str, std::mem::Discriminant<Self>> {
        match self {
            Self::NeedTool { call_id } | Self::ExecutingTool { call_id, .. } => Ok(call_id),
            _ => Err(std::mem::discriminant(self)),
        }
    }

    fn waiting(&self) -> bool {
        matches!(self, Self::Parked { .. } | Self::AwaitingAnswer { .. })
    }

    pub fn active(&self) -> bool {
        !self.terminal() && !self.waiting()
    }

    pub fn recovery(&self, attempts: u32, interrupted: bool, manual: bool, limit: u32) -> Recovery {
        if self.waiting() {
            return Recovery::Wait;
        }
        if self.terminal() {
            return Recovery::Terminal;
        }
        let attempts = attempts.saturating_add(u32::from(interrupted));
        if manual || attempts < limit {
            Recovery::Resume(attempts)
        } else if limit == 0 {
            Recovery::Park(attempts, "automatic_recovery_disabled")
        } else {
            Recovery::Park(attempts, "crash_limit")
        }
    }

    pub fn terminal(&self) -> bool {
        matches!(
            self,
            Self::Completed
                | Self::Cancelled
                | Self::Failed { .. }
                | Self::EnvironmentPaused { .. }
        )
    }
}

/// Serialize turns locally before acquiring any cross-process lease.
pub struct ConversationLocks<Id>(Mutex<HashMap<Id, Arc<Mutex<()>>>>);

impl<Id> Default for ConversationLocks<Id> {
    fn default() -> Self {
        Self(Mutex::new(HashMap::new()))
    }
}

impl<Id: Clone + Eq + Hash> ConversationLocks<Id> {
    pub async fn lock(&self, id: &Id) -> OwnedMutexGuard<()> {
        let lock = self.0.lock().await.entry(id.clone()).or_default().clone();
        lock.lock_owned().await
    }

    pub async fn busy(&self, id: &Id) -> bool {
        self.0
            .lock()
            .await
            .get(id)
            .is_some_and(|lock| lock.try_lock().is_err())
    }
}

/// A stop signal wins even if a reply is ready on the same poll.
/// Errors from suspension or durable cancellation are not user stops.
pub async fn run_until_stop<T, E>(
    work: impl Future<Output = T>,
    stop: impl Future<Output = Result<(), E>>,
) -> Result<Option<T>, E> {
    tokio::select! {
        biased;
        stopped = stop => stopped.map(|()| None),
        reply = work => Ok(Some(reply)),
    }
}

mod checkpoint;
pub use checkpoint::{CheckpointStore, CommitGuard, Cursor, may_replay, persist, prepare_recovery};

/// Loop events, not durable commit acknowledgements. A dropped future may
/// mean suspension, cancellation or shutdown; only the host knows which.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lifecycle {
    Started,
    Completed,
    Failed,
    Dropped,
}

struct Observer<F: FnMut(Lifecycle)>(Option<F>);
impl<F: FnMut(Lifecycle)> Drop for Observer<F> {
    fn drop(&mut self) {
        if let Some(notify) = &mut self.0 {
            notify(Lifecycle::Dropped);
        }
    }
}

/// Run the classic driver. Compose with `run_until_stop` for biased cancellation.
/// The event sink must be nonblocking and must not panic, including on drop.
pub async fn run<H: agent_core::Host>(
    host: &mut H,
    mut notify: impl FnMut(Lifecycle),
) -> anyhow::Result<H::Answer> {
    notify(Lifecycle::Started);
    let mut observer = Observer(Some(notify));
    let result = agent_core::run(host).await;
    if let Some(mut notify) = observer.0.take() {
        notify(if result.is_ok() {
            Lifecycle::Completed
        } else {
            Lifecycle::Failed
        });
    }
    result
}
