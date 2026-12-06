use super::ToolOutput;
use super::exec_command::{LIVE_OUTPUT, LiveCapture, parse_command, run};
use crate::remote::supervisor::Supervisor;
use anyhow::{Context, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    sync::{
        Arc, LazyLock, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use tokio::{
    sync::{oneshot, watch},
    time::Instant,
};
use uuid::Uuid;

const WAIT_LIMIT: Duration = Duration::from_secs(10);
const RETENTION: Duration = Duration::from_secs(900);

tokio::task_local! { pub(crate) static CURRENT_EXEC_SCOPE: (String, String); }

pub struct ExecJobTool;

#[async_trait::async_trait]
impl super::Tool for ExecJobTool {
    fn name(&self) -> String {
        "exec_job".into()
    }

    fn description(&self) -> String {
        "Manage a background exec_command job on this execution target and in this conversation. Returns a snapshot of job status and bounded output. status returns immediately; wait and stop wait up to 10 seconds per call.".into()
    }

    fn parameters(&self) -> Value {
        json!({"type":"object","properties":{
            "job_id":{"type":"string"},
            "action":{"type":"string","enum":["status","wait","stop"]}
        },"required":["job_id","action"],"additionalProperties":false})
    }

    async fn execute(&self, args: Value) -> anyhow::Result<ToolOutput> {
        let scope = CURRENT_EXEC_SCOPE
            .try_with(Clone::clone)
            .context("Background commands require an active conversation")?;
        HOST_JOBS.manage(scope, args).await
    }
}

pub(crate) fn is_job_control(args: &Value) -> bool {
    ["job_id", "action"].iter().any(|key| !args[key].is_null())
}

pub(crate) fn is_job_call(args: &Value) -> bool {
    is_job_control(args)
        || (!args["background"].is_null() && args["background"].as_bool() != Some(false))
}

type Scope = (String, String);
type Completion = Option<(Instant, Value)>;

pub(crate) static HOST_JOBS: LazyLock<ExecJobs> = LazyLock::new(ExecJobs::default);

struct Job {
    scope: Scope,
    cancel: watch::Sender<bool>,
    completion: watch::Receiver<Completion>,
    capture: LiveCapture,
    launched: AtomicBool,
}

#[derive(Default)]
struct State {
    closed: bool,
    jobs: HashMap<Uuid, Arc<Job>>,
}

#[derive(Default)]
pub(crate) struct ExecJobs(Arc<Mutex<State>>);

#[derive(Default, Deserialize, Serialize)]
pub(crate) struct JobSnapshot {
    pub active: usize,
    pub updates: HashMap<Uuid, Value>,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Action {
    Status,
    Wait,
    Stop,
}

impl ExecJobs {
    pub(crate) fn request_stop(&self, session: &str, generation: Option<&str>, id: Uuid) -> bool {
        let state = self.0.lock().unwrap();
        let Some(job) = state.jobs.get(&id).filter(|job| {
            !state.closed
                && job.scope.0 == session
                && generation.is_none_or(|generation| job.scope.1 == generation)
                && job.launched.load(Ordering::Acquire)
                && job.completion.borrow().is_none()
                && job.completion.has_changed().is_ok()
        }) else {
            return false;
        };
        job.cancel.send_replace(true);
        true
    }

    pub(crate) fn snapshot(&self, session: &str, generation: Option<&str>) -> JobSnapshot {
        let state = self.0.lock().unwrap();
        let mut snapshot = JobSnapshot::default();
        for (&id, job) in &state.jobs {
            if job.scope.0 != session
                || generation.is_some_and(|generation| job.scope.1 != generation)
                || !job.launched.load(Ordering::Acquire)
            {
                continue;
            }
            let completion = job.completion.borrow();
            if let Some((_, result)) = completion.as_ref() {
                snapshot.updates.insert(id, result.clone());
            } else if job.completion.has_changed().is_err() {
                snapshot.updates.insert(
                    id,
                    json!({"status":"failed","error":"Background worker ended without a result"}),
                );
            } else {
                snapshot.active += usize::from(!state.closed);
                if *job.cancel.borrow() {
                    snapshot.updates.insert(id, json!({"status":"stopping"}));
                }
            }
        }
        snapshot
    }

    pub(crate) async fn manage(&self, scope: Scope, args: Value) -> anyhow::Result<ToolOutput> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Args {
            job_id: Uuid,
            action: Action,
        }
        let Args { job_id, action } = serde_json::from_value(args)?;
        self.control(&scope, job_id, action).await
    }

    pub(crate) async fn execute(
        &self,
        scope: Scope,
        mut args: Value,
        supervisor: Option<Arc<Supervisor>>,
    ) -> anyhow::Result<ToolOutput> {
        let fields = args
            .as_object_mut()
            .context("Expected shell arguments object")?;
        let job_id = fields.remove("job_id").unwrap_or(Value::Null);
        let action = fields.remove("action").unwrap_or(Value::Null);
        let background: Option<bool> =
            serde_json::from_value(fields.remove("background").unwrap_or(Value::Null))?;
        if !job_id.is_null() || !action.is_null() {
            ensure!(
                background != Some(true)
                    && fields.iter().all(|(key, value)| {
                        matches!(key.as_str(), "cmd" | "workdir" | "timeout_ms") && value.is_null()
                    }),
                "Job control cannot include command arguments"
            );
            let id: Uuid = serde_json::from_value(job_id).context("Valid job_id required")?;
            let action: Action = serde_json::from_value(action)
                .context("Job action must be status, wait or stop")?;
            return self.control(&scope, id, action).await;
        }
        ensure!(
            background == Some(true),
            "Use background=true to start a job"
        );
        let args = parse_command(args)?;
        ensure!(
            args.timeout_ms.unwrap_or(30_000) <= 3_600_000,
            "Background timeout must not exceed one hour"
        );
        let id = Uuid::new_v4();
        let (cancel, mut cancelled) = watch::channel(false);
        let (complete, completion) = watch::channel(None);
        let (started, launch) = oneshot::channel();
        let capture = LiveCapture::default();
        let job = Arc::new(Job {
            scope,
            cancel,
            completion,
            capture: capture.clone(),
            launched: AtomicBool::new(false),
        });
        {
            let mut state = self.0.lock().unwrap();
            ensure!(!state.closed, "Background command environment closed");
            Self::prune(&mut state);
            let active = state
                .jobs
                .values()
                .filter(|job| job.completion.borrow().is_none());
            ensure!(
                active.clone().count() < 16
                    && active.filter(|other| other.scope == job.scope).count() < 4,
                "Too many running background commands"
            );
            if state.jobs.len() >= 64 {
                if let Some(oldest) = state
                    .jobs
                    .iter()
                    .filter_map(|(id, job)| {
                        job.completion
                            .borrow()
                            .as_ref()
                            .map(|(finished, _)| (*finished, *id))
                    })
                    .min()
                    .map(|(_, id)| id)
                {
                    state.jobs.remove(&oldest);
                }
            }
            state.jobs.insert(id, job.clone());
        }
        let state = Arc::downgrade(&self.0);
        tokio::spawn(async move {
            let outcome = async {
                ensure!(!*cancelled.borrow(), "Background launch cancelled");
                let supervisor = match supervisor {
                    Some(supervisor) => supervisor,
                    None => tokio::task::spawn_blocking(Supervisor::spawn)
                        .await??
                        .into(),
                };
                ensure!(!*cancelled.borrow(), "Background launch cancelled");
                LIVE_OUTPUT
                    .scope(
                        capture,
                        run(
                            args,
                            Some(supervisor),
                            async {
                                let _ = cancelled.wait_for(|stop| *stop).await;
                            },
                            Some(started),
                        ),
                    )
                    .await
            }
            .await;
            let result = match outcome {
                Ok((mut output, stopped)) => {
                    output.output["status"] = json!(if stopped {
                        "stopped"
                    } else if output.output["timed_out"] == true {
                        "timed_out"
                    } else {
                        "exited"
                    });
                    output.output
                }
                Err(error) => json!({"status":"failed", "error":format!("{error:#}")}),
            };
            complete.send_replace(Some((Instant::now(), result)));
            drop(complete);
            tokio::time::sleep(RETENTION).await;
            if let Some(state) = state.upgrade() {
                state.lock().unwrap().jobs.remove(&id);
            }
        });
        // If a launch caller is cancelled before seeing the ID, do not orphan its command.
        let mut guard = CancelLaunch(Some(job.clone()));
        if tokio::time::timeout(WAIT_LIMIT, launch)
            .await
            .context("Background launch not confirmed; check effects before retrying")?
            .is_err()
        {
            let mut completion = job.completion.clone();
            let finished = completion
                .wait_for(Option::is_some)
                .await
                .context("Background worker ended before launch")?;
            let (_, result) = finished.as_ref().unwrap();
            anyhow::bail!(
                "{}",
                result["error"]
                    .as_str()
                    .unwrap_or("Background launch failed")
            );
        }
        job.launched.store(true, Ordering::Release);
        guard.0 = None;
        Ok(json!({"job_id":id,"status":"running"}).into())
    }

    async fn control(&self, scope: &Scope, id: Uuid, action: Action) -> anyhow::Result<ToolOutput> {
        let job = {
            let mut state = self.0.lock().unwrap();
            Self::prune(&mut state);
            state
                .jobs
                .get(&id)
                .filter(|job| &job.scope == scope)
                .cloned()
                .context("Background job not found in this conversation and execution target")?
        };
        let mut completion = job.completion.clone();
        if matches!(action, Action::Stop) {
            job.cancel.send_replace(true);
        }
        if !matches!(action, Action::Status) {
            let _ = tokio::time::timeout(WAIT_LIMIT, completion.wait_for(Option::is_some)).await;
        }
        let mut output = match completion.borrow().as_ref() {
            Some((_, output)) => output.clone(),
            None if completion.has_changed().is_err() => {
                json!({"status":"failed","error":"Background worker ended without a result"})
            }
            None => {
                let tail = job.capture.tail();
                json!({"status":if *job.cancel.borrow() { "stopping" } else { "running" }, "stdout":tail.stdout, "stderr":tail.stderr})
            }
        };
        output["job_id"] = json!(id);
        Ok(output.into())
    }

    fn prune(state: &mut State) {
        state.jobs.retain(|_, job| {
            let completion = job.completion.borrow();
            completion.as_ref().map_or_else(
                || job.completion.has_changed().is_ok(),
                |(finished, _)| finished.elapsed() < RETENTION,
            )
        });
    }

    pub(crate) fn close(&self) {
        let mut state = self.0.lock().unwrap();
        state.closed = true;
        for job in state.jobs.values() {
            job.cancel.send_replace(true);
        }
    }

    pub(crate) async fn wait_closed(&self) {
        let receivers: Vec<_> = self
            .0
            .lock()
            .unwrap()
            .jobs
            .values()
            .map(|job| job.completion.clone())
            .collect();
        let _ = tokio::time::timeout(WAIT_LIMIT, async {
            for mut receiver in receivers {
                let _ = receiver.wait_for(Option::is_some).await;
            }
        })
        .await;
    }
}

struct CancelLaunch(Option<Arc<Job>>);

impl Drop for CancelLaunch {
    fn drop(&mut self) {
        if let Some(job) = &self.0 {
            job.cancel.send_replace(true);
        }
    }
}
