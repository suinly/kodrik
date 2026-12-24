use super::{config::RemoteConfig, protocol::*, supervisor::Supervisor};
mod file_search;
use crate::agent::{
    session::SessionId,
    tools::exec_command::{LIVE_OUTPUT, LiveCapture, execute_until},
    tools::exec_jobs::{ExecJobs, is_job_call, is_job_control},
    tools::{ApplyPatchTool, ExecCommandTool, ExecJobTool, Tool, ToolOutput, ViewImageTool},
};
#[cfg(windows)]
use crate::platform::OpenOptions;
#[cfg(unix)]
use std::os::fd::{AsRawFd, FromRawFd};
// Keep base64 images within the 16 MiB remote transport frame.
pub(super) const LOCAL_IMAGE_BYTES: usize = 10 * 1024 * 1024;
use anyhow::{Context, ensure};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    io::Read,
    path::{Component, Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
};
use tokio::sync::{Notify, mpsc, oneshot, watch};
use uuid::Uuid;

const JOURNAL_BYTES: u64 = 256 * 1024 * 1024;
const DIRECTORY_PROMPT_LIMIT: std::time::Duration = std::time::Duration::from_secs(120);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum DirectoryDecision {
    Once,
    Always,
    Deny,
}

pub(crate) struct DirectoryRequest {
    pub(crate) path: PathBuf,
    pub(crate) reply: oneshot::Sender<DirectoryDecision>,
}

type CallId = (String, String);
struct Binding {
    device: Uuid,
    key: EnvironmentKey,
    session: SessionId,
}
struct State {
    binding: Option<Binding>,
    active: HashMap<CallId, watch::Sender<bool>>,
    db: Connection,
}
struct ActiveCall<'a> {
    environment: &'a LocalEnvironment,
    id: CallId,
}
impl Drop for ActiveCall<'_> {
    fn drop(&mut self) {
        if let Ok(mut state) = self.environment.state.lock() {
            state.active.remove(&self.id);
        }
        self.environment.finished.notify_waiters();
    }
}
pub(crate) struct LocalEnvironment {
    root: PathBuf,
    config: RemoteConfig,
    directory_requests: std::sync::OnceLock<mpsc::Sender<DirectoryRequest>>,
    skill_directories: Vec<PathBuf>,
    server: String,
    manifest: EnvironmentManifest,
    tools: HashMap<String, Arc<dyn Tool>>,
    supervisor: Arc<Supervisor>,
    exec_jobs: ExecJobs,
    state: Mutex<State>,
    closed: AtomicBool,
    finished: Notify,
    connections: Mutex<Vec<rmcp::service::RunningServiceCancellationToken>>,
}

pub(crate) fn skill_catalog() -> anyhow::Result<Vec<SkillDescriptor>> {
    let (space, shared) = skill_locations()?;
    collect_skills(&space, shared.as_deref(), None)
}

fn skill_locations() -> anyhow::Result<(PathBuf, Option<PathBuf>)> {
    let data = crate::config::data_dir()?;
    #[derive(serde::Deserialize)]
    struct OwnerSection {
        owner: Option<crate::config::OwnerConfig>,
    }
    let space = super::config::read_source(&data.join("config.toml"))?
        .map(|source| toml::from_str::<OwnerSection>(&source))
        .transpose()
        .map_err(|_| anyhow::anyhow!("Invalid owner configuration"))?
        .and_then(|section| section.owner)
        .map_or_else(
            || data.clone(),
            |owner| crate::spaces::personal(&data, owner.user_id.get()),
        );
    Ok((
        space.join("skills"),
        crate::agent::skills::shared_directory(std::env::home_dir()),
    ))
}

fn collect_skills(
    space: &Path,
    shared: Option<&Path>,
    selected: Option<&[String]>,
) -> anyhow::Result<Vec<SkillDescriptor>> {
    use crate::agent::skills;
    if selected.is_some_and(<[String]>::is_empty) {
        return Ok(Vec::new());
    }
    let _lock = skills::install_for_catalog(space)?;
    let mut catalog = std::collections::BTreeMap::new();
    for directory in skills::catalog_roots(space, shared) {
        let is_shared = shared == Some(directory.as_path()) && directory != space;
        let root = match directory.canonicalize() {
            Ok(root) => root,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(error) if is_shared => {
                log::warn!(
                    "Skipping shared skills at {}: {error:#}",
                    directory.display()
                );
                continue;
            }
            Err(error) => return Err(error.into()),
        };
        let names = match selected {
            Some(names) => names.to_vec(),
            None => match std::fs::read_dir(&root) {
                Ok(entries) => entries
                    .filter_map(|entry| entry.ok()?.file_name().into_string().ok())
                    .collect(),
                Err(error) if is_shared => {
                    log::warn!(
                        "Skipping shared skills at {}: {error:#}",
                        directory.display()
                    );
                    continue;
                }
                Err(error) => return Err(error.into()),
            },
        };
        for name in names {
            if skills::validate_name(&name).is_err() {
                continue;
            }
            let path = root.join(&name).join("SKILL.md");
            let skill = (|| -> anyhow::Result<_> {
                let bytes = read_scoped(std::slice::from_ref(&root), &path, 1024 * 1024)?;
                let metadata = skills::metadata(&path, std::str::from_utf8(&bytes)?)?;
                Ok(SkillDescriptor {
                    id: name.clone(),
                    name: name.clone(),
                    description: metadata["description"].as_str().unwrap().into(),
                    path: path.to_str().context("Non-UTF8 skill path")?.into(),
                    content_hash: hash_bytes(&bytes),
                })
            })();
            match skill {
                Ok(skill) => {
                    catalog.insert(name, skill);
                }
                Err(error)
                    if error
                        .downcast_ref::<std::io::Error>()
                        .is_some_and(|e| e.kind() == std::io::ErrorKind::NotFound) => {}
                Err(error) => log::warn!("Skipping remote skill {}: {error:#}", path.display()),
            }
        }
    }
    Ok(catalog.into_values().collect())
}

impl LocalEnvironment {
    pub(crate) async fn open(config: &RemoteConfig, root: &Path) -> anyhow::Result<Arc<Self>> {
        let skills = if config.skills.is_empty() {
            Vec::new()
        } else {
            let (space, shared) = skill_locations()?;
            collect_skills(&space, shared.as_deref(), Some(&config.skills))?
        };
        Self::open_with_catalog(config, root, skills).await
    }

    #[cfg(test)]
    pub(crate) async fn open_with_skills(
        config: &RemoteConfig,
        root: &Path,
        space: &Path,
        shared: Option<&Path>,
    ) -> anyhow::Result<Arc<Self>> {
        let skills = collect_skills(space, shared, Some(&config.skills))?;
        Self::open_with_catalog(config, root, skills).await
    }

    async fn open_with_catalog(
        config: &RemoteConfig,
        root: &Path,
        skills: Vec<SkillDescriptor>,
    ) -> anyhow::Result<Arc<Self>> {
        let root = root.canonicalize()?;
        ensure!(root.is_dir(), "Project root is not a directory");
        let mut tools: HashMap<String, Arc<dyn Tool>> = HashMap::new();
        let mut connections = Vec::new();
        let mut warnings = Vec::new();
        tools.insert("apply_patch".into(), Arc::new(ApplyPatchTool));
        tools.insert("view_image".into(), Arc::new(ViewImageTool));
        if config.allow_shell {
            tools.insert("exec_command".into(), Arc::new(ExecCommandTool));
            tools.insert("exec_job".into(), Arc::new(ExecJobTool));
        }
        for (name, server) in &config.mcp {
            let profile = match server {
                crate::config::McpServerConfig::Http { oauth: Some(_), .. } => {
                    Some(config.oauth_profile()?)
                }
                _ => None,
            };
            match crate::agent::tools::mcp::connect_scoped(
                &HashMap::from([(name.clone(), server.clone())]),
                &mut connections,
                profile.as_deref(),
            )
            .await
            {
                Ok(connected) => {
                    for tool in connected {
                        if tool.name() != "mcp_search" {
                            ensure!(
                                tools.insert(tool.name(), tool).is_none(),
                                "Duplicate local tool"
                            );
                        }
                    }
                }
                Err(_) if config.optional_mcp.contains(name) => {
                    warnings.push(format!("Optional MCP {name} unavailable"));
                }
                Err(error) => return Err(error),
            }
        }
        let mut descriptors: Vec<_> = tools
            .iter()
            .map(|(name, tool)| ToolDescriptor {
                id: name.clone(),
                kind: match name.as_str() {
                    "exec_command" | "exec_job" => ToolKind::Exec,
                    "apply_patch" => ToolKind::Patch,
                    "view_image" => ToolKind::Image,
                    _ => ToolKind::Mcp,
                },
                description: if name == "view_image" {
                    format!(
                        "{} Absolute paths may point outside the project on this device; relative paths start at the project root.",
                        tool.description().replace("20 MiB", "10 MiB (remote transport limit)")
                    )
                } else {
                    tool.description()
                },
                parameters: tool.parameters(),
                deferred: tool.deferred(),
            })
            .collect();
        descriptors.push(ToolDescriptor {id:"read_file".into(),kind:ToolKind::ReadFile,description:"Read a UTF-8 file inside the selected project or skill roots, at most 1 MiB. Optional start_line/end_line are inclusive and one-based. Set save_attachment only to persist a specifically requested text output on the server.".into(),parameters:json!({"type":"object","properties":{"path":{"type":"string"},"save_attachment":{"type":"boolean"},"start_line":{"type":"integer","minimum":1},"end_line":{"type":"integer","minimum":1}},"required":["path"],"additionalProperties":false}),deferred:false});
        descriptors.push(file_search::descriptor());
        descriptors.sort_by(|a, b| a.id.cmp(&b.id));
        let skill_directories = skills
            .iter()
            .map(|skill| Path::new(&skill.path).parent().unwrap().to_path_buf())
            .collect();
        for name in &config.skills {
            if !skills.iter().any(|skill| &skill.name == name) {
                warnings.push(format!("Selected local skill {name} unavailable"));
            }
        }
        let instructions = root.join("AGENTS.md");
        let project_instructions = if instructions.exists() {
            let bytes = read_scoped(std::slice::from_ref(&root), &instructions, 64 * 1024)?;
            Some(ProjectInstructions {
                path: instructions
                    .to_str()
                    .context("Non-UTF8 instructions path")?
                    .into(),
                content: String::from_utf8(bytes.clone())?,
                content_hash: hash_bytes(&bytes),
            })
        } else {
            None
        };
        let manifest = EnvironmentManifest {
            label: config.label.clone(),
            project_root: root.to_str().context("Non-UTF8 project root")?.into(),
            tools: descriptors,
            skills,
            project_instructions,
            warnings,
        };
        validate_manifest(&manifest)?;
        #[cfg(not(test))]
        let directory = crate::config::data_dir()?.join("remote");
        #[cfg(test)]
        let directory = config
            .credential_file
            .parent()
            .context("Credential parent missing")?
            .join("receipts");
        let db = open_journal(&directory)?;
        Ok(Arc::new(Self {
            root,
            config: config.clone(),
            directory_requests: std::sync::OnceLock::new(),
            skill_directories,
            server: config.server.to_string(),
            manifest,
            tools,
            supervisor: Arc::new(Supervisor::spawn()?),
            exec_jobs: ExecJobs::default(),
            state: Mutex::new(State {
                binding: None,
                active: HashMap::new(),
                db,
            }),
            closed: AtomicBool::new(false),
            finished: Notify::new(),
            connections: Mutex::new(connections),
        }))
    }

    pub(crate) fn manifest(&self) -> anyhow::Result<EnvironmentManifest> {
        Ok(self.manifest.clone())
    }

    pub(crate) fn background_jobs(
        &self,
        session: &SessionId,
    ) -> crate::agent::tools::exec_jobs::JobSnapshot {
        self.exec_jobs.snapshot(session.as_str(), None)
    }

    pub(crate) fn stop_background_job(&self, session: &SessionId, id: uuid::Uuid) -> bool {
        self.exec_jobs.request_stop(session.as_str(), None, id)
    }

    pub(crate) fn set_directory_requests(&self, sender: mpsc::Sender<DirectoryRequest>) {
        let _ = self.directory_requests.set(sender);
    }

    pub(crate) async fn attach(
        &self,
        device: Uuid,
        key: EnvironmentKey,
        session: SessionId,
    ) -> anyhow::Result<()> {
        let mut state = self
            .state
            .lock()
            .map_err(|_| anyhow::anyhow!("Local state poisoned"))?;
        ensure!(
            !self.closed.load(Ordering::SeqCst) && state.binding.is_none(),
            "Local environment already bound or closed"
        );
        state.binding = Some(Binding {
            device,
            key,
            session,
        });
        Ok(())
    }

    pub(crate) async fn execute(
        self: &Arc<Self>,
        call: Invocation,
    ) -> anyhow::Result<OperationReceipt> {
        self.execute_with_preview(call, None).await
    }

    pub(super) async fn execute_with_preview(
        self: &Arc<Self>,
        call: Invocation,
        capture: Option<LiveCapture>,
    ) -> anyhow::Result<OperationReceipt> {
        if matches!(
            call.tool_id.as_str(),
            "apply_patch" | "exec_command" | "exec_job"
        ) {
            // The admitted operation owns cleanup even if its transport task is dropped.
            // Task locals do not cross spawn: pass the capture to this job explicitly.
            let environment = self.clone();
            tokio::spawn(async move { environment.execute_inner(call, capture).await }).await?
        } else {
            self.execute_inner(call, None).await
        }
    }

    fn validate_catalog(&self) -> anyhow::Result<()> {
        for (skill, directory) in self.manifest.skills.iter().zip(&self.skill_directories) {
            let bytes = read_scoped(
                std::slice::from_ref(&directory.parent().unwrap().to_path_buf()),
                Path::new(&skill.path),
                1024 * 1024,
            )?;
            ensure!(
                hash_bytes(&bytes) == skill.content_hash,
                "Local skill changed; explicitly refresh the environment"
            );
        }
        if let Some(project) = &self.manifest.project_instructions {
            let bytes = read_scoped(
                std::slice::from_ref(&self.root),
                Path::new(&project.path),
                64 * 1024,
            )?;
            ensure!(
                hash_bytes(&bytes) == project.content_hash,
                "Local instructions changed; explicitly refresh the environment"
            );
        }
        Ok(())
    }

    async fn execute_inner(
        self: &Arc<Self>,
        call: Invocation,
        capture: Option<LiveCapture>,
    ) -> anyhow::Result<OperationReceipt> {
        encode_frame(&ServerFrame::Invoke {
            invocation: call.clone(),
        })?;
        let arguments = self.validate_arguments(&call)?;
        let mut catalog_validated =
            self.manifest.skills.is_empty() && self.manifest.project_instructions.is_none();
        let (device, mut cancel, saved) = loop {
            let admitted = {
                let mut state = self
                    .state
                    .lock()
                    .map_err(|_| anyhow::anyhow!("Local state poisoned"))?;
                ensure!(
                    !self.closed.load(Ordering::SeqCst),
                    "Local environment closed"
                );
                let binding = state
                    .binding
                    .as_ref()
                    .context("Local environment is not attached")?;
                ensure!(
                    binding.key == call.environment && binding.session == call.session_id,
                    "Stale local generation or session"
                );
                ensure!(call.deadline > chrono::Utc::now(), "Invocation expired");
                let device = binding.device.to_string();
                ensure!(state.active.len() < 4, "Too many local operations");
                let transaction = state
                    .db
                    .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
                let old: Option<(String, Vec<u8>)> = transaction
                .query_row(
                    "SELECT device,payload FROM receipts WHERE server=?1 AND run=?2 AND call=?3",
                    params![self.server, call.run_id, call.call_id],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()?;
                if let Some((owner, bytes)) = old {
                    ensure!(
                        owner == device,
                        "Local credential changed for existing call"
                    );
                    let mut saved: OperationReceipt = serde_json::from_slice(&bytes)?;
                    ensure!(
                        serde_json::to_value(&saved.invocation)? == serde_json::to_value(&call)?
                            && saved.arguments_hash == arguments_hash(&call.arguments)?,
                        "Local call identity changed"
                    );
                    if matches!(
                        saved.state,
                        OperationState::Accepted | OperationState::Running
                    ) {
                        saved.state = OperationState::Unknown;
                    }
                    return Ok(saved);
                }
                // Recheck admission after validating files outside the lock and transaction.
                if !catalog_validated {
                    None
                } else {
                    let used: i64 = transaction.query_row(
                        "SELECT coalesce(sum(length(payload)+reserved),0) FROM receipts",
                        [],
                        |r| r.get(0),
                    )?;
                    ensure!(
                        (used as u64 + MAX_OUTPUT_BYTES as u64 + MAX_FRAME_BYTES as u64)
                            < JOURNAL_BYTES,
                        "Local receipt quota exhausted"
                    );
                    let saved = OperationReceipt {
                        invocation: call.clone(),
                        arguments_hash: arguments_hash(&call.arguments)?,
                        state: OperationState::Accepted,
                        result: None,
                    };
                    transaction.execute(
                        "INSERT INTO receipts VALUES(?1,?2,?3,?4,?5,?6,NULL)",
                        params![
                            self.server,
                            device,
                            call.run_id,
                            call.call_id,
                            serde_json::to_vec(&saved)?,
                            MAX_OUTPUT_BYTES as i64
                        ],
                    )?;
                    transaction.commit()?;
                    let (sender, receiver) = watch::channel(false);
                    state
                        .active
                        .insert((call.run_id.clone(), call.call_id.clone()), sender);
                    Some((device, receiver, saved))
                }
            };
            if let Some(admitted) = admitted {
                break admitted;
            }
            let environment = self.clone();
            tokio::task::spawn_blocking(move || environment.validate_catalog()).await??;
            catalog_validated = true;
        };
        let _active = ActiveCall {
            environment: self,
            id: (call.run_id.clone(), call.call_id.clone()),
        };
        #[cfg(test)]
        crate::agent::durable_fixture::boundary("local_accepted")?;
        let timeout = (call.deadline - chrono::Utc::now())
            .to_std()
            .unwrap_or_default();
        let (result, stopped) = if call.tool_id == "apply_patch" {
            (
                self.execute_patch(arguments, &mut cancel, timeout).await,
                false,
            )
        } else if call.tool_id == "exec_job"
            || (call.tool_id == "exec_command" && is_job_call(&arguments))
        {
            let scope = (
                call.session_id.as_str().to_owned(),
                call.environment.generation.to_string(),
            );
            tokio::select! {
                biased;
                _ = cancel.wait_for(|stop| *stop) => (Ok(json!({"interrupted":true}).into()), true),
                _ = tokio::time::sleep(timeout) => (Ok(json!({"interrupted":true}).into()), true),
                result = async {
                    if call.tool_id == "exec_job" { self.exec_jobs.manage(scope, arguments).await }
                    else { self.exec_jobs.execute(scope, arguments, Some(self.supervisor.clone())).await }
                } => (result, false),
            }
        } else if call.tool_id == "exec_command" {
            let mut stopped = false;
            let stop = async {
                tokio::select! {
                    _ = cancel.wait_for(|stop| *stop) => {},
                    _ = tokio::time::sleep(timeout) => {},
                }
                stopped = true;
            };
            let execution = execute_until(arguments, Some(self.supervisor.clone()), stop);
            let result = if let Some(capture) = capture {
                LIVE_OUTPUT.scope(capture, execution).await
            } else {
                execution.await
            };
            match result {
                Ok((output, stopped)) => (Ok(output), stopped),
                Err(error) => (Err(error), stopped),
            }
        } else {
            let search_cancel = cancel.clone();
            let execution = async {
                match call.tool_id.as_str() {
                    "view_image" => {
                        ViewImageTool::execute_with_limit(arguments, LOCAL_IMAGE_BYTES).await
                    }
                    "read_file" => {
                        let path =
                            PathBuf::from(arguments["path"].as_str().context("Path required")?);
                        let bytes = self.read_text_file(&call.environment, &path).await?;
                        let text = String::from_utf8(bytes)?;
                        let text = file_search::select_lines(&text, &arguments);
                        Ok(json!({"path":path,"text":text,"attachment_requested":arguments.get("save_attachment").and_then(Value::as_bool).unwrap_or(false)}).into())
                    }
                    "search_files" => {
                        let root = self.root.clone();
                        let args = file_search::SearchArgs::parse(arguments)?;
                        Ok(tokio::task::spawn_blocking(move || {
                            args.execute(&root, || {
                                *search_cancel.borrow() || chrono::Utc::now() >= call.deadline
                            })
                        })
                        .await??
                        .into())
                    }
                    _ => {
                        self.tools
                            .get(&call.tool_id)
                            .context("Unknown local tool")?
                            .execute(arguments)
                            .await
                    }
                }
            };
            tokio::select! {
                result = execution => (result,false),
                _ = cancel.wait_for(|stop|*stop) => (Ok(json!({"interrupted":true,"effects":"unknown"}).into()),true),
                _ = tokio::time::sleep(timeout) => (Ok(json!({"interrupted":true,"reason":"deadline","effects":"unknown"}).into()),true),
            }
        };
        let mut saved = saved;
        #[cfg(test)]
        crate::agent::durable_fixture::boundary("local_effect")?;
        saved.state = if stopped {
            OperationState::Unknown
        } else {
            OperationState::Completed
        };
        let result = result.unwrap_or_else(|error| json!({"error":format!("{error:#}")}).into());
        saved.result = if stopped {
            None
        } else {
            Some(if serde_json::to_vec(&result)?.len() <= MAX_OUTPUT_BYTES {
                result
            } else {
                json!({"error":"Local output exceeds 16 MiB"}).into()
            })
        };
        let mut state = self
            .state
            .lock()
            .map_err(|_| anyhow::anyhow!("Local state poisoned"))?;
        let persisted = state.db.execute("UPDATE receipts SET payload=?5,reserved=0 WHERE server=?1 AND device=?2 AND run=?3 AND call=?4",params![self.server,device,call.run_id,call.call_id,serde_json::to_vec(&saved)?]);
        state.active.remove(&(call.run_id, call.call_id));
        self.finished.notify_waiters();
        persisted?;
        Ok(saved)
    }

    async fn execute_patch(
        &self,
        arguments: Value,
        cancel: &mut watch::Receiver<bool>,
        timeout: std::time::Duration,
    ) -> anyhow::Result<ToolOutput> {
        use crate::agent::tools::apply_patch::{ApplyPatchArgs, execute_at_root};
        let args: ApplyPatchArgs = serde_json::from_value(arguments)?;
        let workdir = Path::new(args.workdir.as_deref().context("Patch workdir missing")?);
        let root = workdir
            .canonicalize()
            .context("Cannot resolve patch workdir")?;
        ensure!(root.is_dir(), "Patch workdir must be a directory");
        let expires = tokio::time::Instant::now() + timeout;
        let environment = self;
        let still_active = move |cancel: &watch::Receiver<bool>| {
            ensure!(
                !*cancel.borrow()
                    && !environment.closed.load(Ordering::SeqCst)
                    && tokio::time::Instant::now() < expires,
                "Patch cancelled or expired before writing"
            );
            Ok::<_, anyhow::Error>(())
        };
        if !root.starts_with(&self.root) && !self.config.directory_authorized(&self.root, &root)? {
            still_active(cancel)?;
            let (reply, decision) = oneshot::channel();
            self.directory_requests
                .get()
                .context("Patch outside the selected project requires approval in the local TUI")?
                .try_send(DirectoryRequest {
                    path: root.clone(),
                    reply,
                })
                .map_err(|_| {
                    anyhow::anyhow!("Local TUI cannot accept a directory approval request")
                })?;
            let wait = DIRECTORY_PROMPT_LIMIT
                .min(timeout.saturating_sub(std::time::Duration::from_secs(2)));
            let decision = tokio::select! {
                biased;
                _ = cancel.wait_for(|stop| *stop) => anyhow::bail!("Directory approval cancelled"),
                _ = tokio::time::sleep(wait) => anyhow::bail!("Directory approval expired"),
                result = decision => result.context("Directory approval dismissed")?,
            };
            still_active(cancel)?;
            match decision {
                DirectoryDecision::Deny => {
                    anyhow::bail!("Directory access denied in the local TUI")
                }
                DirectoryDecision::Once => {}
                DirectoryDecision::Always => self.config.authorize_directory(&self.root, &root)?,
            }
        }
        still_active(cancel)?;
        let protected = [
            crate::config::data_dir()?.join("mcp-oauth"),
            self.config.directory_grant_store()?,
            std::path::absolute(&self.config.credential_file)?,
            std::path::absolute(self.config.credential_file.with_extension("grant"))?,
        ]
        .map(|path| canonical_existing_prefix(&path));
        let [oauth, store, credential, grant] = protected;
        let protected = [store?, credential?, grant?, oauth?];
        let legacy = &protected[2];
        let scoped_grant_prefix = format!(
            "{}-",
            legacy
                .file_name()
                .context("Invalid grant filename")?
                .to_string_lossy()
                .to_lowercase()
        );
        let grant_parent = legacy
            .parent()
            .context("Invalid grant directory")?
            .to_path_buf();
        let cancel = cancel.clone();
        // After writing starts, wait for its result; cancellation cannot undo a patch.
        execute_at_root(
            root,
            args.patch,
            move |path| {
                ensure!(
                    !protected.iter().any(|entry| {
                        path.components().zip(entry.components()).all(|(a, b)| {
                            a.as_os_str().to_string_lossy().to_lowercase()
                                == b.as_os_str().to_string_lossy().to_lowercase()
                        })
                    }) && !path.ancestors().any(|entry| {
                        entry.parent().is_some_and(|parent| {
                            parent.to_string_lossy().to_lowercase()
                                == grant_parent.to_string_lossy().to_lowercase()
                        }) && entry.file_name().is_some_and(|name| {
                            name.to_string_lossy()
                                .to_lowercase()
                                .starts_with(&scoped_grant_prefix)
                        })
                    }),
                    "Cannot patch local credential or permission storage"
                );
                Ok(())
            },
            move || {
                ensure!(
                    !*cancel.borrow() && tokio::time::Instant::now() < expires,
                    "Patch cancelled or expired before writing"
                );
                Ok(())
            },
        )
        .await
    }

    fn validate_arguments(&self, call: &Invocation) -> anyhow::Result<Value> {
        ensure!(
            self.manifest.tools.iter().any(|t| t.id == call.tool_id),
            "Local tool not allowed"
        );
        let mut args = call.arguments.clone();
        ensure!(args.is_object(), "Tool arguments must be an object");
        if call.tool_id == "apply_patch"
            || (call.tool_id == "exec_command" && !is_job_control(&args))
        {
            let path = args
                .get("workdir")
                .and_then(Value::as_str)
                .map(PathBuf::from)
                .unwrap_or_else(|| self.root.clone());
            let path = if path.is_absolute() {
                path
            } else {
                self.root.join(path)
            };
            // Shell already has process-wide access. Patch scope is checked after admission.
            args["workdir"] = json!(path);
        } else if matches!(call.tool_id.as_str(), "read_file" | "view_image") {
            ensure!(
                args.as_object().unwrap().keys().all(|key| key == "path"
                    || (call.tool_id == "read_file"
                        && matches!(key.as_str(), "save_attachment" | "start_line" | "end_line")))
                    && args.get("save_attachment").is_none_or(Value::is_boolean),
                "Invalid file arguments"
            );
            file_search::validate_lines(&args)?;
            let path = PathBuf::from(args["path"].as_str().context("Path required")?);
            args["path"] = json!(if path.is_absolute() {
                path
            } else {
                self.root.join(path)
            });
        } else if call.tool_id == "search_files" {
            file_search::SearchArgs::parse(args.clone())?;
        }
        Ok(args)
    }

    // Private to this executor: called only after durable scoped ReadFile admission.
    async fn read_text_file(&self, key: &EnvironmentKey, path: &Path) -> anyhow::Result<Vec<u8>> {
        {
            let state = self
                .state
                .lock()
                .map_err(|_| anyhow::anyhow!("Local state poisoned"))?;
            ensure!(
                !self.closed.load(Ordering::SeqCst)
                    && state
                        .binding
                        .as_ref()
                        .is_some_and(|binding| binding.key == *key),
                "Environment unavailable"
            );
        }
        let path = PathBuf::from(path);
        let root = if path.starts_with(&self.root) {
            self.root.clone()
        } else {
            self.skill_directories
                .iter()
                .find(|dir| path.starts_with(dir))
                .and_then(|dir| dir.parent())
                .context("Path outside selected roots")?
                .to_path_buf()
        };
        tokio::task::spawn_blocking(move || read_scoped(&[root], &path, 1024 * 1024)).await?
    }

    pub(crate) async fn cancel(&self, run: &str, call: &str) -> anyhow::Result<()> {
        let state = self
            .state
            .lock()
            .map_err(|_| anyhow::anyhow!("Local state poisoned"))?;
        if let Some(cancel) = state.active.get(&(run.into(), call.into())) {
            cancel.send_replace(true);
        }
        Ok(())
    }

    pub(crate) async fn acknowledge(&self, call: Invocation) -> anyhow::Result<()> {
        let state = self
            .state
            .lock()
            .map_err(|_| anyhow::anyhow!("Local state poisoned"))?;
        let binding = state.binding.as_ref().context("No local binding")?;
        ensure!(binding.session == call.session_id, "Stale ACK");
        let bytes: Vec<u8> = state.db.query_row(
            "SELECT payload FROM receipts WHERE server=?1 AND device=?2 AND run=?3 AND call=?4",
            params![
                self.server,
                binding.device.to_string(),
                call.run_id,
                call.call_id
            ],
            |r| r.get(0),
        )?;
        let saved: OperationReceipt = serde_json::from_slice(&bytes)?;
        ensure!(
            serde_json::to_value(&saved.invocation)? == serde_json::to_value(&call)?
                && saved.arguments_hash == arguments_hash(&call.arguments)?,
            "Changed receipt ACK"
        );
        state.db.execute("UPDATE receipts SET acknowledged=?5 WHERE server=?1 AND device=?2 AND run=?3 AND call=?4 AND json_extract(payload,'$.state') IN ('completed','stopped','rejected','unknown')",params![self.server,binding.device.to_string(),call.run_id,call.call_id,chrono::Utc::now().timestamp()])?;
        Ok(())
    }

    pub(crate) fn pending_receipts(&self) -> anyhow::Result<Vec<OperationReceipt>> {
        let state = self
            .state
            .lock()
            .map_err(|_| anyhow::anyhow!("Local state poisoned"))?;
        let binding = state.binding.as_ref().context("No local binding")?;
        let rows=state.db.prepare("SELECT payload FROM receipts WHERE server=?1 AND device=?2 AND acknowledged IS NULL AND json_extract(payload,'$.invocation.session_id')=?3 AND json_extract(payload,'$.invocation.environment.generation')<>?4 ORDER BY run,call LIMIT 4")?.query_map(params![self.server,binding.device.to_string(),binding.session.as_str(),binding.key.generation.to_string()],|row|row.get::<_,Vec<u8>>(0))?.collect::<Result<Vec<_>,_>>()?;
        rows.into_iter().map(|bytes| {
            let mut receipt:OperationReceipt=serde_json::from_slice(&bytes)?;
            if matches!(receipt.state,OperationState::Accepted|OperationState::Running) {
                receipt.state=OperationState::Unknown;
                receipt.result=None;
                state.db.execute("UPDATE receipts SET payload=?5,reserved=0 WHERE server=?1 AND device=?2 AND run=?3 AND call=?4",params![self.server,binding.device.to_string(),receipt.invocation.run_id,receipt.invocation.call_id,serde_json::to_vec(&receipt)?])?;
            }
            Ok(receipt)
        }).collect()
    }

    pub(crate) fn admission_open(&self) -> bool {
        !self.closed.load(Ordering::SeqCst)
    }

    pub(crate) fn stop_admission(&self) -> anyhow::Result<()> {
        self.closed.store(true, Ordering::SeqCst);
        self.exec_jobs.close();
        for connection in self
            .connections
            .lock()
            .map_err(|_| anyhow::anyhow!("Local connections poisoned"))?
            .drain(..)
        {
            connection.cancel();
        }
        {
            let state = self
                .state
                .lock()
                .map_err(|_| anyhow::anyhow!("Local state poisoned"))?;
            for cancel in state.active.values() {
                cancel.send_replace(true);
            }
        }
        Ok(())
    }

    pub(crate) async fn close(&self) -> anyhow::Result<()> {
        self.stop_admission()?;
        loop {
            let finished = self.finished.notified();
            tokio::pin!(finished);
            finished.as_mut().enable();
            if self
                .state
                .lock()
                .map_err(|_| anyhow::anyhow!("Local state poisoned"))?
                .active
                .is_empty()
            {
                break;
            }
            finished.await;
        }
        self.exec_jobs.wait_closed().await;
        let supervisor = self.supervisor.clone();
        tokio::task::spawn_blocking(move || supervisor.stop_all()).await??;
        Ok(())
    }
}

fn canonical_existing_prefix(path: &Path) -> anyhow::Result<PathBuf> {
    match path.canonicalize() {
        Ok(path) => Ok(path),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            let parent = path.parent().context("Protected path has no parent")?;
            Ok(canonical_existing_prefix(parent)?
                .join(path.file_name().context("Invalid protected path")?))
        }
        Err(error) => Err(error.into()),
    }
}

fn hash_bytes(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    format!("{:x}", Sha256::digest(bytes))
}

fn open_journal(directory: &Path) -> anyhow::Result<Connection> {
    crate::platform::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(directory)?;
    ensure!(
        std::fs::symlink_metadata(directory)?.is_dir(),
        "Receipt directory cannot be a symlink"
    );
    crate::platform::set_private(directory, 0o700)?;
    let directory = directory.canonicalize()?;
    let path = directory.join("receipts.sqlite3");
    let marker = directory.join("journal-created");
    let mut marker_file = crate::platform::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .no_follow()
        .open(&marker)?;
    marker_file.lock()?;
    let mut identity = String::new();
    marker_file
        .by_ref()
        .take(128)
        .read_to_string(&mut identity)?;
    ensure!(
        identity.is_empty() || path.try_exists()?,
        "Local receipt journal was lost; reconcile unknown operations before resetting the remote receipt directory"
    );
    let file = crate::platform::OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .mode(0o600)
        .no_follow()
        .open(&path)?;
    ensure!(file.metadata()?.is_file(), "Receipt journal must be a file");
    crate::platform::set_file_private(&file, 0o600)?;
    let db = Connection::open_with_flags(
        &path,
        rusqlite::OpenFlags::default() | rusqlite::OpenFlags::SQLITE_OPEN_NOFOLLOW,
    )?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let current = std::fs::symlink_metadata(&path)?;
        ensure!(
            current.is_file()
                && current.ino() == file.metadata()?.ino()
                && current.dev() == file.metadata()?.dev(),
            "Receipt journal replaced during open"
        );
    }
    db.busy_timeout(std::time::Duration::from_secs(5))?;
    db.pragma_update(None, "synchronous", "FULL")?;
    if !identity.is_empty() {
        let saved: String =
            db.query_row("SELECT identity FROM journal_identity", [], |r| r.get(0))?;
        ensure!(
            saved == identity,
            "Receipt journal identity changed; outcomes unknown"
        );
    } else {
        identity = Uuid::new_v4().to_string();
        db.execute_batch("CREATE TABLE journal_identity(identity TEXT NOT NULL)")?;
        db.execute("INSERT INTO journal_identity VALUES(?1)", [&identity])?;
        use std::io::Write;
        marker_file.write_all(identity.as_bytes())?;
        marker_file.sync_all()?;
        crate::platform::sync_directory(&directory)?;
    }
    let page_size: i64 = db.pragma_query_value(None, "page_size", |r| r.get(0))?;
    db.pragma_update(None, "max_page_count", JOURNAL_BYTES as i64 / page_size)?;
    db.execute_batch("CREATE TABLE IF NOT EXISTS receipts(server TEXT NOT NULL,device TEXT NOT NULL,run TEXT NOT NULL,call TEXT NOT NULL,payload BLOB NOT NULL,reserved INTEGER NOT NULL,acknowledged INTEGER,PRIMARY KEY(server,device,run,call));")?;
    db.execute(
        "DELETE FROM receipts WHERE acknowledged IS NOT NULL AND acknowledged < ?1",
        [chrono::Utc::now().timestamp() - 7 * 24 * 3600],
    )?;
    Ok(db)
}

#[cfg(unix)]
pub(crate) fn read_scoped(roots: &[PathBuf], path: &Path, limit: usize) -> anyhow::Result<Vec<u8>> {
    let root = roots
        .iter()
        .find(|root| path.starts_with(root))
        .context("Path outside selected roots")?;
    ensure!(
        !path.components().any(|c| c
            .as_os_str()
            .to_string_lossy()
            .eq_ignore_ascii_case("mcp-oauth")),
        "Cannot read MCP OAuth credentials"
    );
    let relative = path.strip_prefix(root)?;
    ensure!(
        relative
            .components()
            .all(|c| matches!(c, Component::Normal(_))),
        "Path traversal rejected"
    );
    read_bounded(open_scoped_unix(root, relative, false)?, limit)
}

#[cfg(unix)]
fn open_scoped_unix(
    root: &Path,
    relative: &Path,
    directory: bool,
) -> anyhow::Result<std::fs::File> {
    let mut file = crate::platform::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_DIRECTORY)
        .open(root)?;
    let mut components = relative.components().peekable();
    while let Some(component) = components.next() {
        let name = std::ffi::CString::new(component.as_os_str().as_encoded_bytes())?;
        let flags = libc::O_RDONLY
            | libc::O_NOFOLLOW
            | libc::O_CLOEXEC
            | libc::O_NONBLOCK
            | if directory || components.peek().is_some() {
                libc::O_DIRECTORY
            } else {
                0
            };
        // SAFETY: name is NUL-terminated; parent file owns a live directory descriptor.
        let fd = unsafe { libc::openat(file.as_raw_fd(), name.as_ptr(), flags) };
        if fd < 0 {
            return Err(std::io::Error::last_os_error().into());
        }
        // SAFETY: successful openat returns a new descriptor owned by this File.
        file = unsafe { std::fs::File::from_raw_fd(fd) };
    }
    Ok(file)
}

fn read_bounded(
    file: impl std::borrow::Borrow<std::fs::File>,
    limit: usize,
) -> anyhow::Result<Vec<u8>> {
    let file = file.borrow();
    ensure!(
        file.metadata()?.is_file() && file.metadata()?.len() <= limit as u64,
        "Not a regular bounded file"
    );
    let mut bytes = Vec::new();
    file.take(limit as u64 + 1).read_to_end(&mut bytes)?;
    ensure!(bytes.len() <= limit, "File exceeds read limit");
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn journal_readonly_and_full_errors_prevent_effects() {
        for full in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let cfg = RemoteConfig {
                credential: None,
                server: reqwest::Url::parse("https://example.invalid/").unwrap(),
                credential_file: dir.path().join("device"),
                label: "fixture".into(),
                allow_shell: true,
                skills: vec![],
                config_file: None,
                mcp: HashMap::new(),
                optional_mcp: vec![],
            };
            let env = LocalEnvironment::open(&cfg, dir.path()).await.unwrap();
            let call = Invocation {
                environment: EnvironmentKey {
                    connection_id: Uuid::new_v4(),
                    generation: Uuid::new_v4(),
                },
                session_id: SessionId::new(Uuid::new_v4().to_string()),
                run_id: Uuid::new_v4().to_string(),
                call_id: "effect".into(),
                tool_id: "exec_command".into(),
                arguments: json!({"cmd":format!("echo no > effect; #{}","x".repeat(48*1024))}),
                deadline: chrono::Utc::now() + chrono::Duration::seconds(30),
            };
            env.attach(
                Uuid::new_v4(),
                call.environment.clone(),
                call.session_id.clone(),
            )
            .await
            .unwrap();
            {
                let state = env.state.lock().unwrap();
                if full {
                    let pages: i64 = state
                        .db
                        .pragma_query_value(None, "page_count", |r| r.get(0))
                        .unwrap();
                    state
                        .db
                        .pragma_update(None, "max_page_count", pages)
                        .unwrap();
                } else {
                    state.db.pragma_update(None, "query_only", true).unwrap();
                }
            }
            let error = env.execute(call).await.unwrap_err();
            assert_eq!(
                error
                    .downcast_ref::<rusqlite::Error>()
                    .and_then(|e| e.sqlite_error_code()),
                Some(if full {
                    rusqlite::ErrorCode::DiskFull
                } else {
                    rusqlite::ErrorCode::ReadOnly
                })
            );
            assert!(!dir.path().join("effect").exists());
            env.close().await.unwrap();
        }
    }

    #[tokio::test]
    async fn closed_environment_disconnects_its_http_mcp_clients() {
        use axum::{Json, Router, http::StatusCode, response::IntoResponse, routing::post};
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let router = Router::new().route("/mcp",post(move |Json(body):Json<serde_json::Value>| {
        let tx=tx.clone();async move {
            tx.send(body.clone()).unwrap();
            if body.get("id").is_none() {return StatusCode::ACCEPTED.into_response();}
            let result = match body["method"].as_str().unwrap() {
                "initialize"=>json!({"protocolVersion":"2025-11-25","capabilities":{"tools":{}},"serverInfo":{"name":"fixture","version":"1"}}),
                "tools/list"=>json!({"tools":[{"name":"effect","inputSchema":{"type":"object","properties":{}}}]}),
                "tools/call"=>json!({"content":[]}),
                _=>panic!("unexpected method"),
            };
            Json(json!({"jsonrpc":"2.0","id":body["id"],"result":result})).into_response()
        }
    }));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/mcp", listener.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        let dir = tempfile::tempdir().unwrap();
        let mut cfg = RemoteConfig {
            credential: None,
            server: reqwest::Url::parse("https://example.invalid/").unwrap(),
            credential_file: dir.path().join("device"),
            label: "fixture".into(),
            allow_shell: false,
            skills: vec![],
            config_file: None,
            mcp: HashMap::new(),
            optional_mcp: vec![],
        };
        cfg.mcp.insert(
            "fixture".into(),
            crate::config::McpServerConfig::Http {
                oauth: None,
                url,
                headers: HashMap::new(),
            },
        );
        let env = LocalEnvironment::open(&cfg, dir.path()).await.unwrap();
        let tool = env
            .tools
            .values()
            .find(|tool| tool.name().starts_with("mcp__"))
            .unwrap()
            .clone();
        env.close().await.unwrap();
        while rx.try_recv().is_ok() {}
        assert!(
            tool.execute(json!({})).await.is_err(),
            "closed environment retained a live MCP transport"
        );
        while let Ok(body) = rx.try_recv() {
            assert_ne!(body["method"], "tools/call");
        }
        server.abort();
    }
}

#[cfg(windows)]
pub(crate) fn read_scoped(roots: &[PathBuf], path: &Path, limit: usize) -> anyhow::Result<Vec<u8>> {
    let root = roots
        .iter()
        .find(|root| path.starts_with(root))
        .context("Path outside selected roots")?;
    ensure!(
        !path.components().any(|c| c
            .as_os_str()
            .to_string_lossy()
            .eq_ignore_ascii_case("mcp-oauth")),
        "Cannot read MCP OAuth credentials"
    );
    let relative = path.strip_prefix(root)?;
    ensure!(
        relative
            .components()
            .all(|c| matches!(c, Component::Normal(_))),
        "Path traversal rejected"
    );
    let held = pin_scoped_windows(path)?;
    read_bounded(held.last().context("Missing file")?, limit)
}

#[cfg(windows)]
fn pin_scoped_windows(path: &Path) -> anyhow::Result<Vec<std::fs::File>> {
    let mut held = Vec::new();
    let mut current = PathBuf::new();
    // Pin every ancestor without share-delete, including ancestors of the selected root.
    for component in path.components() {
        current.push(component.as_os_str());
        if matches!(component, Component::Prefix(_)) {
            continue;
        }
        let file = OpenOptions::new().read(true).no_follow().open(&current)?;
        held.push(file);
    }
    Ok(held)
}
