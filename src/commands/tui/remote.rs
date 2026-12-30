use super::directory_prompt::DirectoryPrompts;
use super::*;
use crate::remote::{
    chat_sync::{ImageAttachment, ImageClient, MAX_PREVIEW_BYTES, message_index},
    client::{ChatClient, RemoteClient},
    config::{RemoteConfig, RemoteDocument},
    local::{LocalEnvironment, skill_catalog},
    protocol::{ChatCommand, EnvironmentManifest, RemoteChatSnapshot, ToolKind},
};
use anyhow::{Context, ensure};
use std::{
    collections::{HashMap, HashSet},
    path::PathBuf,
};

fn local_access_details(
    language: Language,
    server: &str,
    manifest: &EnvironmentManifest,
) -> String {
    let literal = |text: &str| {
        text.chars()
            .flat_map(char::escape_debug)
            .collect::<String>()
    };
    let bullet = |text: &str| format!("• {text}");
    let has = |kind| manifest.tools.iter().any(|tool| tool.kind == kind);
    let mcp = manifest
        .tools
        .iter()
        .filter(|tool| tool.kind == ToolKind::Mcp)
        .map(|tool| literal(&tool.id))
        .collect::<Vec<_>>();
    let mut lines = vec![
        language
            .pick(
                "Grant local environment access?",
                "Предоставить доступ к локальному окружению?",
            )
            .into(),
        format!("{}: {}", language.pick("Server", "Сервер"), literal(server)),
        format!(
            "{}: {}",
            language.pick("Project", "Проект"),
            literal(&manifest.project_root)
        ),
        String::new(),
        language
            .pick(
                "What Kodrik can do if you allow access:",
                "Что сможет делать Кодрик, если вы разрешите доступ:",
            )
            .into(),
    ];
    lines.push(bullet(if has(ToolKind::Exec) {
        language.pick(
            "Run terminal commands (exec_command) with your OS permissions, without a sandbox. Commands can access or change files outside the project and use the network.",
            "Выполнять команды в терминале (exec_command) с вашими правами в системе, без песочницы. Команды могут читать и менять файлы за пределами проекта и обращаться к сети.",
        )
    } else {
        language.pick("Command execution is off.", "Выполнение команд выключено.")
    }));
    if has(ToolKind::ReadFile) {
        lines.push(bullet(language.pick(
            "Read text files in the project and selected skill folders.",
            "Читать текстовые файлы в проекте и папках выбранных скиллов.",
        )));
    }
    if has(ToolKind::SearchFiles) {
        lines.push(bullet(language.pick(
            "Search file names and text inside the project.",
            "Искать по именам и содержимому файлов внутри проекта.",
        )));
    }
    if has(ToolKind::Image) {
        lines.push(bullet(language.pick(
            "View images accessible with your OS permissions, including files outside the project.",
            "Смотреть изображения, доступные с вашими правами в системе, в том числе за пределами проекта.",
        )));
    }
    if has(ToolKind::Patch) {
        lines.push(bullet(language.pick(
            "Edit project files with the file editor. That editor needs separate permission to edit in another folder.",
            "Редактировать файлы проекта. Для правок через редактор в другой папке нужно отдельное разрешение.",
        )));
    }
    if !manifest.skills.is_empty() {
        let skills = manifest
            .skills
            .iter()
            .map(|skill| literal(&skill.name))
            .collect::<Vec<_>>()
            .join(", ");
        lines.push(bullet(&format!(
            "{}: {skills}",
            language.pick("Use local skills", "Использовать локальные навыки")
        )));
    }
    if manifest.project_instructions.is_some() {
        lines.push(bullet(language.pick(
            "Read project instructions (AGENTS.md).",
            "Читать инструкции проекта (AGENTS.md).",
        )));
    }
    if !mcp.is_empty() {
        lines.push(bullet(language.pick(
            "Use connected services (MCP). They act with their own permissions and may change data outside this project:",
            "Вызывать подключённые сервисы (MCP). Они действуют со своими правами и могут менять данные за пределами проекта:",
        )));
        lines.extend(mcp.into_iter().map(|id| format!("  - {id}")));
    }
    if !manifest.warnings.is_empty() {
        lines.push(String::new());
        lines.push(
            language
                .pick("Connection warnings:", "Предупреждения о подключении:")
                .into(),
        );
        lines.extend(
            manifest
                .warnings
                .iter()
                .map(|warning| bullet(&literal(warning))),
        );
    }
    lines.push(String::new());
    lines.push(language.pick(
        "File contents, instructions, tool inputs and results may be sent to the server and its AI provider.",
        "Содержимое файлов, инструкции, запросы к инструментам и их результаты могут быть отправлены на сервер и его ИИ-провайдеру.",
    ).into());
    lines.push(language.pick(
        "Access follows the selected conversation. To stop it, use /detach or close this terminal client. Changes already made are not undone.",
        "Доступ действует в выбранном диалоге. Чтобы его отключить, введите /detach или закройте терминальный клиент. Уже внесённые изменения не отменяются.",
    ).into());
    lines.join("\n")
}

#[test]
fn snapshot_waiting_queue_replaces_optimistic_inputs_and_clears_when_consumed() {
    let mut app = App::default();
    app.waiting_messages = vec!["optimistic".into()];
    let mut snapshot: RemoteChatSnapshot = serde_json::from_value(serde_json::json!({
        "session_id":"queue-session", "revision":1, "environment_revision":0,
        "messages":[], "previous_cursor":null, "versions":null, "environment":null,
        "run":{"queued":[{"text":"authoritative", "photos":1}]}
    }))
    .unwrap();
    project(&mut app, &snapshot).unwrap();
    assert_eq!(app.waiting_messages, ["authoritative\n[Images: 1]"]);
    snapshot.run.as_mut().unwrap()["queued"] = serde_json::json!([]);
    project(&mut app, &snapshot).unwrap();
    assert!(app.waiting_messages.is_empty());
}

struct Prepared(Option<Arc<LocalEnvironment>>);
impl Drop for Prepared {
    fn drop(&mut self) {
        if let Some(environment) = self.0.take() {
            let _ = environment.stop_admission();
            tokio::spawn(async move {
                let _ = environment.close().await;
            });
        }
    }
}

pub(super) fn with_scrollback(
    current: &RemoteChatSnapshot,
    mut latest: RemoteChatSnapshot,
) -> RemoteChatSnapshot {
    if current.session_id == latest.session_id
        && current.revision == latest.revision
        && current.messages.len() > latest.messages.len()
    {
        latest.messages = current.messages.clone();
        latest.previous_cursor = current.previous_cursor.clone();
    }
    latest
}

pub(super) fn audit_mode(
    input: &str,
) -> anyhow::Result<crate::agent::command_audit::CommandAuditMode> {
    let parts = input.split_whitespace().collect::<Vec<_>>();
    let ["/audit", mode] = parts.as_slice() else {
        anyhow::bail!("Use /audit allow-all|review|ask|read-only for the current server session");
    };
    match *mode {
        "allow-all" => Ok(crate::agent::command_audit::CommandAuditMode::Trusted),
        "read-only" => Ok(crate::agent::command_audit::CommandAuditMode::ReadOnly),
        _ => mode.parse(),
    }
}

#[derive(Debug)]
struct ReconnectAccessChanged;
impl std::fmt::Display for ReconnectAccessChanged {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Local catalog or grant changed; use /attach to review access")
    }
}
impl std::error::Error for ReconnectAccessChanged {}

fn reconnect_terminal(error: &anyhow::Error) -> bool {
    if error.is::<ReconnectAccessChanged>() {
        return true;
    }
    matches!(error.downcast_ref::<tokio_tungstenite::tungstenite::Error>(),
        Some(tokio_tungstenite::tungstenite::Error::Http(response))
        if matches!(response.status().as_u16(), 401 | 403))
}

async fn prepare_reconnect(
    config: &RemoteConfig,
    root: &std::path::Path,
    original: &crate::remote::protocol::EnvironmentManifest,
) -> anyhow::Result<Prepared> {
    let prepared = Prepared(Some(LocalEnvironment::open(config, root).await?));
    let manifest = prepared.0.as_ref().unwrap().manifest()?;
    if serde_json::to_value(&manifest)? != serde_json::to_value(original)?
        || !config.manifest_authorized(&manifest)?
    {
        return Err(ReconnectAccessChanged.into());
    }
    Ok(prepared)
}

struct Binding {
    session: SessionId,
    stop: Option<oneshot::Sender<()>>,
    task: tokio::task::JoinHandle<anyhow::Result<()>>,
    environment: Arc<LocalEnvironment>,
    directory_prompts: Option<DirectoryPrompts>,
}
impl Drop for Binding {
    fn drop(&mut self) {
        let _ = self.environment.stop_admission();
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
    }
}
impl Binding {
    async fn open(
        config: &RemoteConfig,
        mut prepared: Prepared,
        session: SessionId,
    ) -> anyhow::Result<Self> {
        let environment = prepared
            .0
            .as_ref()
            .context("Local environment missing")?
            .clone();
        let result = async {
            let manifest = environment.manifest()?;
            ensure!(
                config.manifest_authorized(&manifest)?,
                "Local environment needs approval"
            );
            let mut client = RemoteClient::connect(config).await?;
            let key = client.attach(session.clone(), manifest).await?;
            let (stop, receiver) = oneshot::channel();
            let (ready, started) = oneshot::channel();
            let (directory_sender, directory_receiver) = mpsc::channel(4);
            environment.set_directory_requests(directory_sender);
            let local = environment.clone();
            let task = tokio::spawn(async move {
                client
                    .serve_local_until_ready(local, receiver, Some(ready))
                    .await
                    .with_context(|| {
                        format!(
                            "connection_id={} generation={}",
                            key.connection_id, key.generation
                        )
                    })
            });
            let binding = Self {
                session,
                stop: Some(stop),
                task,
                environment: environment.clone(),
                directory_prompts: Some(DirectoryPrompts::new(directory_receiver)),
            };
            tokio::time::timeout(Duration::from_secs(8), started).await??;
            Ok(binding)
        }
        .await;
        if result.is_ok() {
            prepared.0.take();
        }
        result
    }
    async fn close(&mut self) -> anyhow::Result<()> {
        self.environment.stop_admission()?;
        self.directory_prompts.take();
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
        match tokio::time::timeout(Duration::from_secs(8), &mut self.task).await {
            Ok(result) => result?,
            Err(_) => {
                self.task.abort();
                let _ = (&mut self.task).await;
                anyhow::bail!("Local cleanup timed out; server lease will expire")
            }
        }
    }
}

struct Reconnect(tokio::task::JoinHandle<anyhow::Result<Binding>>);
impl Drop for Reconnect {
    fn drop(&mut self) {
        self.0.abort();
    }
}
fn reconnect(
    config: RemoteConfig,
    root: PathBuf,
    session: SessionId,
    manifest: crate::remote::protocol::EnvironmentManifest,
    worktree_launch: Option<PathBuf>,
) -> Reconnect {
    Reconnect(tokio::spawn(async move {
        for attempt in 0..15 {
            tokio::time::sleep(Duration::from_secs(2)).await;
            // Rebuild only the previously granted catalog; never prompt or grant in a retry.
            let result = async {
                if let Some(launch) = &worktree_launch {
                    validate_bound_worktree(launch, &root)
                        .await
                        .map_err(|_| ReconnectAccessChanged)?;
                }
                let prepared = prepare_reconnect(&config, &root, &manifest).await?;
                Binding::open(&config, prepared, session.clone()).await
            }
            .await;
            match result {
                Ok(binding) => return Ok(binding),
                Err(error) if attempt == 14 || reconnect_terminal(&error) => return Err(error),
                Err(error) => log::debug!("Local reconnect failed: {error:#}"),
            }
        }
        unreachable!()
    }))
}

struct Observer(tokio::task::JoinHandle<()>);
impl Drop for Observer {
    fn drop(&mut self) {
        self.0.abort();
    }
}

fn session_rows(value: serde_json::Value, limit: usize) -> anyhow::Result<session_picker::Rows> {
    let rows = value.as_array().context("Invalid session list")?;
    ensure!(rows.len() <= limit, "Session page exceeds limit");
    rows.iter()
        .map(|row| {
            let id = row["id"].as_str().context("Missing session ID")?;
            ensure!(
                !id.is_empty() && id.len() <= 1024 && !id.chars().any(char::is_control),
                "Invalid session ID"
            );
            let title = row["title"].as_str().context("Missing session title")?;
            Ok((
                SessionId::new(id),
                session_picker::Entry::new(
                    title.chars().flat_map(char::escape_debug).collect(),
                    row["updated_at"].as_str(),
                    row["pinned"] == true,
                ),
            ))
        })
        .collect()
}
enum Update {
    Snapshot(RemoteChatSnapshot),
    Resynchronized(RemoteChatSnapshot),
    Disconnected(String),
}
pub(super) fn current_observer(expected: u64, received: u64) -> bool {
    expected == received
}
fn observe(
    chat: ChatClient,
    session: SessionId,
    epoch: u64,
    updates: mpsc::Sender<(u64, Update)>,
) -> Observer {
    Observer(tokio::spawn(async move {
        loop {
            let (tx, mut rx) = mpsc::channel(2);
            let stream = chat.observe_incremental(&session, tx);
            tokio::pin!(stream);
            let mut initial = true;
            let error = loop {
                tokio::select! {
                    result=&mut stream=>break result.err().map(|error| error.to_string()).unwrap_or_else(|| "Event stream closed".into()),
                    Some(snapshot)=rx.recv()=>{
                        let update = if initial { Update::Resynchronized(snapshot) } else { Update::Snapshot(snapshot) };
                        initial = false;
                        if updates.send((epoch,update)).await.is_err(){return;}
                    }
                }
            };
            // EOF may win select after the client has queued its final complete update.
            while let Ok(snapshot) = rx.try_recv() {
                let update = if initial {
                    Update::Resynchronized(snapshot)
                } else {
                    Update::Snapshot(snapshot)
                };
                initial = false;
                if updates.send((epoch, update)).await.is_err() {
                    return;
                }
            }
            if updates
                .send((epoch, Update::Disconnected(error)))
                .await
                .is_err()
            {
                return;
            }
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
    }))
}

#[derive(Default)]
struct WorktreeBindings(HashMap<SessionId, PathBuf>);

impl WorktreeBindings {
    fn root<'a>(&'a self, session: &SessionId, launch: &'a std::path::Path) -> &'a std::path::Path {
        self.0.get(session).map_or(launch, PathBuf::as_path)
    }

    fn select(&mut self, session: SessionId, root: PathBuf, launch: &std::path::Path) {
        if root == launch {
            self.0.remove(&session);
        } else {
            self.0.insert(session, root);
        }
    }
}

// Select only a Git-registered worktree of the launch repository, not a general path.
async fn registered_worktree(launch: &std::path::Path, path: &str) -> anyhow::Result<PathBuf> {
    ensure!(!path.is_empty(), "Worktree path is required");
    let path = launch.join(path).canonicalize()?;
    ensure!(path.is_dir(), "Worktree path is not a directory");
    ensure!(
        registered_worktrees(launch).await?.contains(&path),
        "Path is not a registered worktree of the launch repository"
    );
    Ok(path)
}

async fn registered_worktrees(launch: &std::path::Path) -> anyhow::Result<Vec<PathBuf>> {
    let mut command = tokio::process::Command::new("git");
    command
        .current_dir(launch)
        .args(["worktree", "list", "--porcelain", "-z"])
        .kill_on_drop(true);
    for (name, _) in std::env::vars_os() {
        if name
            .to_string_lossy()
            .to_ascii_uppercase()
            .starts_with("GIT_")
        {
            command.env_remove(name);
        }
    }
    let output = tokio::time::timeout(Duration::from_secs(5), command.output()).await??;
    ensure!(
        output.status.success(),
        "Could not list worktrees of the launch repository"
    );
    Ok(output
        .stdout
        .split(|byte| *byte == 0)
        .collect::<Vec<_>>()
        .split(|field| field.is_empty())
        .filter_map(|record| {
            if record
                .iter()
                .any(|field| *field == b"bare" || field.starts_with(b"prunable"))
            {
                return None;
            }
            let path = PathBuf::from(
                std::str::from_utf8(record.first()?.strip_prefix(b"worktree ")?).ok()?,
            );
            path.canonicalize().ok()
        })
        .collect())
}

async fn validate_bound_worktree(
    launch: &std::path::Path,
    root: &std::path::Path,
) -> anyhow::Result<()> {
    if root != launch {
        ensure!(
            registered_worktree(launch, root.to_str().context("Non-UTF8 worktree path")?).await?
                == root,
            "Worktree path changed; select it again"
        );
    }
    Ok(())
}

struct Remote {
    config: RemoteConfig,
    attach_manually: bool,
    chat: ChatClient,
    session: SessionId,
    binding: Option<Binding>,
    reconnect: Option<Reconnect>,
    pending: Option<Prepared>,
    server_connected: bool,
    binding_failed: bool,
    observer: Option<Observer>,
    updates: mpsc::Sender<(u64, Update)>,
    epoch: u64,
    projection: Projection,
    previews: Option<PreviewLoader>,
    snapshot: RemoteChatSnapshot,
    uncertain: Option<ChatCommand>,
    detached_jobs: crate::agent::tools::exec_jobs::JobSnapshot,
    root: PathBuf,
    worktrees: WorktreeBindings,
}
impl Remote {
    fn project_root(&self) -> &std::path::Path {
        self.worktrees.root(&self.session, &self.root)
    }

    async fn switch_worktree(&mut self, app: &mut App, path: Option<&str>) -> anyhow::Result<()> {
        ensure!(
            self.uncertain.is_none()
                && self.pending.is_none()
                && !matches!(
                    app.status,
                    Status::Working | Status::Recovering | Status::Stopping
                ),
            "Finish the current run or pending action before switching worktrees"
        );
        let root = match path {
            Some(path) => registered_worktree(&self.root, path).await?,
            None => self.root.clone(),
        };
        if root != self.project_root() {
            let latest = self.chat.snapshot(&self.session).await?;
            ensure!(
                !latest.run.as_ref().is_some_and(|run| run["busy"] == true),
                "Finish the current run before switching worktrees"
            );
            self.detach().await?;
            self.worktrees
                .select(self.session.clone(), root, &self.root);
            app.recent = None;
            app.composer.file_search =
                super::file_search::FileSearch::new(self.project_root().to_owned());
            app.remote_connection = Some("detached");
        }
        self.manual_attach(app).await
    }
    async fn save_skills(&mut self, app: &mut App, names: Vec<String>) -> anyhow::Result<()> {
        let picker = app.overlay.skills().context("No skill picker open")?;
        let mut original = picker.original.clone();
        original.sort();
        if names == original && self.config.skills == picker.original {
            if app.overlay.skills().is_some() {
                app.overlay = crate::commands::tui::app::Overlay::None;
            };
            return Ok(());
        }
        let path = self
            .config
            .config_file
            .as_deref()
            .context("No remote configuration file")?;
        let mut document = RemoteDocument::open(path)?;
        let current = document
            .config()?
            .context("Missing [remote] configuration")?;
        ensure!(
            current.skills == picker.original,
            "Skill selection changed on disk; reopen /skills and retry"
        );
        // Revoke the old selection before any write, even if persistence fails.
        self.attach_manually = true;
        self.detach().await?;
        app.remote_connection = Some("detached");
        if names != current.skills {
            document.save_skills(&names)?;
        }
        self.config.skills = names;
        if app.overlay.skills().is_some() {
            app.overlay = crate::commands::tui::app::Overlay::None;
        };
        app.push_kodrik_message(app.language.pick(
            "Skill selection saved. Use /attach to connect with this selection.",
            "Выбор скиллов сохранён. Используй /attach, чтобы подключить окружение с этим выбором.",
        ).into());
        Ok(())
    }

    async fn receive_update(
        &mut self,
        app: &mut App,
        epoch: u64,
        update: Update,
    ) -> anyhow::Result<()> {
        if !current_observer(self.epoch, epoch) {
            return Ok(());
        }
        let (snapshot, resynchronized) = match update {
            Update::Snapshot(snapshot) => (snapshot, false),
            Update::Resynchronized(snapshot) => (snapshot, true),
            Update::Disconnected(reason) => {
                self.server_connected = false;
                app.set_copy_notice(app.language.pick(&format!(
                    "Server disconnected: {reason}; reconnecting (no local fallback)"
                ), &format!(
                    "Сервер отключён: {reason}; переподключение (без локального резервного режима)"
                )).to_owned());
                return Ok(());
            }
        };
        self.server_connected = true;
        let snapshot = with_scrollback(&self.snapshot, snapshot);
        if !self.projection.accepts(&snapshot, resynchronized) {
            return Ok(());
        }
        self.snapshot = snapshot;
        self.update_preview_targets();
        self.projection
            .apply(app, &self.snapshot, resynchronized, self.previews.as_ref())?;
        Ok(())
    }

    fn update_preview_targets(&mut self) {
        if let Some(previews) = &mut self.previews {
            previews.update_targets(&self.session, self.epoch, &self.snapshot);
        }
    }
    fn connection_status(&self, app: &mut App) {
        app.remote_environment = Some(
            self.project_root()
                .file_name()
                .unwrap_or(self.project_root().as_os_str())
                .to_string_lossy()
                .chars()
                .flat_map(char::escape_debug)
                .collect(),
        );
        app.remote_connection = Some(
            if !self.server_connected
                || self.binding_failed
                || (self.binding.is_some() && !self.device_connected())
            {
                "disconnected"
            } else if self.binding.is_some() {
                "connected"
            } else {
                "detached"
            },
        );
    }

    fn device_connected(&self) -> bool {
        self.binding.as_ref().is_some_and(|binding| {
            binding.session == self.session
                && !binding.task.is_finished()
                && binding.environment.admission_open()
        })
    }

    fn reconnect_notice(language: Language) -> &'static str {
        language.pick(
            "Reconnect device: F5 or /attach",
            "Подключите устройство: F5 или /attach",
        )
    }

    fn check_device(&self, app: &mut App) -> bool {
        if self.device_connected() {
            return true;
        }
        app.set_copy_notice(Self::reconnect_notice(app.language).into());
        false
    }

    async fn manual_attach(&mut self, app: &mut App) -> anyhow::Result<()> {
        if self.attach_manually
            && let Some(path) = &self.config.config_file
        {
            self.config.skills = RemoteConfig::load(path)?.skills;
        }
        self.attach(app).await?;
        self.attach_manually = false;
        Ok(())
    }

    async fn attach(&mut self, app: &mut App) -> anyhow::Result<()> {
        self.reconnect.take();
        if self.binding.is_some() || self.pending.is_some() {
            return Ok(());
        }
        self.binding_failed = true;
        validate_bound_worktree(&self.root, self.project_root()).await?;
        let prepared = Prepared(Some(
            LocalEnvironment::open(&self.config, self.project_root()).await?,
        ));
        let manifest = prepared.0.as_ref().unwrap().manifest()?;
        if self.config.manifest_authorized(&manifest)? {
            self.binding = Some(Binding::open(&self.config, prepared, self.session.clone()).await?);
            self.binding_failed = false;
            app.remote_connection = Some("connected");
            app.push_kodrik_message(
                app.language
                    .pick(
                        "Local environment attached to this session.",
                        "Локальное окружение подключено к этому диалогу.",
                    )
                    .into(),
            );
        } else {
            let details =
                local_access_details(app.language, self.config.server.as_str(), &manifest);
            self.pending = Some(prepared);
            self.binding_failed = false;
            app.remote_grant = Some(super::app::RemoteGrant { details, choice: 1 });
            app.remote_connection = Some("detached");
            app.remote_grant_scroll = 0;
        }
        Ok(())
    }

    async fn decide_grant(&mut self, app: &mut App, allow: bool) -> anyhow::Result<()> {
        let prepared = self.pending.take().context(app.language.pick(
            "No local access request pending",
            "Нет ожидающего запроса локального доступа",
        ))?;
        app.remote_grant = None;
        if !allow {
            app.remote_connection = Some("detached");
            app.push_kodrik_message(app.language.pick("Local access declined. To send from the terminal, connect the device with /attach.", "Локальный доступ отклонён. Чтобы отправлять сообщения из терминала, подключите устройство через /attach.").into());
            return Ok(());
        }
        self.binding_failed = true;
        validate_bound_worktree(&self.root, self.project_root()).await?;
        let manifest = prepared.0.as_ref().unwrap().manifest()?;
        self.config.authorize_manifest(&manifest, || Ok(true))?;
        self.binding = Some(Binding::open(&self.config, prepared, self.session.clone()).await?);
        self.binding_failed = false;
        app.remote_connection = Some("connected");
        app.push_kodrik_message(
            app.language
                .pick(
                    "Local environment attached to this session.",
                    "Локальное окружение подключено к этому диалогу.",
                )
                .into(),
        );
        Ok(())
    }

    async fn older(&mut self, app: &mut App) -> anyhow::Result<()> {
        if let Some(cursor) = self.snapshot.previous_cursor.clone() {
            let mut older = self.chat.history(&self.session, &cursor).await?;
            ensure!(
                older.revision == self.snapshot.revision,
                app.language.pick("History changed; wait for a fresh snapshot before loading older messages", "История изменилась; дождитесь нового снимка перед загрузкой предыдущих сообщений")
            );
            older.messages.extend(self.snapshot.messages.clone());
            ensure!(
                older.messages.len() <= 4000
                    && serde_json::to_vec(&older)?.len() <= 16 * 1024 * 1024,
                app.language.pick(
                    "Scrollback limit reached; older history remains on server",
                    "Достигнут лимит прокрутки; предыдущая история остаётся на сервере"
                )
            );
            older.run = self.snapshot.run.clone();
            older.environment = self.snapshot.environment.clone();
            older.environment_revision = self.snapshot.environment_revision;
            self.snapshot = older;
            self.update_preview_targets();
            self.projection
                .render(app, &self.snapshot, self.previews.as_ref(), true)?;
        }
        Ok(())
    }
    async fn detach(&mut self) -> anyhow::Result<()> {
        self.reconnect.take();
        self.pending.take();
        self.binding_failed = false;
        if let Some(binding) = self.binding.as_mut() {
            let result = binding.close().await;
            self.detached_jobs = binding.environment.background_jobs(&binding.session);
            self.binding.take();
            result?;
        }
        Ok(())
    }
    async fn select(&mut self, app: &mut App, command: ChatCommand) -> anyhow::Result<()> {
        self.detach().await?;
        let response = self.chat.command(&self.session, command).await?;
        let id = SessionId::new(response["id"].as_str().context(app.language.pick(
            "Server returned no session ID",
            "Сервер не вернул ID диалога",
        ))?);
        let snapshot = self.chat.snapshot(&id).await?;
        self.observer.take();
        self.epoch += 1;
        self.session = id;
        app.recent = None;
        app.composer.file_search =
            super::file_search::FileSearch::new(self.project_root().to_owned());
        self.detached_jobs = Default::default();
        self.projection = Projection::default();
        self.snapshot = snapshot;
        self.uncertain = None;
        app.cancel_message_navigation();
        app.clear_queue_drafts();
        if app.overlay.sessions().is_some() {
            app.overlay = crate::commands::tui::app::Overlay::None;
        };
        app.composer.clear_input_images();
        self.projection.accept(app, &self.snapshot)?;
        self.update_preview_targets();
        self.observer = Some(observe(
            self.chat.clone(),
            self.session.clone(),
            self.epoch,
            self.updates.clone(),
        ));
        app.remote_connection = Some("detached");
        if !self.attach_manually {
            self.attach(app).await?;
        }
        Ok(())
    }
    async fn send(&mut self, app: &mut App, text: String, follow_up: bool) -> anyhow::Result<()> {
        if !self.check_device(app) {
            app.composer.input = text;
            app.composer.input_cursor = app.composer.input.len();
            return Ok(());
        }
        if self.uncertain.is_some() {
            app.composer.input = text;
            app.composer.input_cursor = app.composer.input.len();
            anyhow::bail!(app.language.pick(
                "Previous input is unconfirmed; use /retry to check the same request ID first",
                "Предыдущий ввод не подтверждён; сначала проверьте исходный ID запроса через /retry"
            ));
        }
        let editing = app.navigation.editing.as_ref();
        let is_edit = editing.is_some();
        let command = if let Some(edit) = editing {
            let turn = self
                .absolute_turn(edit.user_turn)
                .context(app.language.pick(
                    "User message is not loaded",
                    "Сообщение пользователя не загружено",
                ))?;
            ChatCommand::Edit {
                request_id: uuid::Uuid::new_v4(),
                user_turn: turn,
                text: text.clone(),
            }
        } else if !app.composer.input_images.is_empty() {
            ChatCommand::SendImages {
                request_id: uuid::Uuid::new_v4(),
                text: text.clone(),
                images: app.composer.input_images.clone(),
                follow_up,
            }
        } else {
            ChatCommand::Send {
                request_id: uuid::Uuid::new_v4(),
                text: text.clone(),
                follow_up,
            }
        };
        let recall_id = match &command {
            ChatCommand::Send {
                request_id,
                follow_up: true,
                ..
            }
            | ChatCommand::SendImages {
                request_id,
                follow_up: true,
                ..
            } => Some(*request_id),
            _ => None,
        };
        if !is_edit {
            app.start_pending_input(&text);
        }
        self.uncertain = Some(command.clone());
        let result = self.chat.command(&self.session, command).await;
        match result {
            Ok(response) => {
                self.uncertain = None;
                if let Some(id) = recall_id
                    && response["status"] == "Queued"
                {
                    app.remember_queued_draft(id, text);
                } else {
                    app.composer.clear_input_images();
                }
                if is_edit {
                    let id = SessionId::new(response["id"].as_str().context(app.language.pick(
                        "Edit returned no branch",
                        "Сервер не вернул ветку после редактирования",
                    ))?);
                    self.select(app, ChatCommand::Select { session_id: id })
                        .await?;
                }
                Ok(())
            }
            Err(error) => {
                if !is_edit {
                    app.discard_pending_input(&text, app.composer.input_images.len());
                }
                app.composer.input = text;
                app.composer.input_cursor = app.composer.input.len();
                Err(error)
            }
        }
    }
    fn absolute_turn(&self, local: usize) -> anyhow::Result<usize> {
        let row = self
            .snapshot
            .messages
            .iter()
            .filter(|row| row["role"] == "user")
            .nth(local)
            .context("User message is not loaded")?;
        Ok(row["user_turn"]
            .as_u64()
            .map(|turn| turn as usize)
            .unwrap_or(local))
    }
    async fn input(&mut self, app: &mut App, input: String, follow_up: bool) -> anyhow::Result<()> {
        if app.navigation.editing.is_none() && is_stop_job(&input) {
            let result = match stop_job_id(&input) {
                None => Ok(None),
                Some(id)
                    if self.binding.as_ref().is_some_and(|binding| {
                        binding.session == self.session
                            && binding.environment.stop_background_job(&self.session, id)
                    }) =>
                {
                    Ok(Some(true))
                }
                Some(id) => self
                    .chat
                    .stop_background_job(&self.session, id)
                    .await
                    .map(Some),
            };
            job_stop_notice(app, result);
            return Ok(());
        }
        if app.navigation.editing.is_some()
            && self.pending.is_none()
            && !(self.uncertain.is_some() && input.trim() == "/retry")
        {
            return self.send(app, input, follow_up).await;
        }
        if handle_language_command(
            app,
            &input,
            &crate::config::data_dir()?.join("tui-language"),
        ) {
            return Ok(());
        }
        match input.trim() {
            "/skills" => {
                let path = self
                    .config
                    .config_file
                    .as_deref()
                    .context("No remote configuration file")?;
                let config = RemoteConfig::load(path)?;
                app.overlay = crate::commands::tui::app::Overlay::Skills(
                    tokio::task::spawn_blocking(move || {
                        Ok::<_, anyhow::Error>(super::skill_picker::SkillPicker::new(
                            skill_catalog()?,
                            &config.skills,
                        ))
                    })
                    .await??,
                );
                app.view.clear_selection();
            }
            "/models" => {
                let catalogue = self
                    .chat
                    .command(&self.session, ChatCommand::Models)
                    .await?;
                let models: Vec<String> = serde_json::from_value(catalogue["models"].clone())?;
                let mut picker =
                    super::models::ModelPicker::new(models, app.model_override.clone());
                if let Some(names) = catalogue.get("model_names") {
                    picker.names = serde_json::from_value(names.clone())?;
                }
                app.overlay = crate::commands::tui::app::Overlay::Models(picker);
                app.view.clear_selection();
            }
            input if input == "/model" || input.starts_with("/model ") => {
                let model = input
                    .strip_prefix("/model ")
                    .filter(|model| *model != "auto")
                    .map(str::to_owned);
                self.chat
                    .command(&self.session, ChatCommand::SetModel { model })
                    .await?;
                let snapshot = self.chat.snapshot(&self.session).await?;
                self.receive_update(app, self.epoch, Update::Snapshot(snapshot))
                    .await?;
            }
            "/audit" => {
                app.overlay = crate::commands::tui::app::Overlay::Audit(approvals::AuditPicker {
                    session: None,
                    choice: approvals::AUDIT_MODES
                        .iter()
                        .position(|mode| *mode == app.audit_mode)
                        .unwrap_or(1),
                });
                app.view.clear_selection();
            }
            "/audit status" => app.push_kodrik_message(format!(
                "{}: {}",
                app.language.pick(
                    "Current server tool mode",
                    "Текущий режим инструментов на сервере"
                ),
                app.audit_mode.label(app.language),
            )),
            "/sessions" => {
                app.start_session_picker();
            }
            "/new" => self.select(app, ChatCommand::New).await?,
            "/stats" => {
                let run = self
                    .snapshot
                    .run
                    .as_ref()
                    .unwrap_or(&serde_json::Value::Null);
                let usage = serde_json::from_value(run["token_usage"].clone()).ok();
                app.stats_report = Some(super::stats::report(
                    app.language,
                    usage.as_ref(),
                    run["context_tokens"].as_u64(),
                    run["context_limit"].as_u64(),
                    run["context_compaction_threshold"].as_u64(),
                ));
                app.scroll = 0;
            }
            "/detach" => {
                self.detach().await?;
                app.remote_connection = Some("detached");
                app.push_kodrik_message(
                    app.language
                        .pick(
                            "Local access detached. Use /attach before sending from the terminal.",
                            "Локальный доступ отключён. Перед отправкой из терминала используйте /attach.",
                        )
                        .into(),
                );
            }
            "/attach" | "/attach yes" => {
                self.manual_attach(app).await?;
            }
            "/worktree reset" => self.switch_worktree(app, None).await?,
            "/worktree" => {
                app.push_kodrik_message(format!(
                    "{}\n/worktree use <path> · /worktree reset",
                    self.project_root().display()
                ));
            }
            input if input.starts_with("/worktree use ") => {
                self.switch_worktree(app, Some(input["/worktree use ".len()..].trim()))
                    .await?;
            }
            "/attach allow" => self.decide_grant(app, true).await?,
            "/attach deny" => self.decide_grant(app, false).await?,
            "/older" => self.older(app).await?,
            "/retry" => {
                let command = self.uncertain.clone().context(
                    app.language
                        .pick("No unconfirmed input", "Нет неподтверждённого ввода"),
                )?;
                let request_id = match &command {
                    ChatCommand::Send { request_id, .. }
                    | ChatCommand::SendImages { request_id, .. }
                    | ChatCommand::Edit { request_id, .. } => *request_id,
                    _ => unreachable!(),
                };
                let status = self
                    .chat
                    .command(&self.session, ChatCommand::SubmissionStatus { request_id })
                    .await?;
                if status.is_null() {
                    if !self.check_device(app) {
                        return Ok(());
                    }
                    let response = self.chat.command(&self.session, command.clone()).await?;
                    self.uncertain = None;
                    if matches!(command, ChatCommand::Edit { .. }) {
                        self.select(
                            app,
                            ChatCommand::Select {
                                session_id: SessionId::new(response["id"].as_str().context(
                                    app.language.pick(
                                        "Edit returned no branch",
                                        "Сервер не вернул ветку после редактирования",
                                    ),
                                )?),
                            },
                        )
                        .await?;
                    }
                } else {
                    self.uncertain = None;
                    app.push_kodrik_message(
                        app.language
                            .pick(
                                &format!("Original input confirmed: {}", status["status"]),
                                &format!("Исходный ввод подтверждён: {}", status["status"]),
                            )
                            .to_owned(),
                    );
                    if matches!(command, ChatCommand::Edit { .. })
                        && let Some(id) = status["session_id"].as_str()
                    {
                        self.select(
                            app,
                            ChatCommand::Select {
                                session_id: SessionId::new(id),
                            },
                        )
                        .await?;
                    }
                }
                app.composer.input.clear();
                app.composer.clear_input_images();
                app.composer.input_cursor = 0;
            }
            "/approvals" => {
                let snapshot = self.chat.snapshot(&self.session).await?;
                self.receive_update(app, self.epoch, Update::Resynchronized(snapshot))
                    .await?;
            }
            input if input.starts_with("/approve ") || input.starts_with("/deny ") => {
                let mut parts = input.split_whitespace();
                let allow = parts.next() == Some("/approve");
                let id = parts.next().context(
                    app.language
                        .pick("Approval ID required", "Требуется ID запроса разрешения"),
                )?;
                ensure!(
                    parts.next().is_none(),
                    app.language.pick(
                        "Unexpected approval arguments",
                        "Неожиданные аргументы запроса разрешения"
                    )
                );
                ensure!(
                    !allow
                        || app
                            .approval
                            .as_ref()
                            .is_some_and(|approval| approval.id == id),
                    app.language.pick(
                        "Review the complete pending approval with /approvals before allowing it",
                        "Перед разрешением просмотрите полный ожидающий запрос через /approvals"
                    )
                );
                if allow && !self.check_device(app) {
                    return Ok(());
                }
                self.chat
                    .command(
                        &self.session,
                        ChatCommand::DecideApproval {
                            approval_id: id.into(),
                            allow,
                        },
                    )
                    .await?;
            }
            input if input.starts_with("/audit ") => {
                let parts = input.split_whitespace().collect::<Vec<_>>();
                if let ["/audit", "allow-all" | "trusted", session, approval_id] = parts.as_slice()
                {
                    ensure!(
                        *session == self.session.as_str()
                            && app
                                .approval
                                .as_ref()
                                .is_some_and(|approval| approval.id == *approval_id),
                        app.language.pick(
                            "Approval is no longer displayed in this session",
                            "Запрос разрешения больше не отображается в этом диалоге"
                        )
                    );
                    if !self.check_device(app) {
                        return Ok(());
                    }
                    self.chat
                        .command(
                            &self.session,
                            ChatCommand::TrustApproval {
                                approval_id: (*approval_id).into(),
                            },
                        )
                        .await?;
                    return Ok(());
                }
                let mode = audit_mode(input).map_err(|_| {
                    anyhow::anyhow!(app.language.pick(
                        "Use /audit allow-all|review|ask|read-only for the current server session",
                        "Используйте /audit allow-all|review|ask|read-only для текущего диалога на сервере"
                    ))
                })?;
                if !self.check_device(app) {
                    return Ok(());
                }
                self.chat
                    .command(
                        &self.session,
                        ChatCommand::SetAuditMode {
                            mode: mode.code().into(),
                        },
                    )
                    .await?;
            }
            input
                if matches!(
                    input.split_whitespace().next(),
                    Some(
                        "/models"
                            | "/model"
                            | "/audit"
                            | "/sessions"
                            | "/new"
                            | "/detach"
                            | "/skills"
                            | "/attach"
                            | "/worktree"
                            | "/older"
                            | "/retry"
                            | "/approvals"
                            | "/approve"
                            | "/deny"
                    )
                ) =>
            {
                anyhow::bail!(
                    "{}: {}",
                    app.language.pick(
                        "Unknown remote command or arguments",
                        "Неизвестная удалённая команда или аргументы"
                    ),
                    input.split_whitespace().next().unwrap_or("/")
                )
            }
            _ => self.send(app, input, follow_up).await?,
        }
        Ok(())
    }
}

#[cfg(test)]
pub(crate) async fn run(config: &RemoteConfig) -> anyhow::Result<()> {
    run_with(config, None, None).await
}

async fn connect_chat(
    tui: &mut Tui,
    language: Language,
    chat: &ChatClient,
    resume: Option<&str>,
) -> anyhow::Result<Option<(SessionId, RemoteChatSnapshot)>> {
    let mut session = resume.map(SessionId::new);
    let mut failure = None;
    let shutdown = crate::commands::shutdown_signal();
    tokio::pin!(shutdown);
    loop {
        let mut button = tui.draw_connecting(language, failure)?;
        let attempt = async {
            if session.is_none() {
                let result = chat
                    .command(&SessionId::new("new"), ChatCommand::New)
                    .await?;
                let id = result["id"]
                    .as_str()
                    .filter(|id| !id.is_empty())
                    .context("Missing session ID")?;
                session = Some(SessionId::new(id));
            }
            chat.snapshot(session.as_ref().unwrap()).await
        };
        tokio::pin!(attempt);
        loop {
            tokio::select! {
                _ = &mut shutdown => return Ok(None),
                result = &mut attempt, if failure.is_none() => match result {
                    Ok(snapshot) => return Ok(Some((snapshot.session_id.clone(), snapshot))),
                    Err(error) => {
                        log::debug!("Remote chat startup failed: {error:#}");
                        failure = Some(match error.downcast_ref::<reqwest::StatusCode>().copied() {
                            Some(reqwest::StatusCode::UNAUTHORIZED | reqwest::StatusCode::FORBIDDEN) => language.pick("Access denied. Check the device credentials.", "Нет доступа. Проверьте авторизацию устройства."),
                            Some(reqwest::StatusCode::NOT_FOUND) if resume.is_some() => language.pick("Conversation not found.", "Диалог не найден."),
                            _ => language.pick("Server unavailable. Check your connection.", "Сервер недоступен. Проверьте соединение."),
                        });
                        button = tui.draw_connecting(language, failure)?;
                    }
                },
                event = next_terminal_event() => {
                    let event = event?;
                    if is_exit_key(&event) { return Ok(None); }
                    let retry = match event {
                        Event::Resize(..) => {
                            button = tui.draw_connecting(language, failure)?;
                            false
                        }
                        Event::Key(key) => key.kind == KeyEventKind::Press && key.modifiers.is_empty()
                            && matches!(key.code, KeyCode::F(5) | KeyCode::Enter),
                        Event::Mouse(mouse) => mouse.kind == MouseEventKind::Down(event::MouseButton::Left)
                            && button.contains((mouse.column, mouse.row).into()),
                        _ => false,
                    };
                    if retry && failure.is_some() {
                        failure = None;
                        break;
                    }
                }
            }
        }
    }
}

pub(crate) async fn run_with(
    config: &RemoteConfig,
    config_path: Option<&Path>,
    resume: Option<&str>,
) -> anyhow::Result<()> {
    let language = load_language(
        &crate::config::data_dir()?.join("tui-language"),
        Language::from_environment(),
    )?;
    let config = &config.pin_credential()?;
    let chat = ChatClient::new(config)?;
    let mut tui = Tui::enter_remote()?;
    let Some((session, snapshot)) = connect_chat(&mut tui, language, &chat, resume).await? else {
        return tui.exit();
    };
    let (tx, mut rx) = mpsc::channel(4);
    let mut remote = Remote {
        config: config.clone(),
        attach_manually: false,
        observer: Some(observe(chat.clone(), session.clone(), 0, tx.clone())),
        epoch: 0,
        chat,
        session,
        binding: None,
        reconnect: None,
        pending: None,
        server_connected: true,
        binding_failed: false,
        updates: tx,
        projection: Projection::default(),
        previews: None,
        snapshot,
        uncertain: None,
        detached_jobs: Default::default(),

        root: std::env::current_dir()?.canonicalize()?,
        worktrees: Default::default(),
    };
    let mut app = App {
        language,
        remote_server: Some(config.server.to_string()),
        composer: crate::commands::tui::app::ComposerState {
            file_search: super::file_search::FileSearch::new(remote.root.clone()),
            ..Default::default()
        },
        ..Default::default()
    };
    remote.projection.accept(&mut app, &remote.snapshot)?;
    if tui.supports_images() {
        match ImageClient::new(config) {
            Ok(client) => {
                remote.previews = Some(PreviewLoader::new(client));
                remote.update_preview_targets();
            }
            Err(_) => log::debug!("Remote image previews are unavailable"),
        }
    }
    let mut reporter = herdr::Reporter::start_remote(config_path);
    let result = event_loop(&mut remote, &mut app, &mut tui, &mut rx, &mut reporter).await;
    remote.observer.take();
    let cleanup = remote.detach().await;
    let terminal = tui.exit();
    reporter.finish().await;
    result.and(cleanup).and(terminal)
}

async fn event_loop(
    remote: &mut Remote,
    app: &mut App,
    tui: &mut Tui,
    updates: &mut mpsc::Receiver<(u64, Update)>,
    reporter: &mut herdr::Reporter,
) -> anyhow::Result<()> {
    let mut tick = tokio::time::interval(Duration::from_millis(80));
    let mut wakeup_poll = tokio::time::interval(Duration::from_secs(3));
    wakeup_poll.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut wakeup_requests = JoinSet::new();
    let mut next_wakeup = None;
    let mut server_jobs = None;
    let mut copies = clipboard::Copies::default();
    let mut deferred = std::collections::VecDeque::new();
    let shutdown = crate::commands::shutdown_signal();
    tokio::pin!(shutdown);
    remote.connection_status(app);
    reporter.update(app);
    tui.draw(app)?;
    let language = app.language;
    let startup = {
        let attach = remote.attach(app);
        tokio::pin!(attach);
        loop {
            tokio::select! {
                result = &mut attach => break Some(result),
                _ = &mut shutdown => break None,
                event = next_terminal_event() => {
                    let event = event?;
                    if matches!(event, Event::Key(key) if key.modifiers.contains(KeyModifiers::CONTROL) && matches!(key.code, KeyCode::Char('c'|'C'|'с'|'С'))) { break None; }
                    if !defer(&mut deferred,event) { break Some(Err(anyhow::anyhow!(language.pick("Pending UI input limit reached", "Достигнут лимит ожидающего ввода")))); }
                }
            }
        }
    };
    match startup {
        None => return Ok(()),
        Some(Err(error)) => app.push_kodrik_message(app.language.pick(&format!(
            "Local attachment failed: {error}. Use /attach before sending from the terminal."
        ), &format!(
            "Не удалось подключить локальное окружение: {error}. Перед отправкой из терминала используйте /attach."
        )).to_owned()),
        Some(Ok(())) => {}
    }
    if app.remote_grant.is_some() {
        deferred.clear();
    }
    let mut pages = session_picker::Pages::default();
    let update = super::update::check();
    tokio::pin!(update);
    let mut checking_update = true;
    while !app.should_quit {
        app.refresh_file_search().await;
        pages.refresh(app, |query, limit, offset| {
            let chat = remote.chat.clone();
            let root = remote.root.clone();
            let current = remote.project_root().to_owned();
            async move {
                let directory = current.to_str().context("Non-UTF8 project root")?;
                let mut roots = vec![root.clone(), current.clone()];
                roots.extend(registered_worktrees(&root).await.unwrap_or_default());
                roots.sort();
                roots.dedup();
                let worktrees = if (2..=32).contains(&roots.len()) {
                    Some(serde_json::to_string(&roots)?).filter(|raw| raw.len() <= 4096)
                } else {
                    None
                };
                session_rows(
                    chat.sessions_page(offset, limit, directory, &query, worktrees.as_deref())
                        .await?,
                    limit,
                )
            }
        });
        remote.connection_status(app);
        let device_jobs = remote
            .binding
            .as_ref()
            .filter(|binding| binding.session == remote.session && !binding.task.is_finished())
            .map_or_else(Default::default, |binding| {
                binding.environment.background_jobs(&remote.session)
            });
        app.background_jobs = server_jobs
            .filter(|(epoch, _)| *epoch == remote.epoch && remote.server_connected)
            .map_or(0, |(_, count)| count)
            + device_jobs.active;
        app.merge_job_updates(device_jobs.updates);
        app.merge_job_updates(std::mem::take(&mut remote.detached_jobs.updates));
        app.update_wakeup(
            next_wakeup
                .filter(|(epoch, _)| *epoch == remote.epoch)
                .map(|(_, due)| due),
            chrono::Utc::now(),
        );
        if let Some(binding) = remote.binding.as_mut()
            && binding.session != remote.session
        {
            binding.directory_prompts.take();
        }
        let prompts = remote
            .binding
            .as_mut()
            .filter(|binding| !binding.task.is_finished())
            .and_then(|binding| binding.directory_prompts.as_mut());
        let prompt = if let Some(prompts) = prompts {
            if prompts.refresh(deferred.is_empty()) {
                // Do not replay terminal input queued before the permission review was visible.
                if !drain_before_directory_prompt(app)? {
                    prompts.active.take();
                }
                app.view.clear_selection();
            }
            prompts.active.as_ref()
        } else {
            None
        };
        if app.should_quit {
            break;
        }
        reporter.update_with_directory_review(app, prompt.is_some());
        let directory_review = if let Some(prompt) = prompt {
            Some(tui.draw_directory_prompt(prompt, app.language)?)
        } else {
            tui.draw(app)?;
            None
        };
        let language = app.language;
        tokio::select! {
            version = &mut update, if checking_update => {
                checking_update = false;
                if let Some(version) = version {
                    update::notify(app, &version);
                }
            },
            _=&mut shutdown=>app.should_quit=true,
            result=pages.next()=>pages.receive(app,result),
            _=wakeup_poll.tick(), if wakeup_requests.is_empty()=>{
                let chat = remote.chat.clone();
                let session = remote.session.clone();
                let epoch = remote.epoch;
                wakeup_requests.spawn(async move {
                    let (wakeup, jobs) = tokio::join!(chat.next_wakeup(&session), chat.background_jobs(&session));
                    (epoch, wakeup, jobs)
                });
            },
            Some(result)=wakeup_requests.join_next(), if !wakeup_requests.is_empty()=>{
                if let Ok((epoch, wakeup, jobs)) = result && epoch == remote.epoch {
                    next_wakeup = wakeup.ok().flatten().map(|due| (epoch, due));
                    server_jobs = jobs.ok().map(|jobs| {
                        app.merge_job_updates(jobs.updates);
                        (epoch, jobs.active)
                    });
                }
            },
            result=async {match remote.reconnect.as_mut() {
                Some(retry)=>(&mut retry.0).await,
                None=>std::future::pending().await,
            }}=>{
                remote.reconnect.take();
                match result.map_err(anyhow::Error::from).and_then(|result|result) {
                    Ok(binding)=>{
                        remote.binding=Some(binding);
                        remote.binding_failed=false;
                        app.push_kodrik_message(app.language.pick("Local environment reconnected with a fresh generation; interrupted work was not replayed or resumed.", "Локальное окружение переподключено с новым поколением; прерванная работа не повторялась и не возобновлялась.").into());
                    },
                    Err(error)=>app.push_kodrik_message(app.language.pick(&format!("Automatic local reconnect stopped: {error}; use /attach to review access."), &format!("Автоматическое переподключение локального окружения остановлено: {error}; проверьте доступ через /attach.")).to_owned()),
                }
            },
            _=tick.tick()=>{
                app.expire_copy_notice(std::time::Instant::now());
                app.animation_frame=app.animation_frame.wrapping_add(1);
                if remote.binding.as_ref().is_some_and(|binding|binding.task.is_finished()){
                    let manifest=remote.binding.as_ref().unwrap().environment.manifest()?;
                    let session=remote.binding.as_ref().unwrap().session.clone();
                    let result=remote.detach().await;
                    remote.binding_failed=true;
                    report_disconnect(app,result);
                    let root = remote.project_root().to_owned();
                    let launch = (root != remote.root).then(|| remote.root.clone());
                    remote.reconnect=Some(reconnect(remote.config.clone(),root,session,manifest,launch));
                }
            },
            Some((epoch,update))=updates.recv()=>{
                remote.receive_update(app,epoch,update).await?;
            },
            changed=async { match &mut remote.previews {
                Some(previews) => previews.next().await,
                None => std::future::pending().await,
            }}=>{
                if changed {
                    remote.projection.render(app, &remote.snapshot, remote.previews.as_ref(), true)?;
                }
            },
            Some((id,result))=copies.finish()=>{
                complete_copy(app,id,result,|sequence|tui.copy_to_terminal(sequence));
            },
            event=async {match deferred.pop_front(){Some(event)=>Ok(event),None=>next_terminal_event().await}}=>{
                let event = event?;
                if let Some(can_allow) = directory_review {
                    if is_exit_key(&event) {
                        app.should_quit = true;
                    } else if let Some(prompts) = remote.binding.as_mut()
                        .filter(|binding| !binding.task.is_finished())
                        .and_then(|binding| binding.directory_prompts.as_mut())
                    {
                        prompts.input(&event, can_allow);
                    }
                    continue;
                }
                let reconnect_key = matches!(event, Event::Key(key) if key.code == KeyCode::F(5) && key.kind == KeyEventKind::Press && key.modifiers.is_empty())
                    && app.remote_grant.is_none() && !remote.device_connected();
                if !reconnect_key && let Some(action) = app.question_event(&event) {
                    use super::question_picker::Action;
                    let async_answer = match &action {
                        Action::Submit(id, _) if app.pending_question.is_none() => Some(*id),
                        _ => None,
                    };
                    let command = match action {
                        Action::Submit(..) if !remote.device_connected() => {
                            app.question_picker.error = Remote::reconnect_notice(app.language).into();
                            continue;
                        },
                        Action::Submit(question_id, answer) => ChatCommand::AnswerQuestion { question_id, answer },
                        Action::Cancel => ChatCommand::Stop,
                        Action::Exit => { app.should_quit = true; continue; },
                        Action::Handled | Action::Close => continue,
                    };
                    tokio::select! {
                        _ = &mut shutdown => app.should_quit = true,
                        result = remote.chat.command(&remote.session, command) => match result {
                            Ok(_) => {
                                if let Some(id) = async_answer {
                                    let remaining = app.async_questions.iter().filter(|q| q.id != id).cloned().collect();
                                    app.set_async_questions(remaining);
                                } else {
                                    app.set_pending_question(None);
                                }
                            },
                            Err(error) => app.question_picker.error = error.to_string(),
                        }
                    }
                    continue;
                }
                if let Some(picker) = app.overlay.skills_mut() {
                    if is_exit_key(&event) {
                        app.should_quit = true;
                    } else if let Event::Key(key) = event {
                        use super::skill_picker::Decision;
                        match picker.key(key) {
                            Decision::KeepOpen | Decision::SaveAll => {},
                            Decision::Cancel => if app.overlay.skills().is_some() { app.overlay = crate::commands::tui::app::Overlay::None; },
                            Decision::Save(names) => {
                                if let Err(error) = remote.save_skills(app, names).await {
                                    if app.overlay.skills().is_some() { app.overlay = crate::commands::tui::app::Overlay::None; };
                                    app.push_kodrik_message(app.language.pick(
                                        &format!("Could not apply skill selection: {error}"),
                                        &format!("Не удалось применить выбор скиллов: {error}"),
                                    ).to_owned());
                                }
                            }
                        }
                    }
                    continue;
                }
                match event {
                Event::Key(key) if matches!(key.kind,KeyEventKind::Press|KeyEventKind::Repeat)=>{
                    if matches!(key.code, KeyCode::Enter | KeyCode::Esc) && key.kind != KeyEventKind::Press { continue; }
                    if app.tool_details_key(key) { continue; }
                    if app.selection_key(key,&mut copies).await {continue;}
                    let grant_was_visible = app.remote_grant.is_some();
                    let operation=async {
                        if reconnect_key {
                            return remote.manual_attach(app).await;
                        }
                        if app.recall_queue_key(key) {
                            if let Some(request_id) = app.queued_draft_to_recall() {
                                let result = remote.chat.command(&remote.session, ChatCommand::RecallQueued { request_id }).await?;
                                app.finish_queue_recall(result["recalled"].as_bool().context("Invalid queue recall receipt")?);
                            }
                            return Ok(());
                        }
                        if app.remote_grant.is_none() && key.code==KeyCode::Enter && key.kind==KeyEventKind::Press && let Some((id,_))=app.overlay.sessions().and_then(|rows|rows.get(app.session_index)) {
                            return remote.select(app,ChatCommand::Select{session_id:id.clone()}).await;
                        }
                        if app.stop_key(key) {
                            remote.chat.command(&remote.session,ChatCommand::Stop).await?;app.status=Status::Stopping;return Ok(());
                        }
                        let turn=app.selected_user_turn();
                        let granting=app.remote_grant.is_some();
                        if let Some((input,mode))=app.update_input_with_mode(key, false){remote.input(app,input,mode==crate::agent::inbox::BusyMode::FollowUp).await?;}
                        if !granting && app.overlay.sessions().is_none() && key.code==KeyCode::PageUp && app.navigation.selected.is_none() {remote.older(app).await?;}
                        if let Some(id)=app.navigation.pending_version.take() && let Some(turn)=turn {
                            let user_turn=remote.absolute_turn(turn).context(app.language.pick("User message is not loaded", "Сообщение пользователя не загружено"))?;
                            remote.select(app,ChatCommand::SelectVersion{session_id:SessionId::new(id),user_turn}).await?;
                        }
                        Ok::<_,anyhow::Error>(())
                    };
                    let operation={
                        tokio::pin!(operation);
                        loop {
                            tokio::select! {
                                result=&mut operation=>break Some(result),
                                _=&mut shutdown=>break None,
                                event=next_terminal_event()=>{
                                    let event=event?;
                                    if matches!(event,Event::Key(key) if key.modifiers.contains(KeyModifiers::CONTROL) && matches!(key.code,KeyCode::Char('c'|'C'|'с'|'С'))) {
                                        break None;
                                    }
                                    // Bound pending UI input while serializing a server action.
                                    if !defer(&mut deferred,event) {
                                        break Some(Err(anyhow::anyhow!(language.pick("Pending UI input limit reached; action may be unconfirmed", "Достигнут лимит ожидающего ввода; действие может быть не подтверждено"))));
                                    }
                                }
                            }
                        }
                    };
                    let Some(operation)=operation else {app.should_quit=true;continue;};
                    if !grant_was_visible && app.remote_grant.is_some() { deferred.clear(); }
                    if let Err(error)=operation {if !matches!(app.status, Status::Working | Status::Recovering | Status::Stopping) { app.status=Status::Error; }let message=app.language.pick(&format!("Remote action not confirmed: {error}. Uncertain input: /retry checks its original ID."), &format!("Удалённое действие не подтверждено: {error}. Для неподтверждённого ввода /retry проверяет исходный ID запроса.")).to_owned();if app.navigation.editing.is_some() {app.set_copy_notice(app.language.pick("Remote action not confirmed", "Удалённое действие не подтверждено").into());}app.push_kodrik_message(message);}
                }
                event=>{app.handle_surface_event(event,&mut copies).await;}
                }
            }
        }
    }
    copies.flush(tui).await;
    Ok(())
}

fn is_exit_key(event: &Event) -> bool {
    matches!(event, Event::Key(key) if key.kind == KeyEventKind::Press && key.modifiers.contains(KeyModifiers::CONTROL) && matches!(key.code, KeyCode::Char('c'|'C'|'с'|'С')))
}

fn drain_before_directory_prompt(app: &mut App) -> anyhow::Result<bool> {
    for _ in 0..64 {
        if !event::poll(Duration::ZERO)? {
            return Ok(true);
        }
        if is_exit_key(&event::read()?) {
            app.should_quit = true;
            return Ok(false);
        }
    }
    // If the backlog keeps growing, fail closed rather than accept presubmitted keys.
    Ok(!event::poll(Duration::ZERO)?)
}

fn report_disconnect(app: &mut App, result: anyhow::Result<()>) {
    let reason = match result {
        Ok(()) => app
            .language
            .pick(
                "Connection ended without an error",
                "Соединение завершено без ошибки",
            )
            .into(),
        Err(error) => format!("{error:#}"),
    };
    let reason: String = reason.chars().flat_map(char::escape_debug).collect();
    app.push_kodrik_message(app.language.pick(&format!("Local environment disconnected: {reason}. Sending is paused until the device reconnects. Wait for automatic reconnect or use /attach."), &format!("Локальное окружение отключено: {reason}. Отправка недоступна до восстановления связи. Дождитесь переподключения или используйте /attach.")).to_owned());
}

#[cfg(test)]
mod binding_tests {
    use super::*;

    #[tokio::test]
    async fn worktree_selection_is_per_conversation_and_reset_preserves_dirty_files() {
        let directory = tempfile::tempdir().unwrap();
        let launch = directory.path().join("launch");
        let first = directory.path().join("first worktree");
        let second = directory.path().join("second");
        std::fs::create_dir(&launch).unwrap();
        let git = |args: &[&str]| {
            let output = std::process::Command::new("git")
                .current_dir(&launch)
                .args(args)
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
        };
        git(&["init", "-q"]);
        git(&[
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=fixture@example.invalid",
            "-c",
            "commit.gpgsign=false",
            "commit",
            "-qm",
            "initial",
            "--allow-empty",
        ]);
        git(&["worktree", "add", "--detach", first.to_str().unwrap()]);
        git(&["worktree", "add", "--detach", second.to_str().unwrap()]);
        std::fs::write(first.join("dirty.txt"), "keep this").unwrap();
        let launch = launch.canonicalize().unwrap();
        let (first_root, second_root) = tokio::try_join!(
            registered_worktree(&launch, "../first worktree"),
            registered_worktree(&launch, second.to_str().unwrap())
        )
        .unwrap();
        assert!(registered_worktree(&launch, "..").await.is_err());
        let a = SessionId::new("a");
        let b = SessionId::new("b");
        let mut bindings = WorktreeBindings::default();
        bindings.select(a.clone(), first_root.clone(), &launch);
        bindings.select(b.clone(), second_root.clone(), &launch);
        assert_eq!(bindings.root(&a, &launch), first_root);
        assert_eq!(bindings.root(&b, &launch), second_root);
        use crate::remote::protocol::{EnvironmentKey, Invocation};
        use serde_json::json;
        let config = RemoteConfig {
            credential: None,
            server: "https://example.invalid/".parse().unwrap(),
            credential_file: directory.path().join("private/device"),
            label: "test".into(),
            allow_shell: true,
            skills: vec![],
            config_file: None,
            mcp: Default::default(),
            optional_mcp: vec![],
        };
        let exercise = |session: SessionId, root: PathBuf, marker: &'static str| {
            let config = &config;
            async move {
                std::fs::write(root.join("marker.txt"), marker).unwrap();
                let env = LocalEnvironment::open(config, &root).await.unwrap();
                let key = EnvironmentKey {
                    connection_id: uuid::Uuid::new_v4(),
                    generation: uuid::Uuid::new_v4(),
                };
                env.attach(uuid::Uuid::new_v4(), key.clone(), session.clone())
                    .await
                    .unwrap();
                let run_id = uuid::Uuid::new_v4().to_string();
                let call = |tool: &str, arguments| Invocation {
                    environment: key.clone(),
                    session_id: session.clone(),
                    run_id: run_id.clone(),
                    call_id: tool.into(),
                    tool_id: tool.into(),
                    arguments,
                    deadline: chrono::Utc::now() + chrono::Duration::seconds(30),
                };
                let read = env
                    .execute(call("read_file", json!({"path":"marker.txt"})))
                    .await
                    .unwrap();
                assert_eq!(read.result.unwrap().output["text"], marker);
                let search = env
                    .execute(call("search_files", json!({"query":marker})))
                    .await
                    .unwrap();
                assert_eq!(
                    search.result.unwrap().output["matches"],
                    json!([{"path":"marker.txt","line":1,"snippet":marker}])
                );
                let patch =
                    format!("*** Begin Patch\n*** Add File: patched.txt\n+{marker}\n*** End Patch");
                env.execute(call("apply_patch", json!({"patch":patch})))
                    .await
                    .unwrap();
                assert_eq!(
                    std::fs::read_to_string(root.join("patched.txt"))
                        .unwrap()
                        .trim(),
                    marker
                );
                // Windows PowerShell redirects text as UTF-16; write UTF-8 explicitly.
                #[cfg(windows)]
                let cmd = format!(
                    "[IO.File]::WriteAllText((Join-Path (Get-Location) 'command.txt'), '{marker}')"
                );
                #[cfg(not(windows))]
                let cmd = format!("echo {marker} > command.txt");
                let command = env
                    .execute(call("exec_command", json!({"cmd":cmd})))
                    .await
                    .unwrap();
                assert_eq!(command.result.unwrap().output["exit_code"], 0);
                assert_eq!(
                    std::fs::read_to_string(root.join("command.txt"))
                        .unwrap()
                        .trim(),
                    marker
                );
                env.close().await.unwrap();
            }
        };
        tokio::join!(
            exercise(a.clone(), bindings.root(&a, &launch).to_owned(), "first"),
            exercise(b.clone(), bindings.root(&b, &launch).to_owned(), "second")
        );
        assert!(!launch.join("patched.txt").exists());
        assert!(!launch.join("command.txt").exists());
        bindings.select(a.clone(), launch.clone(), &launch);
        assert_eq!(bindings.root(&a, &launch), launch);
        assert_eq!(bindings.root(&b, &launch), second_root);
        assert_eq!(
            std::fs::read_to_string(first.join("dirty.txt")).unwrap(),
            "keep this"
        );
    }

    #[tokio::test]
    async fn reconnect_opens_fresh_binding_and_drop_cancels_pending_retry() {
        use crate::remote::protocol::*;
        use futures::{SinkExt, StreamExt};
        let directory = tempfile::tempdir().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let config = RemoteConfig {
            credential: None,
            server: format!("http://{}/", listener.local_addr().unwrap())
                .parse()
                .unwrap(),
            credential_file: directory.path().join("private/device"),
            label: "test".into(),
            allow_shell: false,
            skills: vec![],
            config_file: None,
            mcp: Default::default(),
            optional_mcp: vec![],
        };
        crate::remote::client::Credential {
            device_id: uuid::Uuid::new_v4(),
            token: "fixture".into(),
        }
        .save(&config.credential_file)
        .unwrap();
        let environment = LocalEnvironment::open(&config, directory.path())
            .await
            .unwrap();
        let manifest = environment.manifest().unwrap();
        config.authorize_manifest(&manifest, || Ok(true)).unwrap();
        environment.close().await.unwrap();
        let cancelled = reconnect(
            config.clone(),
            directory.path().into(),
            SessionId::new("same"),
            manifest.clone(),
            None,
        );
        drop(cancelled);
        assert!(
            tokio::time::timeout(Duration::from_millis(2200), listener.accept())
                .await
                .is_err()
        );
        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let mut socket = tokio_tungstenite::accept_async(stream).await.unwrap();
            let hello = socket.next().await.unwrap().unwrap().into_data();
            assert!(
                matches!(decode_frame::<ClientFrame>(&hello).unwrap(), ClientFrame::Hello { session_id, .. } if session_id.as_str()=="same")
            );
            let key = EnvironmentKey {
                connection_id: uuid::Uuid::new_v4(),
                generation: uuid::Uuid::new_v4(),
            };
            socket
                .send(tokio_tungstenite::tungstenite::Message::Binary(
                    encode_frame(&ServerFrame::Welcome {
                        environment: key,
                        heartbeat_seconds: 5,
                        lease_seconds: 15,
                    })
                    .unwrap()
                    .into(),
                ))
                .await
                .unwrap();
            while let Some(Ok(frame)) = socket.next().await {
                if matches!(
                    decode_frame::<ClientFrame>(&frame.into_data()),
                    Ok(ClientFrame::Close { .. })
                ) {
                    break;
                }
            }
        });
        let mut retry = reconnect(
            config,
            directory.path().into(),
            SessionId::new("same"),
            manifest,
            None,
        );
        let mut binding = tokio::time::timeout(Duration::from_secs(8), &mut retry.0)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        binding.close().await.unwrap();
        server.await.unwrap();
    }

    #[tokio::test]
    async fn reconnect_rejects_catalog_changes_without_granting_access() {
        let directory = tempfile::tempdir().unwrap();
        let config = RemoteConfig {
            credential: None,
            server: "http://localhost/".parse().unwrap(),
            credential_file: directory.path().join("remote/device.json"),
            label: "test".into(),
            allow_shell: false,
            skills: vec![],
            config_file: None,
            mcp: Default::default(),
            optional_mcp: vec![],
        };
        let environment = LocalEnvironment::open(&config, directory.path())
            .await
            .unwrap();
        let original = environment.manifest().unwrap();
        config.authorize_manifest(&original, || Ok(true)).unwrap();
        environment.close().await.unwrap();
        std::fs::write(directory.path().join("AGENTS.md"), "changed instructions").unwrap();
        let result = prepare_reconnect(&config, directory.path(), &original).await;
        assert!(result.is_err());
        let changed = LocalEnvironment::open(&config, directory.path())
            .await
            .unwrap();
        assert!(
            !config
                .manifest_authorized(&changed.manifest().unwrap())
                .unwrap()
        );
        changed.close().await.unwrap();
    }

    #[tokio::test]
    async fn disconnected_terminal_keeps_the_draft_and_does_not_submit_it() {
        use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

        let directory = tempfile::tempdir().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let config = RemoteConfig {
            credential: Some(crate::remote::client::Credential {
                device_id: uuid::Uuid::new_v4(),
                token: "fixture".into(),
            }),
            server: format!("http://{}/", listener.local_addr().unwrap())
                .parse()
                .unwrap(),
            credential_file: directory.path().join("device"),
            label: "test".into(),
            allow_shell: false,
            skills: vec![],
            config_file: None,
            mcp: Default::default(),
            optional_mcp: vec![],
        };
        let snapshot = serde_json::from_value(serde_json::json!({
            "session_id":"test", "revision":1, "environment_revision":0,
            "messages":[], "previous_cursor":null, "versions":null, "environment":null, "run":null
        }))
        .unwrap();
        let mut remote = Remote {
            chat: ChatClient::new(&config).unwrap(),
            config,
            attach_manually: false,
            session: SessionId::new("test"),
            binding: None,
            reconnect: None,
            pending: None,
            server_connected: true,
            binding_failed: true,
            observer: None,
            updates: mpsc::channel(1).0,
            epoch: 0,
            projection: Projection::default(),
            previews: None,
            snapshot,
            uncertain: None,
            detached_jobs: Default::default(),
            root: directory.path().into(),
            worktrees: Default::default(),
        };
        let mut app = App {
            language: Language::En,
            composer: crate::commands::tui::app::ComposerState {
                input: "keep this draft".into(),
                input_cursor: "keep this draft".len(),
                ..Default::default()
            },
            ..Default::default()
        };
        let (text, _) = app
            .update_input_with_mode(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE), false)
            .unwrap();
        tokio::select! {
            result = remote.send(&mut app, text, false) => result.unwrap(),
            result = listener.accept() => panic!("disconnected terminal opened an HTTP connection: {result:?}"),
        }
        assert_eq!(app.composer.input, "keep this draft");
        assert!(app.waiting_messages.is_empty());
        assert!(matches!(app.status, Status::Ready));
        assert!(remote.uncertain.is_none());
        assert!(app.copy_notice.as_ref().unwrap().0.contains("/attach"));
    }

    #[tokio::test]
    async fn bilingual_remote_commands_and_consent_render_without_granting_access() {
        use ratatui::{Terminal, backend::TestBackend};
        for (language, allow_shell) in [
            (Language::En, false),
            (Language::En, true),
            (Language::Ru, false),
            (Language::Ru, true),
        ] {
            let directory = tempfile::tempdir().unwrap();
            std::fs::write(directory.path().join("AGENTS.md"), "project policy").unwrap();
            let config = RemoteConfig {
                credential: None,
                server: "http://localhost/".parse().unwrap(),
                credential_file: directory.path().join("private/device"),
                label: "test".into(),
                allow_shell,
                skills: vec![],
                config_file: None,
                mcp: Default::default(),
                optional_mcp: vec![],
            };
            crate::remote::client::Credential {
                device_id: uuid::Uuid::new_v4(),
                token: "test".into(),
            }
            .save(&config.credential_file)
            .unwrap();
            let snapshot: RemoteChatSnapshot = serde_json::from_value(serde_json::json!({
                "session_id":"localized", "revision":1, "environment_revision":0,
                "messages":[], "previous_cursor":null, "versions":null, "environment":null, "run":null
            })).unwrap();
            let (tx, _rx) = mpsc::channel(4);
            let mut remote = Remote {
                config: config.clone(),
                attach_manually: false,
                chat: ChatClient::new(&config).unwrap(),
                session: SessionId::new("localized"),
                binding: None,
                reconnect: None,
                pending: None,
                server_connected: true,
                binding_failed: false,
                observer: None,
                updates: tx,
                epoch: 0,
                projection: Projection::default(),
                previews: None,
                snapshot,
                uncertain: None,
                detached_jobs: Default::default(),

                root: directory.path().into(),
                worktrees: Default::default(),
            };
            let mut app = App {
                language,
                ..Default::default()
            };
            for (command, en, ru) in [
                (
                    "/retry",
                    "No unconfirmed input",
                    "Нет неподтверждённого ввода",
                ),
                (
                    "/attach deny",
                    "No local access request pending",
                    "Нет ожидающего запроса локального доступа",
                ),
                ("/audit invalid", "Use /audit", "Используйте /audit"),
                (
                    "/retry extra",
                    "Unknown remote command",
                    "Неизвестная удалённая команда",
                ),
                (
                    "/approve",
                    "Unknown remote command",
                    "Неизвестная удалённая команда",
                ),
                (
                    "/approve id extra",
                    "Unexpected approval arguments",
                    "Неожиданные аргументы запроса разрешения",
                ),
                (
                    "/approve id",
                    "Review the complete",
                    "Перед разрешением просмотрите",
                ),
                (
                    "/audit trusted wrong id",
                    "Approval is no longer",
                    "Запрос разрешения больше не",
                ),
            ] {
                let error = remote
                    .input(&mut app, command.into(), false)
                    .await
                    .unwrap_err()
                    .to_string();
                assert!(error.contains(language.pick(en, ru)), "{command}: {error}");
            }
            remote
                .input(&mut app, "/audit status".into(), false)
                .await
                .unwrap();
            assert!(
                app.transcript
                    .messages
                    .last()
                    .unwrap()
                    .content
                    .contains(language.pick(
                        "Current server tool mode",
                        "Текущий режим инструментов на сервере"
                    ))
            );
            remote.attach(&mut app).await.unwrap();
            assert!(remote.binding.is_none());
            let details = &app.remote_grant.as_ref().unwrap().details;
            for (en, ru) in [
                (
                    "Grant local environment access?",
                    "Предоставить доступ к локальному окружению?",
                ),
                ("Server:", "Сервер:"),
                ("Project:", "Проект:"),
                (
                    "Read text files in the project and selected skill folders.",
                    "Читать текстовые файлы в проекте и папках выбранных скиллов.",
                ),
                (
                    "View images accessible with your OS permissions, including files outside the project.",
                    "Смотреть изображения, доступные с вашими правами в системе, в том числе за пределами проекта.",
                ),
                ("Edit project files", "Редактировать файлы проекта"),
                ("separate permission", "отдельное разрешение"),
                (
                    "Read project instructions (AGENTS.md)",
                    "Читать инструкции проекта (AGENTS.md)",
                ),
                (
                    "may be sent to the server and its AI provider",
                    "могут быть отправлены на сервер и его ИИ-провайдеру",
                ),
                ("/detach", "/detach"),
            ] {
                assert!(details.contains(language.pick(en, ru)), "{details}");
            }
            assert_eq!(details.contains("exec_command"), allow_shell, "{details}");
            if allow_shell {
                assert!(
                    details.contains(
                        language.pick("with your OS permissions", "с вашими правами в системе")
                    ),
                    "{details}"
                );
            } else {
                assert!(
                    details.contains(
                        language.pick("Command execution is off", "Выполнение команд выключено")
                    ),
                    "{details}"
                );
            }
            let mut terminal = Terminal::new(TestBackend::new(80, 24)).unwrap();
            terminal.draw(|frame| ui::render(&mut app, frame)).unwrap();
            let screen = terminal
                .backend()
                .buffer()
                .content
                .iter()
                .map(|cell| cell.symbol())
                .collect::<String>();
            assert!(
                screen.contains(language.pick(
                    "Grant local environment access?",
                    "Предоставить доступ к локальному окружению?"
                )),
                "{screen}"
            );
            if allow_shell {
                assert!(screen.contains("exec_command"), "{screen}");
            }
            assert!(
                screen.contains(language.pick("❯ Reject", "❯ Отклонить")),
                "{screen}"
            );
            remote.decide_grant(&mut app, false).await.unwrap();
            assert!(remote.pending.is_none() && remote.binding.is_none());
            assert!(
                app.transcript
                    .messages
                    .last()
                    .unwrap()
                    .content
                    .contains(language.pick("Local access declined", "Локальный доступ отклонён"))
            );
            remote
                .input(&mut app, "/detach".into(), false)
                .await
                .unwrap();
            assert!(
                app.transcript
                    .messages
                    .last()
                    .unwrap()
                    .content
                    .contains(language.pick("Local access detached", "Локальный доступ отключён"))
            );
            remote
                .receive_update(
                    &mut app,
                    0,
                    Update::Disconnected("raw server reason".into()),
                )
                .await
                .unwrap();
            let notice = &app.copy_notice.as_ref().unwrap().0;
            assert!(notice.contains(language.pick("Server disconnected:", "Сервер отключён:")));
            assert!(notice.contains("raw server reason"));
        }
    }

    #[test]
    fn remote_snapshot_uses_only_saved_conversation_titles() {
        let mut app = App::default();
        for (id, message, metadata, expected) in [
            ("one", "First  task", None, None),
            (
                "one",
                "First task",
                Some("Saved task title"),
                Some("Saved task title"),
            ),
            ("two", "Second task", None, None),
            ("three", "", None, None),
        ] {
            let snapshot: RemoteChatSnapshot = serde_json::from_value(serde_json::json!({
                "session_id":id, "revision":1, "environment_revision":0,
                "messages":[{"id":"q:1","role":"user","parts":[{"type":"text","text":message}]}],
                "previous_cursor":null,"versions":null,"environment":null,"run":{"session_title":metadata}
            })).unwrap();
            project(&mut app, &snapshot).unwrap();
            assert_eq!(app.session_title.as_deref(), expected);
        }
    }

    #[test]
    fn remote_snapshot_renders_confirmed_question_reply_once_as_chat_message() {
        let snapshot: RemoteChatSnapshot = serde_json::from_value(serde_json::json!({
            "session_id":"q", "revision":1, "environment_revision":0,
            "messages":[{"id":"q:1","role":"assistant","parts":[
                {"type":"dynamic-tool","toolName":"ask_user","toolCallId":"q1",
                 "input":{"question":"Which way?","options":["North","South"]},
                 "state":"output-available","output":{"kind":"text","text":"East"}},
                {"type":"text","text":"Heading east."}
            ]}], "previous_cursor":null,"versions":null,"environment":null,"run":null
        }))
        .unwrap();
        let mut app = App::default();
        project(&mut app, &snapshot).unwrap();
        project(&mut app, &snapshot).unwrap();
        assert_eq!(app.transcript.messages.len(), 2);
        assert!(app.transcript.messages[0].role == AppMessageRole::QuestionReply);
        assert_eq!(app.transcript.messages[0].content, "> Which way?\n\nEast");
        assert_eq!(app.transcript.messages[1].content, "Heading east.");
    }

    #[test]
    fn remote_image_projection_attaches_to_user_and_matching_result_with_text_fallback() {
        use serde_json::json;
        let photo = "./api/remote/chat/sessions/pics/attachments/5/images/0";
        let tool = "./api/remote/chat/sessions/pics/attachments/7/tool_images/0";
        let snapshot: RemoteChatSnapshot = serde_json::from_value(json!({
            "session_id":"pics", "revision":1, "environment_revision":0,
            "messages":[
                {"id":"pics:5","role":"user","parts":[
                    {"type":"text","text":"Look at this"},
                    {"type":"file","genericLabel":"photo","genericIndex":1,"mediaType":"image/png","url":photo},
                    {"type":"file","genericLabel":"photo","genericIndex":2,"mediaType":"image/png","url":photo.replace("/5/images/0", "/4/images/1")}
                ]},
                {"id":"pics:6","role":"assistant","parts":[
                    {"type":"dynamic-tool","toolName":"view_image","state":"output-available","toolCallId":"call","call_message":6,"result_message":7,"output":{}},
                    {"type":"file","genericLabel":"tool-image","genericIndex":1,"mediaType":"image/png","toolCallId":"call","url":tool},
                    {"type":"file","genericLabel":"tool-image","genericIndex":2,"mediaType":"image/png","toolCallId":"other","url":tool.replace("/0", "/1")},
                    {"type":"file","genericLabel":"tool-image","genericIndex":3,"mediaType":"image/png","toolCallId":"call","url":tool.replace("/7/tool_images/0", "/8/tool_images/2")}
                ]}
            ],"previous_cursor":null,"versions":null,"environment":null,"run":null
        })).unwrap();
        let keys: Vec<_> = snapshot
            .messages
            .iter()
            .flat_map(|row| preview_parts(row, &snapshot.session_id))
            .map(|(_, key)| key)
            .collect();
        assert_eq!(keys.len(), 2);
        let image = crate::agent::Image::from_bytes(&crate::agent::image::tests::sample(
            image::ImageFormat::Png,
        ))
        .unwrap();
        let config = RemoteConfig {
            server: "http://localhost/".parse().unwrap(),
            credential: Some(crate::remote::client::Credential {
                token: "fixture".into(),
                device_id: uuid::Uuid::new_v4(),
            }),
            credential_file: Default::default(),
            label: "test".into(),
            allow_shell: false,
            skills: vec![],
            config_file: None,
            mcp: Default::default(),
            optional_mcp: vec![],
        };
        let mut previews = PreviewLoader::new(ImageClient::new(&config).unwrap());
        previews.scope = Some((snapshot.session_id.clone(), 0));
        previews
            .cache
            .extend(keys.iter().map(|key| (*key, Some(image.clone()))));
        let mut cached = ConfirmedHistory::new(&snapshot, Language::En, None);
        check_projection(&mut cached, &snapshot, Language::En, None, 0);
        check_projection(&mut cached, &snapshot, Language::En, Some(&previews), 0);
        let mut duplicate = snapshot.clone();
        duplicate.messages.push(snapshot.messages[0].clone());
        check_projection(&mut cached, &duplicate, Language::En, Some(&previews), 2);
        assert!(previews.remember(keys[0], None));
        check_projection(&mut cached, &duplicate, Language::En, Some(&previews), 0);
        assert!(previews.remember(keys[0], Some(image.clone())));
        check_projection(&mut cached, &duplicate, Language::En, Some(&previews), 0);
        let (history, _) = projected_history(&snapshot, Language::En, Some(&previews));
        let Message::User(user) = &history.messages()[0] else {
            panic!("expected user");
        };
        assert_eq!(user.images.len(), 1);
        assert!(user.content.contains("Attachment: Photo 2"));
        assert!(!user.content.contains("Attachment: Photo 1"));
        let Message::ToolResult(result) = &history.messages()[2] else {
            panic!("expected tool result");
        };
        assert_eq!(result.call_id, "call");
        assert_eq!(result.content.images.len(), 1);
        assert_eq!(result.content.images[0].data_url, image.data_url);
        let mut app = App::default();
        project(&mut app, &snapshot).unwrap();
        assert!(app.transcript.history_images.is_empty());
        project_with_previews(&mut app, &snapshot, Some(&previews)).unwrap();
        assert_eq!(
            app.transcript
                .history_images
                .values()
                .map(Vec::len)
                .sum::<usize>(),
            2
        );

        // A newly selected/rejoined session must not reuse previews from the old epoch.
        let empty = RemoteChatSnapshot {
            messages: vec![],
            ..snapshot.clone()
        };
        previews.update_targets(&snapshot.session_id, 1, &empty);
        assert!(previews.cache.is_empty());
        assert!(previews.jobs.is_empty());
    }

    #[test]
    fn projected_user_photos_do_not_duplicate_inline_image_markers() {
        for language in [Language::En, Language::Ru] {
            let mut app = App {
                language,
                ..Default::default()
            };
            let snapshot: RemoteChatSnapshot = serde_json::from_value(serde_json::json!({
                "session_id":"photos", "revision":1, "environment_revision":0,
                "messages":[
                    {"role":"user","parts":[
                        {"type":"text","text":"Compare [Image 3] and [Image 4]"},
                        {"type":"file","filename":"report.pdf"},
                        {"type":"file","filename":"Фото 1","genericLabel":"photo","genericIndex":1},
                        {"type":"file","filename":"Фото 2","genericLabel":"photo","genericIndex":2}
                    ]},
                    {"role":"user","parts":[
                        {"type":"text","text":""},
                        {"type":"file","filename":"Фото 1","genericLabel":"photo","genericIndex":1}
                    ]}
                ],"previous_cursor":null,"versions":null,"environment":null,"run":null
            }))
            .unwrap();
            project(&mut app, &snapshot).unwrap();
            assert_eq!(
                app.transcript.messages[0].content,
                language.pick(
                    "Compare [Image 3] and [Image 4]\n[Attachment: report.pdf — available in server history]",
                    "Compare [Image 3] and [Image 4]\n[Вложение: report.pdf — доступно в истории на сервере]",
                )
            );
            assert!(
                app.transcript.messages[1]
                    .content
                    .contains(language.pick("Photo 1", "Фото 1"))
            );
        }
    }

    #[test]
    fn projected_generic_attachment_labels_follow_language_and_keep_real_filenames() {
        for language in [Language::En, Language::Ru] {
            for role in ["user", "assistant"] {
                let mut app = App {
                    language,
                    ..Default::default()
                };
                let snapshot: RemoteChatSnapshot = serde_json::from_value(serde_json::json!({
                    "session_id":"labels", "revision":1, "environment_revision":0,
                    "messages":[{"role":role,"parts":[
                        {"type":"file","filename":"Фото 1","genericLabel":"photo","genericIndex":1},
                        {"type":"file","filename":"Tool image 2","genericLabel":"tool-image","genericIndex":2},
                        {"type":"file","filename":"Фото 3.png"},
                        {"type":"file","filename":"zero.png","genericLabel":"photo","genericIndex":0},
                        {"type":"file","filename":"fraction.png","genericLabel":"photo","genericIndex":1.5},
                        {"type":"file","filename":"unknown.png","genericLabel":"unknown","genericIndex":1}
                    ]}], "previous_cursor":null,"versions":null,"environment":null,"run":null
                })).unwrap();
                project(&mut app, &snapshot).unwrap();
                let text = app
                    .transcript
                    .messages
                    .iter()
                    .map(|row| row.content.as_str())
                    .collect::<Vec<_>>()
                    .join("\n");
                for expected in [
                    language.pick("Attachment: Photo 1 —", "Вложение: Фото 1 —"),
                    language.pick(
                        "Attachment: Tool image 2 —",
                        "Вложение: Изображение инструмента 2 —",
                    ),
                    "Фото 3.png",
                    "zero.png",
                    "fraction.png",
                    "unknown.png",
                ] {
                    assert!(
                        text.contains(expected),
                        "{role}: missing {expected}: {text}"
                    );
                }
            }
        }
    }

    #[test]
    fn bilingual_remote_disconnect_and_history_wrappers() {
        for (language, disconnected, full, attachment, approval) in [
            (
                Language::En,
                "Local environment disconnected:",
                "Full message remains in server history",
                "Attachment:",
                "exceeds the terminal review limit",
            ),
            (
                Language::Ru,
                "Локальное окружение отключено:",
                "Полное сообщение остаётся в истории на сервере",
                "Вложение:",
                "превышает лимит просмотра в терминале",
            ),
        ] {
            let mut app = App {
                language,
                ..Default::default()
            };
            report_disconnect(&mut app, Err(anyhow::anyhow!("raw diagnostic")));
            assert!(
                app.transcript
                    .messages
                    .last()
                    .unwrap()
                    .content
                    .starts_with(disconnected)
            );
            assert!(
                app.transcript
                    .messages
                    .last()
                    .unwrap()
                    .content
                    .contains("raw diagnostic")
            );
            let snapshot: RemoteChatSnapshot = serde_json::from_value(serde_json::json!({
                "session_id":"localized", "revision":1, "environment_revision":0,
                "messages":[{"role":"user","parts":[{"type":"text","text":"literal [Image 1]","truncated":true},{"type":"file","filename":"photo.png"}]}],
                "previous_cursor":null,"versions":null,"environment":null,
                "run":{"approval_unavailable":{"id":"approval-id"}}
            })).unwrap();
            project(&mut app, &snapshot).unwrap();
            let text = app
                .transcript
                .messages
                .iter()
                .map(|row| row.content.as_str())
                .collect::<Vec<_>>()
                .join("\n");
            for expected in [
                full,
                attachment,
                approval,
                "literal [Image 1]",
                "photo.png",
                "/deny approval-id",
            ] {
                assert!(text.contains(expected), "missing {expected}: {text}");
            }
        }
    }

    #[test]
    fn disconnect_reports_error_chain_without_terminal_controls() {
        let mut app = App::default();
        report_disconnect(
            &mut app,
            Err(anyhow::anyhow!("socket failed\u{1b}[31m").context("transport stopped")),
        );
        let text = &app.transcript.messages.last().unwrap().content;
        assert!(text.contains("transport stopped"), "{text}");
        assert!(text.contains("socket failed"), "{text}");
        assert!(!text.contains('\u{1b}'), "terminal control leaked");
        assert!(text.contains("/attach"));
    }

    #[test]
    fn session_pages_validate_rows_and_escape_titles() {
        use serde_json::json;
        let page =
            session_rows(json!([{"id":"one","title":"hello\n\u{1b}[31mworld"}]), 30).unwrap();
        assert_eq!(page[0].0.as_str(), "one");
        assert!(!page[0].1.title.chars().any(char::is_control));
        for value in [
            json!({"sessions":[]}),
            json!([{"title":"missing ID"}]),
            json!([{"id":"","title":"empty ID"}]),
            json!([{"id":"bad\nID","title":"control"}]),
            json!([{"id":"one"}]),
            json!(vec![json!({"id":"one","title":"too many"}); 31]),
        ] {
            assert!(session_rows(value, 30).is_err());
        }
    }

    #[tokio::test]
    async fn cancelled_close_keeps_cleanup_task_joinable() {
        let directory = tempfile::tempdir().unwrap();
        let config = RemoteConfig {
            credential: None,
            server: "http://localhost/".parse().unwrap(),
            credential_file: directory.path().join("remote/device.json"),
            label: "test".into(),
            allow_shell: false,
            skills: vec![],
            config_file: None,
            mcp: Default::default(),
            optional_mcp: vec![],
        };
        let environment = LocalEnvironment::open(&config, directory.path())
            .await
            .unwrap();
        let (stop, stopped) = oneshot::channel();
        let (release, released) = oneshot::channel();
        let (started, closing) = oneshot::channel();
        let local = environment.clone();
        let task = tokio::spawn(async move {
            stopped.await?;
            let _ = started.send(());
            released.await?;
            local.close().await
        });
        let mut binding = Binding {
            session: SessionId::new("same"),
            stop: Some(stop),
            task,
            environment,
            directory_prompts: None,
        };
        {
            let close = binding.close();
            tokio::pin!(close);
            tokio::select! {
                result = &mut close => panic!("cleanup completed before release: {result:?}"),
                result = closing => result.unwrap(),
            }
        }
        assert!(binding.stop.is_none());
        assert!(!binding.task.is_finished());
        release.send(()).unwrap();
        binding.close().await.unwrap();
    }
}

#[derive(Default)]
pub(super) struct Projection {
    confirmed: Option<Box<ConfirmedHistory>>,
    session: Option<SessionId>,
    revision: Option<(i64, u64)>,
}
impl Projection {
    #[cfg(test)]
    pub(super) fn resynchronize(
        &mut self,
        app: &mut App,
        snapshot: &RemoteChatSnapshot,
    ) -> anyhow::Result<bool> {
        self.apply(app, snapshot, true, None)
    }
    pub(super) fn accept(
        &mut self,
        app: &mut App,
        snapshot: &RemoteChatSnapshot,
    ) -> anyhow::Result<bool> {
        self.apply(app, snapshot, false, None)
    }

    fn apply(
        &mut self,
        app: &mut App,
        snapshot: &RemoteChatSnapshot,
        resynchronized: bool,
        previews: Option<&PreviewLoader>,
    ) -> anyhow::Result<bool> {
        if !self.accepts(snapshot, resynchronized) {
            return Ok(false);
        }
        self.render(app, snapshot, previews, resynchronized)?;
        self.session = Some(snapshot.session_id.clone());
        self.revision = Some((snapshot.revision, snapshot.environment_revision));
        Ok(true)
    }

    // Local repaints must not advance the observer revision fence. Only cache
    // confirmed rows: live tools, notices, approvals and plans still reconcile.
    fn render(
        &mut self,
        app: &mut App,
        snapshot: &RemoteChatSnapshot,
        previews: Option<&PreviewLoader>,
        reset: bool,
    ) -> anyhow::Result<()> {
        if reset {
            self.confirmed = None;
        }
        let history = self.confirmed.get_or_insert_with(|| {
            Box::new(ConfirmedHistory::new(snapshot, app.language, previews))
        });
        history.update(snapshot, app.language, previews);
        project_snapshot(app, snapshot, &history.session, history.versions.clone())
    }

    fn accepts(&self, snapshot: &RemoteChatSnapshot, resynchronized: bool) -> bool {
        self.session
            .as_ref()
            .is_none_or(|id| id == &snapshot.session_id)
            && !self.revision.is_some_and(|(history, environment)| {
                snapshot.revision < history
                    || (snapshot.revision == history
                        && !resynchronized
                        && snapshot.environment_revision <= environment)
            })
    }
}

// Prefer recent history; older images remain available in server history. Failed or over-budget
// targets are remembered while in this window, so run/environment updates cannot cause retries.
const MAX_PREVIEWS: usize = 12;
const MAX_CACHED_PREVIEW_BYTES: usize = 24 * 1024 * 1024;

struct PreviewLoader {
    generation: Arc<()>,
    client: ImageClient,
    scope: Option<(SessionId, u64)>,
    targets: Vec<ImageAttachment>,
    cache: HashMap<ImageAttachment, Option<crate::agent::Image>>,
    jobs: JoinSet<(ImageAttachment, Option<crate::agent::Image>)>,
}

impl PreviewLoader {
    fn new(client: ImageClient) -> Self {
        Self {
            client,
            generation: Arc::new(()),
            scope: None,
            targets: Vec::new(),
            cache: HashMap::new(),
            jobs: JoinSet::new(),
        }
    }

    fn update_targets(&mut self, session: &SessionId, epoch: u64, snapshot: &RemoteChatSnapshot) {
        if self
            .scope
            .as_ref()
            .is_none_or(|(id, generation)| id != session || *generation != epoch)
        {
            self.jobs = JoinSet::new();
            self.scope = Some((session.clone(), epoch));
            self.cache.clear();
            self.generation = Arc::new(());
        }
        self.targets.clear();
        if &snapshot.session_id == session {
            'rows: for row in snapshot.messages.iter().rev() {
                for (_, attachment) in preview_parts(row, session) {
                    if !self.targets.contains(&attachment) {
                        self.targets.push(attachment);
                    }
                    if self.targets.len() == MAX_PREVIEWS {
                        break 'rows;
                    }
                }
            }
        }
        let before = self.cache.values().filter(|image| image.is_some()).count();
        self.cache.retain(|key, _| self.targets.contains(key));
        if self.cache.values().filter(|image| image.is_some()).count() != before {
            self.generation = Arc::new(());
        }
        self.start_next();
    }

    fn start_next(&mut self) {
        if !self.jobs.is_empty() {
            return;
        }
        let Some((session, _)) = &self.scope else {
            return;
        };
        let mut available = MAX_CACHED_PREVIEW_BYTES;
        for &key in &self.targets {
            match self.cache.get(&key) {
                Some(image) => {
                    available -= image.as_ref().map_or(0, |image| image.data_url.len());
                }
                None => {
                    // Base64 expands the image by 4/3; reserve room for the data URL header.
                    let budget = (available.saturating_sub(32) / 4 * 3).min(MAX_PREVIEW_BYTES);
                    if budget == 0 {
                        break;
                    }
                    let client = self.client.clone();
                    let session = session.clone();
                    self.jobs.spawn(async move {
                        (key, client.fetch(&session, key, budget).await.ok())
                    });
                    break;
                }
            }
        }
    }

    fn remember(&mut self, key: ImageAttachment, image: Option<crate::agent::Image>) -> bool {
        let mut changed = image.is_some();
        changed |= self.cache.insert(key, image).flatten().is_some();
        let mut available = MAX_CACHED_PREVIEW_BYTES;
        for key in &self.targets {
            if let Some(entry @ Some(_)) = self.cache.get_mut(key) {
                let bytes = entry.as_ref().unwrap().data_url.len();
                if bytes <= available {
                    available -= bytes;
                } else {
                    // Don't let old previews exhaust the budget for a newly sent image.
                    *entry = None;
                    changed = true;
                }
            }
        }
        if changed {
            self.generation = Arc::new(());
        }
        changed
    }

    async fn next(&mut self) -> bool {
        if self.jobs.is_empty() {
            return std::future::pending().await;
        }
        let mut changed = false;
        if let Some(Ok((key, image))) = self.jobs.join_next().await
            && self.targets.contains(&key)
        {
            changed = self.remember(key, image);
        }
        self.start_next();
        changed
    }
}

fn row_parts(row: &serde_json::Value) -> &[serde_json::Value] {
    row["parts"].as_array().map(Vec::as_slice).unwrap_or(&[])
}

pub(crate) fn preview_parts<'a>(
    row: &'a serde_json::Value,
    session: &SessionId,
) -> impl Iterator<Item = (usize, ImageAttachment)> + 'a {
    let start = row["id"].as_str().and_then(|id| {
        let (id, index) = id.rsplit_once(':')?;
        (id == session.as_str())
            .then(|| message_index(index))
            .flatten()
    });
    let parts = row_parts(row);
    let user = row["role"] == "user";
    let tools: HashMap<_, _> = if row["role"] == "assistant" && start.is_some() {
        parts
            .iter()
            .filter_map(|part| {
                if part["type"] != "dynamic-tool"
                    || !matches!(
                        part["state"].as_str(),
                        Some("output-available" | "output-error")
                    )
                {
                    return None;
                }
                let call = usize::try_from(part["call_message"].as_u64()?).ok()?;
                let result = usize::try_from(part["result_message"].as_u64()?).ok()?;
                (call >= start? && result > call).then_some((result, part["toolCallId"].as_str()?))
            })
            .collect()
    } else {
        HashMap::new()
    };
    let session = session.clone();
    parts
        .iter()
        .enumerate()
        .filter_map(move |(position, part)| {
            let start = start?;
            if part["type"] != "file" {
                return None;
            }
            let key = ImageAttachment::parse(
                &session,
                part["url"].as_str()?,
                part["mediaType"].as_str()?,
            )?;
            let index = usize::try_from(part["genericIndex"].as_u64()?).ok()?;
            if key.index.checked_add(1) != Some(index) {
                return None;
            }
            let matches = if user {
                !key.tool
                    && key.message == start
                    && part["genericLabel"] == "photo"
                    && part["toolCallId"].is_null()
            } else {
                key.tool
                    && part["genericLabel"] == "tool-image"
                    && tools.get(&key.message).copied() == Some(part["toolCallId"].as_str()?)
            };
            matches.then_some((position, key))
        })
}

fn attachment_label(part: &serde_json::Value, language: Language) -> String {
    if let Some(index) = part["genericIndex"].as_u64().filter(|index| *index > 0) {
        match part["genericLabel"].as_str() {
            Some("photo") => return format!("{} {index}", language.pick("Photo", "Фото")),
            Some("tool-image") => {
                return format!(
                    "{} {index}",
                    language.pick("Tool image", "Изображение инструмента")
                );
            }
            _ => {}
        }
    }
    part["filename"]
        .as_str()
        .unwrap_or(language.pick("file", "файл"))
        .to_owned()
}

fn attachment_notice(part: &serde_json::Value, language: Language) -> String {
    let label = attachment_label(part, language);
    language
        .pick(
            &format!("[Attachment: {label} — available in server history]"),
            &format!("[Вложение: {label} — доступно в истории на сервере]"),
        )
        .to_owned()
}

#[cfg(test)]
pub(super) fn project(app: &mut App, snapshot: &RemoteChatSnapshot) -> anyhow::Result<()> {
    project_with_previews(app, snapshot, None)
}

#[cfg(test)]
fn project_with_previews(
    app: &mut App,
    snapshot: &RemoteChatSnapshot,
    previews: Option<&PreviewLoader>,
) -> anyhow::Result<()> {
    let (session, versions) = projected_history(snapshot, app.language, previews);
    project_snapshot(app, snapshot, &session, versions)
}

type Versions = HashMap<usize, crate::agent::session::branches::MessageVersions>;

#[cfg(test)]
fn projected_history(
    snapshot: &RemoteChatSnapshot,
    language: Language,
    previews: Option<&PreviewLoader>,
) -> (Session, Versions) {
    let mut full = ConfirmedHistory::new(snapshot, language, previews);
    full.append(snapshot, previews, 0);
    (full.session, full.versions)
}

// Keep the entire wire prefix, not just row IDs: tools can finish in place.
// Compare object iteration order too (tool JSON may be rendered verbatim).
fn same_wire_value(a: &serde_json::Value, b: &serde_json::Value) -> bool {
    use serde_json::Value;
    match (a, b) {
        (Value::Array(a), Value::Array(b)) => {
            a.len() == b.len() && a.iter().zip(b).all(|(x, y)| same_wire_value(x, y))
        }
        (Value::Object(a), Value::Object(b)) => {
            a.len() == b.len()
                && a.iter()
                    .zip(b)
                    .all(|((k, x), (l, y))| k == l && same_wire_value(x, y))
        }
        (Value::Number(a), Value::Number(b)) if a.is_f64() && b.is_f64() => {
            a.as_f64().map(f64::to_bits) == b.as_f64().map(f64::to_bits)
        }
        _ => a == b,
    }
}

struct ConfirmedHistory {
    rows: Vec<serde_json::Value>,
    branches: serde_json::Value,
    cursor: Option<String>,
    language: Language,
    generation: Option<Arc<()>>,
    session: Session,
    versions: Versions,
    user_turn: usize,
    seen: HashSet<ImageAttachment>,
    source_rows: std::collections::BTreeMap<u64, usize>,
}

impl ConfirmedHistory {
    fn new(
        snapshot: &RemoteChatSnapshot,
        language: Language,
        previews: Option<&PreviewLoader>,
    ) -> Self {
        Self {
            rows: Vec::new(),
            branches: snapshot.versions.clone(),
            cursor: snapshot.previous_cursor.clone(),
            language,
            generation: previews.map(|p| p.generation.clone()),
            session: Session::new(snapshot.session_id.clone()),
            versions: Versions::new(),
            user_turn: 0,
            seen: HashSet::new(),
            source_rows: Default::default(),
        }
    }

    // Returns the number of wire rows reused, including rows emitting no messages.
    fn update(
        &mut self,
        snapshot: &RemoteChatSnapshot,
        language: Language,
        previews: Option<&PreviewLoader>,
    ) -> usize {
        let same_images = match (&self.generation, previews) {
            (None, None) => true,
            (Some(old), Some(loader)) => Arc::ptr_eq(old, &loader.generation),
            _ => false,
        };
        if !same_images
            || self.language != language
            || self.session.id() != &snapshot.session_id
            || self.cursor != snapshot.previous_cursor
            || !same_wire_value(&self.branches, &snapshot.versions)
            || self.rows.len() > snapshot.messages.len()
            || !self
                .rows
                .iter()
                .zip(&snapshot.messages)
                .all(|(a, b)| same_wire_value(a, b))
        {
            *self = Self::new(snapshot, language, previews);
        }
        let start = self.rows.len();
        if start < snapshot.messages.len() {
            self.append(snapshot, previews, start);
            self.rows.extend_from_slice(&snapshot.messages[start..]);
        }
        start
    }

    fn append(
        &mut self,
        snapshot: &RemoteChatSnapshot,
        previews: Option<&PreviewLoader>,
        start: usize,
    ) {
        use crate::agent::{
            AssistantMessage, UserMessage,
            message::{ToolCall, ToolOutput, ToolResult},
        };

        let language = self.language;
        let Self {
            session,
            versions,
            user_turn,
            seen,
            source_rows,
            ..
        } = self;
        let cache = previews
            .filter(|previews| {
                !previews.cache.is_empty()
                    && previews
                        .scope
                        .as_ref()
                        .is_some_and(|(id, _)| id == &snapshot.session_id)
            })
            .map(|previews| &previews.cache);
        for row in &snapshot.messages[start..] {
            let parts = row_parts(row);
            let mut loaded = HashSet::new();
            let mut images: HashMap<usize, Vec<crate::agent::Image>> = HashMap::new();
            if let Some(cache) = cache {
                for (position, key) in preview_parts(row, &snapshot.session_id) {
                    if let Some(Some(image)) = cache.get(&key) {
                        loaded.insert(position);
                        if seen.insert(key) {
                            images.entry(key.message).or_default().push(image.clone());
                        }
                    }
                }
            }
            if row["role"] == "user" {
                if let (Some(ids), Some(current)) =
                    (row["versions"].as_array(), row["version"].as_u64())
                {
                    versions.insert(
                        *user_turn,
                        crate::agent::session::branches::MessageVersions {
                            ids: ids
                                .iter()
                                .filter_map(|id| id.as_str().map(str::to_owned))
                                .collect(),
                            current: current as usize,
                        },
                    );
                }
                *user_turn += 1;
                let inline_images: usize = parts
                    .iter()
                    .filter(|part| part["type"] == "text")
                    .filter_map(|part| part["text"].as_str())
                    .map(inline_image_count)
                    .sum();
                let is_photo = |part: &serde_json::Value| {
                    part["type"] == "file"
                        && part["genericLabel"] == "photo"
                        && part["genericIndex"].as_u64().is_some_and(|index| index > 0)
                };
                let photos_have_markers = inline_images > 0
                    && inline_images >= parts.iter().filter(|part| is_photo(part)).count();
                let content = parts
                    .iter()
                    .enumerate()
                    .filter_map(|(position, part)| match part["type"].as_str() {
                        Some("text") => Some(format!(
                            "{}{}",
                            part["text"].as_str().unwrap_or(""),
                            if part["truncated"] == true {
                                language.pick(
                                    "\n[Full message remains in server history]",
                                    "\n[Полное сообщение остаётся в истории на сервере]",
                                )
                            } else {
                                ""
                            }
                        )),
                        Some("file")
                            if !loaded.contains(&position)
                                && !(photos_have_markers && is_photo(part)) =>
                        {
                            Some(attachment_notice(part, language))
                        }
                        _ => None,
                    })
                    .collect::<Vec<_>>()
                    .join("\n");
                session.push(Message::User(UserMessage {
                    browser_client_id: None,
                    browser_context: None,
                    content,
                    files: vec![],
                    images: images.into_values().next().unwrap_or_default(),
                }));
                continue;
            }
            for (position, part) in parts.iter().enumerate() {
                if let Some(index) = part["message_index"]
                    .as_u64()
                    .or_else(|| part["call_message"].as_u64())
                {
                    source_rows.insert(index, session.messages().len());
                }
                match part["type"].as_str() {
                    Some("text") => {
                        let mut text = part["text"].as_str().unwrap_or("").to_owned();
                        if part["truncated"] == true {
                            text.push_str(language.pick(
                                "\n[Full message remains in server history]",
                                "\n[Полное сообщение остаётся в истории на сервере]",
                            ));
                        }
                        session.push(Message::Assistant(AssistantMessage {
                            phase: None,
                            content: text,
                        }));
                        if let Ok(mut work) =
                            serde_json::from_value::<crate::agent::session::FinishedWork>(
                                part["finished_work"].clone(),
                            )
                            && let Some((_, first)) = source_rows.range(work.first as u64..).next()
                        {
                            work.first = *first;
                            session.record_finished_work(session.messages().len() - 1, work);
                        }
                    }
                    Some("dynamic-tool") => {
                        let mut name = part["toolName"].as_str().unwrap_or("tool").to_owned();
                        if let Some(origin) = part["origin"].as_object() {
                            let field = |key: &str| {
                                origin
                                    .get(key)
                                    .and_then(serde_json::Value::as_str)
                                    .unwrap_or("")
                                    .chars()
                                    .flat_map(char::escape_debug)
                                    .collect::<String>()
                            };
                            name = format!("{} · {}", field("tool_id"), field("label"));
                        }
                        let call_id = part["toolCallId"].as_str().unwrap_or("").to_owned();
                        session.push(Message::ToolCall(ToolCall {
                            call_id: call_id.clone(),
                            name,
                            arguments: part["input"].clone(),
                        }));
                        if matches!(
                            part["state"].as_str(),
                            Some("output-available" | "output-error")
                        ) {
                            let output = if part["state"] == "output-error" {
                                serde_json::json!({"error":part["errorText"]})
                            } else {
                                part["output"].clone()
                            };
                            session.push(Message::ToolResult(ToolResult {
                                call_id,
                                content: ToolOutput {
                                    output,
                                    images: part["result_message"]
                                        .as_u64()
                                        .and_then(|index| usize::try_from(index).ok())
                                        .and_then(|index| images.remove(&index))
                                        .unwrap_or_default(),
                                },
                            }));
                        }
                    }
                    Some("file") if !loaded.contains(&position) => {
                        session.push(Message::Assistant(AssistantMessage {
                            phase: None,
                            content: attachment_notice(part, language),
                        }));
                    }
                    _ => (),
                }
            }
        }
    }
}

fn project_snapshot(
    app: &mut App,
    snapshot: &RemoteChatSnapshot,
    session: &Session,
    versions: Versions,
) -> anyhow::Result<()> {
    if let Some(index) = app
        .transcript
        .streaming_message
        .take()
        .filter(|index| *index < app.transcript.messages.len())
    {
        app.transcript.messages.remove(index);
        app.remove_full_tool(index);
    }
    app.transcript
        .messages
        .retain(|row| row.role != AppMessageRole::Approval);
    app.transcript.full_tools.clear();
    app.transcript.live_tools.clear();
    refresh_history(app, session);
    app.versions = versions;
    let run = snapshot.run.as_ref().unwrap_or(&serde_json::Value::Null);
    app.session_title = run["session_title"]
        .as_str()
        .filter(|title| !title.trim().is_empty())
        .map(str::to_owned);
    app.set_pending_question(serde_json::from_value(run["pending_question"].clone())?);
    app.set_async_questions(if run["async_questions"].is_null() {
        vec![]
    } else {
        serde_json::from_value(run["async_questions"].clone())?
    });
    reconcile_waiting(
        app,
        run["queued"].as_array().map(Vec::as_slice).unwrap_or(&[]),
    );
    if let Some(error) = run["history_error"].as_str() {
        app.set_copy_notice(format!(
            "{}: {error}",
            app.language.pick("History", "История")
        ));
    }
    if run["clear_completed_plan"] == true && app.plan_completed {
        app.plan = None;
        app.plan_completed = false;
    }
    app.model = run["model"]
        .as_str()
        .unwrap_or(app.language.pick("server agent", "агент на сервере"))
        .into();
    app.model_override = run["model_override"].as_str().map(str::to_owned);
    app.context_tokens = run["context_tokens"].as_u64();
    app.context_limit = run["context_limit"].as_u64();
    app.context_compaction_threshold = run["context_compaction_threshold"].as_u64();
    let cost = &run["session_cost"];
    app.session_cost = cost["total_usd"].as_f64().zip(cost["partial"].as_bool());
    if app.remote_environment.is_none() {
        app.remote_environment = Some(String::new());
        app.remote_connection = Some("detached");
    }
    app.status = if run["busy"] == true {
        Status::Working
    } else if run["phase"] == "Completed" {
        Status::Done
    } else if run["phase"].get("Failed").is_some() {
        Status::Error
    } else if run["phase"] == "Cancelled" {
        Status::Stopped
    } else {
        Status::Ready
    };
    app.task_started_at = serde_json::from_value(run["started_at"].clone()).ok();
    app.task_finished_at = serde_json::from_value(run["finished_at"].clone()).ok();
    app.remember_completed_work();
    app.compaction_progress = serde_json::from_value(run["compaction"]["progress"].clone()).ok();
    app.compacting = run["compaction"]["status"] == "preparing"
        && run["compaction"]["progress"]["finished_at"].is_null();
    if let Some(live) = run["live"]["current"]
        .as_object()
        .filter(|live| live.get("status").and_then(|v| v.as_str()) != Some("Committed"))
    {
        if let Some(text) = live
            .get("text")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
        {
            let index = app.transcript.messages.len();
            app.push_kodrik_message(text.into());
            app.transcript.streaming_message = Some(index);
        }
    }
    let preview = &run["live"]["tool_output"];
    if matches!(app.status, Status::Working)
        && let Some(call_id) = preview["call_id"].as_str()
        && let Ok(output) = serde_json::from_value(preview["output"].clone())
    {
        super::show_progress(
            app,
            crate::agent::AgentEvent::ToolOutput {
                call_id: call_id.into(),
                output,
            },
        );
    }
    app.audit_mode = serde_json::from_value(run["command_audit_mode"].clone()).unwrap_or_default();
    let approval = run["command_approvals"]
        .as_array()
        .and_then(|approvals| approvals.first())
        .map(|approval| {
            serde_json::from_value::<crate::agent::command_audit::CommandApproval>(approval.clone())
        })
        .transpose()?;
    if let Some(approval) = &approval {
        approvals::show(app, &snapshot.session_id, approval);
        if app.approval.as_ref().map(|a| &a.id) != Some(&approval.id) {
            app.approval_choice = Some(0);
        }
    }
    app.approval = approval;
    if let Some(id) = run["approval_unavailable"]["id"].as_str() {
        let id = id.escape_debug().to_string();
        app.push_kodrik_message(app.language.pick(&format!("Approval {id} exceeds the terminal review limit. Allow is unavailable; review the complete call in Web Chat or reject with /deny {id}."), &format!("Запрос {id} превышает лимит просмотра в терминале. Разрешение недоступно; просмотрите полный вызов в веб-чате или отклоните через /deny {id}.")).to_owned());
    }
    app.audit_session = Some(snapshot.session_id.clone());
    if run["phase"].get("EnvironmentPaused").is_some() {
        app.push_kodrik_message(app.language.pick("Device disconnected. History is saved; reconnect and send a new message to continue.","Связь с устройством потеряна. История сохранена; подключите устройство и отправьте новое сообщение для продолжения.").into());
    }
    if let Some(reason) = run["blocked_reason"].as_str().filter(|reason| {
        !app.has_stopped_work()
            || !matches!(
                *reason,
                "Stopped by user"
                    | "Stopped by user; queued follow-ups require new input"
                    | "Stopped by user; queued follow-ups require new input or continue"
            )
    }) {
        let translated = match reason {
            "Stopped by user" => "Остановлено пользователем",
            "Stopped by user; queued follow-ups require new input" => {
                "Остановлено пользователем; для продолжения очереди отправьте новое сообщение"
            }
            "Stopped by user; queued follow-ups require new input or continue" => {
                "Остановлено пользователем; для продолжения очереди отправьте новое сообщение или используйте /continue"
            }
            _ => reason,
        };
        app.push_kodrik_message(app.language.pick(reason, translated).into());
    }
    Ok(())
}

fn defer(queue: &mut std::collections::VecDeque<Event>, event: Event) -> bool {
    // Hover and resize are hints, not user input. They must never cancel an RPC.
    fn hint(event: &Event) -> bool {
        matches!(
            event,
            Event::Resize(..)
                | Event::Mouse(crossterm::event::MouseEvent {
                    kind: MouseEventKind::Moved,
                    ..
                })
        )
    }
    if matches!(&event,Event::Paste(text) if text.len()>64*1024) {
        return false;
    }
    if hint(&event) {
        queue.retain(|old| {
            !hint(old) || std::mem::discriminant(old) != std::mem::discriminant(&event)
        });
    }
    if queue.len() >= 64 {
        if hint(&event) {
            return true;
        }
        let Some(i) = queue.iter().position(hint) else {
            return false;
        };
        queue.remove(i);
    }
    queue.push_back(event);
    true
}

#[test]
fn pointer_flood_does_not_displace_pending_input() {
    let mut queue = std::collections::VecDeque::new();
    let moved = |column| {
        Event::Mouse(crossterm::event::MouseEvent {
            kind: MouseEventKind::Moved,
            column,
            row: 1,
            modifiers: KeyModifiers::NONE,
        })
    };
    for n in 0..500 {
        assert!(defer(&mut queue, moved(n)));
        assert!(defer(&mut queue, Event::Resize(n, 20)));
    }
    assert!(queue.contains(&moved(499)));
    assert!(queue.contains(&Event::Resize(499, 20)));
    for n in 0..64 {
        assert!(defer(&mut queue, Event::Paste(n.to_string())));
    }
    assert!(defer(&mut queue, moved(1)));
    assert!(!defer(&mut queue, Event::FocusLost));
    assert_eq!(queue.pop_front(), Some(Event::Paste("0".into())));
    assert!(!defer(&mut queue, Event::Paste("x".repeat(65537))));
}

#[cfg(test)]
fn check_projection(
    cached: &mut ConfirmedHistory,
    snapshot: &RemoteChatSnapshot,
    language: Language,
    previews: Option<&PreviewLoader>,
    reused: usize,
) {
    assert_eq!(cached.update(snapshot, language, previews), reused);
    let (full, versions) = projected_history(snapshot, language, previews);
    assert_eq!(cached.session.id(), full.id());
    assert_eq!(cached.versions, versions);
    assert_eq!(
        serde_json::to_value(cached.session.messages()).unwrap(),
        serde_json::to_value(full.messages()).unwrap()
    );
    for i in 0..full.messages().len() {
        assert_eq!(
            serde_json::to_value(cached.session.finished_work(i)).unwrap(),
            serde_json::to_value(full.finished_work(i)).unwrap()
        );
    }
}

#[test]
fn confirmed_projection_matches_cold_history_across_edits_and_appends() {
    use serde_json::json;
    let mut snap: RemoteChatSnapshot = serde_json::from_value(json!({
        "session_id":"projection", "revision":1, "environment_revision":0,
        "messages":[
            {"role":"user","parts":[{"type":"text","text":"start","truncated":true}]},
            {"role":"assistant","parts":[{"type":"dynamic-tool","call_message":5,"toolCallId":"a","state":"output-available","output":{"value":1}}]}
        ], "versions":null,"previous_cursor":null,"environment":null,"run":null
    })).unwrap();
    let mut cache = ConfirmedHistory::new(&snap, Language::En, None);
    check_projection(&mut cache, &snap, Language::En, None, 0);
    snap.run = Some(json!({"busy":true}));
    check_projection(&mut cache, &snap, Language::En, None, 2);
    snap.messages.push(json!({"role":"assistant","parts":[{"type":"text","text":"done","message_index":9,"finished_work":{"first":5,"started_at":"2026-01-01T10:00:00Z","finished_at":"2026-01-01T10:00:05Z"}}]}));
    snap.messages
        .push(json!({"role":"user","versions":["a","b"],"version":1,"parts":[]}));
    check_projection(&mut cache, &snap, Language::En, None, 2);
    assert_eq!(cache.session.finished_work(3).unwrap().first, 1);
    assert_eq!(cache.versions[&1].current, 1);
    snap.messages[1]["parts"][0]["output"]["value"] = json!(2);
    check_projection(&mut cache, &snap, Language::En, None, 0);
    snap.messages[3]["version"] = json!(0);
    check_projection(&mut cache, &snap, Language::En, None, 0);
    snap.versions = json!({"branch":"other"});
    check_projection(&mut cache, &snap, Language::En, None, 0);
    check_projection(&mut cache, &snap, Language::Ru, None, 0);
    snap.messages.insert(0, json!({"role":"user","parts":[]}));
    check_projection(&mut cache, &snap, Language::Ru, None, 0);
    snap.messages.truncate(2);
    check_projection(&mut cache, &snap, Language::Ru, None, 0);
    let mut projection = Projection::default();
    let mut app = App::default();
    assert!(projection.accept(&mut app, &snap).unwrap());
    // Simulate stale derived state: an equal-revision resync must discard it.
    projection.confirmed.as_mut().unwrap().user_turn = 99;
    assert!(!projection.accept(&mut app, &snap).unwrap());
    assert!(projection.resynchronize(&mut app, &snap).unwrap());
    assert_eq!(projection.confirmed.unwrap().user_turn, 2);
}
