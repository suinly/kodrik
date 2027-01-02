use super::{
    Settings,
    auth::{AuthStore, Identity, request_token},
    chat_stream::{SnapshotProjection, attach_associative_recall, history},
    server::valid_origin,
};
use crate::agent::{
    AgentRunner,
    inbox::BusyMode,
    session::activity::{SidebarSample, init_sidebar_revision},
    session::{Session, SessionId, SessionStore, SqliteSessionStore},
};
use axum::{
    Extension, Json, Router,
    extract::{DefaultBodyLimit, OriginalUri, Path, Request, State},
    http::{HeaderMap, Method, StatusCode, header},
    middleware::{self, Next},
    response::{
        IntoResponse, Redirect, Response, Sse,
        sse::{Event, KeepAlive},
    },
    routing::{get, post},
};
use futures::StreamExt;
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet},
    convert::Infallible,
    path::Path as FsPath,
    sync::Arc,
    time::Duration,
};
use tokio::sync::{Mutex, Semaphore, mpsc};

#[path = "chat_browser_context.rs"]
mod browser_context;

#[path = "admin_users.rs"]
mod admin_users;
#[path = "chat_agent_profiles.rs"]
mod agent_profiles;
#[path = "chat_approvals.rs"]
mod approvals;
#[path = "chat_forms.rs"]
mod forms;
#[path = "chat_horizon.rs"]
mod horizon;
#[path = "horizon_control.rs"]
pub(crate) mod horizon_control;
tokio::task_local! {pub(crate) static WEB_REQUEST: String;}
tokio::task_local! {pub(crate) static HORIZON_CHAT: Chat;}
#[path = "chat_management.rs"]
mod management;
#[path = "chat_models.rs"]
mod models;
#[path = "chat_push.rs"]
mod push;
#[path = "remote_chat.rs"]
mod remote;
#[cfg(test)]
#[path = "remote_chat_tests.rs"]
mod remote_chat_tests;
#[path = "chat_service.rs"]
mod service;
#[path = "chat_subagents.rs"]
mod subagents;
#[path = "chat_titles.rs"]
mod titles;
#[cfg(test)]
#[path = "chat_user_tests.rs"]
pub(super) mod user_tests;
#[path = "wakeups.rs"]
mod wakeups;
#[cfg(test)]
#[path = "webhook_tests.rs"]
mod webhook_tests;
#[path = "webhooks.rs"]
mod webhooks;

#[derive(Clone)]
pub(crate) struct Chat {
    runner: Arc<AgentRunner>,
    sessions: Arc<SqliteSessionStore>,
    runs: Arc<Mutex<HashSet<String>>>,
    horizon_link: Arc<Mutex<()>>,
    pub(crate) restart: Option<Arc<crate::gateway::restart::RestartCoordinator>>,
    pub(crate) telegram_ready: Arc<tokio::sync::Notify>,
    workers_done: Arc<tokio::sync::Notify>,
    title_jobs: Arc<Mutex<HashSet<String>>>,
    capacity: Arc<Semaphore>,
    branches: Arc<Semaphore>,
    streams: Arc<Semaphore>,
    update_streams: Arc<Semaphore>,
    sidebar: Arc<Mutex<Option<(tokio::time::Instant, Arc<SidebarSample>)>>>,
    max_event_streams_per_user: usize,
    attachment_directory: std::path::PathBuf,
    users: Option<Arc<crate::users::UserSpaces>>,
    user_chats: Arc<Mutex<HashMap<u64, Chat>>>,
    push: Option<Arc<push::Push>>,
    datasets: Option<crate::agent::datasets::DatasetStore>,
    wakeups: crate::agent::reminders::ReminderStore,
}

impl Chat {
    pub(super) fn environments(&self) -> Option<Arc<crate::remote::service::EnvironmentService>> {
        self.runner.environments().cloned()
    }
    fn environment_revision(&self) -> u64 {
        self.runner
            .environments()
            .map_or(0, |service| *service.revisions().borrow())
    }
    pub(crate) async fn new(owner: &AgentRunner, data: &FsPath) -> anyhow::Result<Self> {
        let sessions =
            Arc::new(owner.sqlite_store().ok_or_else(|| {
                anyhow::anyhow!("Web chat requires a durable user session store")
            })?);
        titles::init(&sessions).await?;
        management::init(&sessions).await?;
        sessions
            .with_connection(|db| init_sidebar_revision(db))
            .await?;
        super::webhook_store::init(&sessions).await?;
        let stream_limit = crate::config::WebConfig::default().max_event_streams_per_user;
        let chat = Self {
            runner: Arc::new(owner.for_web(sessions.clone())),
            sessions,
            runs: Default::default(),
            horizon_link: Default::default(),
            restart: None,
            telegram_ready: Default::default(),
            workers_done: Default::default(),
            title_jobs: Default::default(),
            capacity: Arc::new(Semaphore::new(4)),
            branches: Arc::new(Semaphore::new(3)),
            streams: Arc::new(Semaphore::new(stream_limit)),
            update_streams: Arc::new(Semaphore::new(stream_limit)),
            sidebar: Default::default(),
            max_event_streams_per_user: stream_limit,
            attachment_directory: data.join("web/attachments"),
            users: None,
            user_chats: Default::default(),
            push: None,
            datasets: None,
            wakeups: crate::agent::reminders::ReminderStore::wakeups(data),
        };
        chat.sessions
            .with_connection(horizon::upgrade_dispatch)
            .await?;
        // Reserve recovered conversations before accepting HTTP submissions.
        for id in chat.runner.unfinished_conversations().await? {
            if uuid::Uuid::parse_str(id.as_str()).is_ok() || id.as_str().starts_with("web:") {
                chat.runs
                    .lock()
                    .await
                    .insert(web_session(id.as_str()).into());
                let worker = chat.clone();
                tokio::spawn(async move {
                    worker.work(id, true).await;
                });
            }
        }
        horizon::return_results(&chat).await;
        Ok(chat)
    }

    pub(crate) fn with_event_stream_limit(mut self, limit: usize) -> anyhow::Result<Self> {
        anyhow::ensure!(
            (1..=64).contains(&limit),
            "web.max_event_streams_per_user must be between 1 and 64"
        );
        self.max_event_streams_per_user = limit;
        self.streams = Arc::new(Semaphore::new(limit));
        self.update_streams = Arc::new(Semaphore::new(limit));
        Ok(self)
    }

    pub(crate) fn with_users(mut self, users: Arc<crate::users::UserSpaces>) -> Self {
        self.wakeups = crate::agent::reminders::ReminderStore::wakeups(users.owner_directory());
        self.users = Some(users);
        self
    }

    pub(crate) fn with_datasets(mut self, datasets: crate::agent::datasets::DatasetStore) -> Self {
        self.datasets = Some(datasets);
        self
    }

    /// Called after HTTP admission has stopped; queued and running work must persist suspension.
    pub(crate) async fn drain(&self) {
        let mut chats = vec![self.clone()];
        chats.extend(self.user_chats.lock().await.values().cloned());
        for chat in &chats {
            chat.runner.suspend();
        }
        for chat in chats {
            loop {
                let notified = chat.workers_done.notified();
                tokio::pin!(notified);
                notified.as_mut().enable();
                if chat.runs.lock().await.is_empty() {
                    break;
                }
                notified.await;
            }
        }
    }

    pub(crate) async fn recover_users(&self) -> anyhow::Result<()> {
        if let Some(users) = &self.users {
            for id in users.saved_users().await? {
                if !users.is_owner(id) {
                    self.for_user(id).await?;
                }
            }
        }
        Ok(())
    }

    pub(super) async fn for_user(&self, id: u64) -> anyhow::Result<Chat> {
        let users = self
            .users
            .as_ref()
            .ok_or_else(|| anyhow::anyhow!("User login is not configured"))?;
        anyhow::ensure!(users.allowed_user(id)?, "Access requires an invitation");
        if users.is_owner(id) {
            return Ok(self.clone());
        }
        let mut chats = self.user_chats.lock().await;
        if let Some(chat) = chats.get(&id) {
            return Ok(chat.clone());
        }
        let app = users.app(id).await?;
        let mut chat = Chat::new(&app.agent_runner, &users.directory(id))
            .await?
            .with_event_stream_limit(self.max_event_streams_per_user)?
            .with_datasets(app.datasets.clone());
        chat.push = self.push.clone();
        chats.insert(id, chat.clone());
        Ok(chat)
    }

    async fn stop(&self, id: &str) -> anyhow::Result<()> {
        self.sessions.cancel_session_deliveries(id).await?;
        let session = id.to_owned();
        let conversation = self.sessions.with_connection(move |db| {
            use rusqlite::OptionalExtension;
            Ok(db.query_row("SELECT conversation_id FROM runs WHERE session_id=?1 AND terminal=0 UNION ALL SELECT s.conversation_id FROM submissions s LEFT JOIN active_sessions a ON a.conversation_id=s.conversation_id WHERE s.status='Queued' AND coalesce(s.session_id,a.session_id,s.conversation_id)=?1 LIMIT 1", [&session], |row|row.get::<_,String>(0)).optional()?)
        }).await?;
        let conversation = match conversation {
            Some(conversation) => SessionId::new(conversation),
            None => {
                let conversation = web_conversation(id);
                if conversation.as_str() != id {
                    self.sessions
                        .select(&conversation, &SessionId::new(id))
                        .await?;
                }
                conversation
            }
        };
        let command = crate::gateway::IncomingMessage::new(
            crate::gateway::InterfaceId("web".into()),
            id,
            "/stop",
        );
        // Persist a control submission, including the admission-before-checkpoint gap.
        let runner = self.runner.clone();
        let id = conversation;
        // Losing the command response must not abandon an already persisted Stop.
        tokio::spawn(async move { runner.apply_control(&id, &command).await }).await?
    }

    pub(crate) fn wake_branch(&self, session: String) {
        let worker = self.clone();
        tokio::spawn(async move {
            if worker.runs.lock().await.insert(session.clone()) {
                worker.work(web_conversation(&session), false).await;
            }
        });
    }

    async fn work(&self, id: SessionId, recover: bool) {
        let session = web_session(id.as_str()).to_owned();
        let branch=self.sessions.with_connection(move |db|{
            if !db.table_exists(None,"horizon_routes")? {return Ok(false)}
            Ok(db.query_row("SELECT EXISTS(SELECT 1 FROM horizon_routes WHERE session_id=?1 AND target<>'')",[session],|r|r.get::<_,bool>(0))?)
        }).await.unwrap_or(true);
        let _branch = if branch {
            Some(self.branches.acquire().await.expect("branch capacity"))
        } else {
            None
        };
        HORIZON_CHAT
            .scope(self.clone(), self.work_inner(id, recover))
            .await;
    }

    async fn work_inner(&self, id: SessionId, recover: bool) {
        let session_id = SessionId::new(web_session(id.as_str()));
        let _permit = self
            .capacity
            .acquire()
            .await
            .expect("Web capacity stays open");
        let mut recover = recover;
        loop {
            let mut drain_queue = true;
            let mut failed_input = None;
            let result = async {
                if recover {
                    let report = self
                        .runner
                        .recover(crate::agent::recovery::RecoveryTarget::Conversation(
                            id.clone(),
                        ))
                        .await?;
                    for (run, reason) in report.blocked {
                        drain_queue = false;
                        log::warn!("Web recovery blocked for {run}: {reason}");
                    }
                    horizon::return_results(self).await;
                    self.start_title(&session_id).await;
                } else {
                    // Keep streaming enabled, but never bind runtime lifetime to an observer.
                    let (progress, mut events) = mpsc::channel(32);
                    let drain = tokio::spawn(async move { while events.recv().await.is_some() {} });
                    let result = async {
                        while let Some(next) = self.runner.next_input(&id).await? {
                            let request = next.request_id.clone();
                            if let Err(error) = WEB_REQUEST
                                .scope(
                                    request.clone(),
                                    self.runner.run_with_cancel(
                                        id.clone(),
                                        next,
                                        Some(progress.clone()),
                                        None,
                                        None,
                                    ),
                                )
                                .await
                            {
                                if error.is::<crate::agent::tools::ask_user::Waiting>() {
                                    drain_queue = false;
                                    return Ok(());
                                }
                                failed_input = Some(request);
                                return Err(error);
                            }
                            if let Some(restart) = &self.restart
                                && let Err(error) =
                                    self.finish_browser_restart(restart, request).await
                            {
                                log::warn!("Cannot finish browser restart: {error:#}");
                            }
                            self.telegram_ready.notify_one();
                            horizon::return_results(self).await;
                            self.start_title(&session_id).await;
                        }
                        Ok::<_, anyhow::Error>(())
                    }
                    .await;
                    drop(progress);
                    let _ = drain.await;
                    result?;
                }
                Ok::<_, anyhow::Error>(())
            }
            .await;
            if let Err(error) = result {
                log::warn!("Web worker failed for {}: {error:#}", id.as_str());
            }
            // Admission uses this lock too: retire only after an atomic inbox check.
            let mut runs = self.runs.lock().await;
            if drain_queue && !*self.runner.shutdown_receiver().borrow() {
                match self.runner.next_input(&id).await {
                    Ok(Some(next))
                        if failed_input
                            .as_ref()
                            .is_none_or(|failed| failed != &next.request_id) =>
                    {
                        recover = false;
                        drop(runs);
                        continue;
                    }
                    Ok(_) => {}
                    Err(error) => {
                        log::warn!("Web inbox check failed for {}: {error:#}", id.as_str())
                    }
                }
            }
            runs.remove(session_id.as_str());
            // Retirement changes the public busy state even after the last durable write.
            if let Err(error) = self.sessions.with_connection(|db| {
                db.execute("UPDATE schema_meta SET value=CAST(value AS INTEGER)+1 WHERE key='run_view_revision'", [])?;
                Ok(())
            }).await {
                log::warn!("Web worker retirement notification failed: {error:#}");
            }
            self.workers_done.notify_waiters();
            break;
        }
    }

    async fn snapshot(&self, id: &str) -> anyhow::Result<Value> {
        let view = self.conversation_view(id).await?;
        anyhow::ensure!(listed_session(&view.session), "Conversation not found");
        self.snapshot_view(id, view).await
    }

    async fn conversation_view(
        &self,
        id: &str,
    ) -> anyhow::Result<crate::agent::run_view::ConversationView> {
        // Admission, worker retirement and reads must agree on whether work is active.
        let runs = self.runs.lock().await;
        let mut view = self.sessions.conversation_view(id).await?;
        view.busy |= runs.contains(id);
        Ok(view)
    }

    async fn snapshot_view(
        &self,
        id: &str,
        view: crate::agent::run_view::ConversationView,
    ) -> anyhow::Result<Value> {
        let mut snapshot = if let Some(run) = &view.run {
            SnapshotProjection::new(run.run.id.clone())
                .snapshot(run)
                .expect("Fresh projection")
        } else {
            json!({"type":"snapshot","run_id":null,"session_id":id,"phase":null,
            "cancel_requested":false,"messages":history(&view.session),"plan":null,
            "live":{"current":null,"interrupted":null},"deliveries":[]})
        };
        if view
            .run
            .as_ref()
            .is_some_and(|run| run.run.phase.terminal())
        {
            snapshot["messages"] = json!(history(&view.session));
        }
        if let Some(messages) = snapshot["messages"].as_array_mut() {
            attach_associative_recall(&view.session, messages);
        }
        snapshot["read_revision"] = json!(crate::agent::session::activity::read_revision(
            &view.session
        ));
        let (usage, cost) =
            crate::billing::dialogue_usage_and_cost(&self.sessions, &view.session).await?;
        snapshot["token_usage"] = json!(usage);
        if let Some(run) = &view.run {
            snapshot["run_cost"] = json!(
                crate::billing::run_cost(
                    &self.sessions,
                    view.session.id().as_str(),
                    view.session.generation(),
                    &run.run.id
                )
                .await?
            );
        }
        snapshot["session_cost"] = json!(cost);
        snapshot["model"] = json!(self.runner.displayed_model(&view.session));
        snapshot["model_override"] = json!(view.session.model_override());
        snapshot["context_tokens"] = json!(view.session.input_tokens);
        snapshot["context_limit"] = json!(self.runner.context_window_tokens(&view.session));
        snapshot["context_compaction_threshold"] =
            json!(self.runner.context_compaction_threshold());
        snapshot["revision"] = json!(view.revision);
        snapshot["environment"] = json!(match self.runner.environments() {
            Some(service) => service.status(&SessionId::new(id)).await,
            None => None,
        });
        snapshot["environment_revision"] = json!(self.environment_revision());
        snapshot["busy"] = json!(view.busy);
        snapshot["blocked_reason"] = json!(view.blocked_reason);
        snapshot["queued"] = json!(view.queued);
        snapshot["async_questions"] = json!(view.web_questions);
        let plan = crate::agent::tools::TaskPlan::from_history(view.session.messages())
            .filter(|plan| view.queued.is_empty() || !plan.is_completed());
        snapshot["plan"] = json!(plan);
        let (title, title_default) = self.display_title(&view.session).await?;
        snapshot["title"] = json!(title);
        snapshot["title_default"] = json!(title_default);
        snapshot["titles_revision"] = json!(self.titles_revision().await?);
        let root = self.root_id(id).await?;
        snapshot["title_pending"] = json!(self.title_jobs.lock().await.contains(&root));
        let mut children = Vec::new();
        if let Some(manager) = self.runner.subagents() {
            for child in manager.list(&view.session).await? {
                let mut value = child.view();
                value["task"] = json!(child.task);
                value["model"] = json!(manager.model_identity(&child).await?);
                value["token_usage"] = json!(manager.token_usage(&child).await?);
                value["cost"] = json!(
                    crate::billing::child_cost(
                        &self.sessions,
                        id,
                        view.session.generation(),
                        &child.id
                    )
                    .await?
                );
                value["cancel_requested"] = json!(manager.cancellation_requested(&child.id).await?);
                children.push(value);
            }
        }
        snapshot["subagents"] = json!(children);
        snapshot["command_approvals"] = json!(self.sessions.pending_command_approvals(id).await?);
        snapshot["command_audit_mode"] = json!(view.command_audit_mode);
        snapshot["command_audit_changes"] = json!(view.command_audit_changes);
        self.decorate_versions(id, &mut snapshot).await?;
        self.decorate_origins(id, &view.session, &mut snapshot, false)
            .await?;
        Ok(snapshot)
    }

    async fn session(&self, id: &str) -> Result<Session, Response> {
        self.session_access(id, false).await
    }

    async fn readable_session(&self, id: &str) -> Result<Session, Response> {
        self.session_access(id, true).await
    }

    async fn readable_view(
        &self,
        id: &str,
    ) -> Result<crate::agent::run_view::ConversationView, Response> {
        validate_conversation_id(id)?;
        let view = self.conversation_view(id).await.map_err(|error| {
            if error.to_string() == "Conversation not found" {
                self::error(StatusCode::NOT_FOUND, "Conversation not found")
            } else {
                internal(error)
            }
        })?;
        if view.session.id().as_str() != id || !listed_session(&view.session) {
            return Err(error(StatusCode::NOT_FOUND, "Conversation not found"));
        }
        Ok(view)
    }

    async fn session_access(&self, id: &str, allow_subagent: bool) -> Result<Session, Response> {
        validate_conversation_id(id)?;
        let saved = self
            .sessions
            .load(&SessionId::new(id))
            .await
            .map_err(internal)?;
        let session = if saved.is_none() && self.sessions.is_draft(id).await.map_err(internal)? {
            Some(Session::new(SessionId::new(id)))
        } else {
            saved
        };
        session
            .filter(|s| {
                s.id().as_str() == id
                    && (personal_session(s) || allow_subagent && listed_session(s))
            })
            .ok_or_else(|| error(StatusCode::NOT_FOUND, "Conversation not found"))
    }

    async fn display_title(&self, session: &Session) -> anyhow::Result<(String, bool)> {
        let title = self
            .generated_title(session.id().as_str())
            .await?
            .or_else(|| fallback_title(session));
        let title_default = title.is_none();
        Ok((
            title.unwrap_or_else(|| "Новый диалог".into()),
            title_default,
        ))
    }
}

fn fallback_title(session: &Session) -> Option<String> {
    session.fallback_title()
}

// Legacy ids name Telegram/CLI selectors; web must use its own delivery channel.
fn web_conversation(id: &str) -> SessionId {
    SessionId::new(if uuid::Uuid::parse_str(id).is_ok() {
        id.to_owned()
    } else {
        format!("web:{id}")
    })
}

fn web_session(conversation: &str) -> &str {
    conversation.strip_prefix("web:").unwrap_or(conversation)
}

#[derive(Clone)]
struct WebState {
    settings: Settings,
    auth: AuthStore,
    chat: Option<Chat>,
    streams: Arc<Semaphore>,
}

impl WebState {
    async fn scope_account(&mut self, account: Option<u64>) -> Result<(), Response> {
        if let Some(user) = account {
            self.chat = Some(
                self.chat()
                    .map_err(IntoResponse::into_response)?
                    .for_user(user)
                    .await
                    .map_err(internal)?,
            );
        }
        Ok(())
    }

    fn chat(&self) -> Result<&Chat, StatusCode> {
        self.chat.as_ref().ok_or(StatusCode::SERVICE_UNAVAILABLE)
    }

    async fn authenticated(&self, headers: &HeaderMap) -> Result<bool, Response> {
        let Some(token) = request_token(headers) else {
            return Ok(false);
        };
        let auth = self.auth.clone();
        tokio::task::spawn_blocking(move || {
            auth.identity(&token, chrono::Utc::now().timestamp())
                .map(|identity| identity.is_some())
        })
        .await
        .map_err(|e| internal(e.into()))?
        .map_err(internal)
    }
}

pub(super) fn routes(settings: Settings, data: &FsPath, chat: Option<Chat>) -> Router {
    let state = WebState {
        settings,
        auth: AuthStore::new(data),
        chat,
        streams: Arc::new(Semaphore::new(64)),
    };
    let api = Router::new()
        .route(
            "/api/profile/command-audit",
            get(approvals::default_mode).post(approvals::set_default_mode),
        )
        .route(
            "/api/chat/push",
            get(push::config)
                .post(push::subscribe)
                .delete(push::unsubscribe),
        )
        .route("/api/chat/push/presence", post(push::presence))
        .route("/api/chat/activity", get(activity))
        .route("/api/chat/updates", get(updates))
        .route("/api/chat/models", get(models::list))
        .merge(
            Router::new()
                .route(
                    "/api/chat/horizon",
                    get(horizon::status)
                        .post(horizon::enroll)
                        .delete(horizon::disable),
                )
                .route(
                    "/api/chat/horizon/command-audit",
                    get(horizon::command_audit).put(horizon::set_command_audit),
                )
                .route("/api/chat/horizon/feed", get(horizon::feed))
                .route(
                    "/api/chat/horizon/messages",
                    post(horizon::send)
                        .layer(DefaultBodyLimit::max(super::chat_upload::BODY_LIMIT)),
                )
                .route("/api/chat/horizon/read", post(horizon::read))
                .route(
                    "/api/chat/horizon/threads/{thread}/runs/{run}/stop",
                    post(horizon_control::stop),
                )
                .route("/api/chat/horizon/questions/{id}", post(horizon::answer))
                .layer(DefaultBodyLimit::max(48 * 1024)),
        )
        .merge(
            Router::new()
                .route("/api/chat/agent-profiles", get(agent_profiles::list))
                .route(
                    "/api/chat/agent-profiles/{id}",
                    axum::routing::put(agent_profiles::save).delete(agent_profiles::delete),
                )
                .layer(DefaultBodyLimit::max(48 * 1024))
                .route_layer(middleware::from_fn_with_state(
                    state.clone(),
                    webhooks::owner_only,
                )),
        )
        .route("/api/chat/sessions/{id}/model", post(models::set))
        .route("/api/chat/sessions/{id}/read", post(mark_read))
        .route("/api/chat/sessions/read-all", post(mark_all_read))
        .route("/api/chat/sessions", get(management::list).post(create))
        .route(
            "/api/chat/sessions/{id}",
            get(read)
                .patch(management::rename)
                .delete(management::delete),
        )
        .route("/api/chat/sessions/{id}/select", post(management::select))
        .route("/api/chat/sessions/{id}/pin", post(management::pin))
        .route("/api/chat/sessions/{id}/stop", post(stop))
        .route(
            "/api/chat/sessions/{id}/runs/{run_id}/stop",
            post(stop_exact),
        )
        .route(
            "/api/chat/sessions/{id}/questions/{question}",
            post(answer_question),
        )
        .route(
            "/api/chat/sessions/{id}/forms/{call}/{action}",
            get(forms::read)
                .post(forms::submit)
                .layer(DefaultBodyLimit::max(16 * 1024)),
        )
        .route(
            "/api/chat/sessions/{id}/command-approvals/{approval}",
            post(approvals::decide),
        )
        .route(
            "/api/chat/sessions/{id}/command-audit",
            post(approvals::set_mode),
        )
        .route(
            "/api/chat/sessions/{id}/subagents/{agent}/stop",
            post(subagents::stop),
        )
        .route("/api/chat/sessions/{id}/resume", post(resume))
        .route("/api/chat/sessions/{id}/run", get(run_snapshot))
        .route("/api/chat/sessions/{id}/cost/calls", get(cost_calls))
        .route("/api/chat/sessions/{id}/events", get(events))
        .route(
            "/api/chat/sessions/{id}/attachments/{message}/{kind}/{index}",
            get(attachment),
        )
        .route(
            "/api/chat/sessions/{id}/requests/{request}",
            get(request_status),
        )
        .layer(DefaultBodyLimit::max(64 * 1024))
        .route(
            "/api/chat/sessions/{id}/messages/{message}/edit",
            post(management::edit).layer(DefaultBodyLimit::max(
                super::chat_upload::MESSAGE_BODY_LIMIT,
            )),
        )
        .route(
            "/api/chat/send",
            post(send).layer(DefaultBodyLimit::max(super::chat_upload::BODY_LIMIT)),
        )
        .route(
            "/api/chat/browser-context",
            get(browser_context::poll)
                .post(browser_context::complete)
                .layer(DefaultBodyLimit::max(
                    crate::agent::BrowserContext::MAX_BYTES + 16 * 1024,
                )),
        )
        .route(
            "/api/chat/browser-command",
            get(browser_context::poll_command)
                .post(browser_context::complete_command)
                .layer(DefaultBodyLimit::max(
                    crate::agent::tools::browser_context::SCREENSHOT_TRANSPORT_LIMIT,
                )),
        )
        .route_layer(middleware::from_fn_with_state(state.clone(), authorize));
    Router::new()
        .merge(api)
        .merge(remote::routes(state.clone()))
        .merge(webhooks::routes(state.clone()))
        .merge(wakeups::routes(state.clone()))
        .merge(admin_users::routes(state.clone()))
        .route("/push-sw.js", get(push::worker))
        .route("/chat", get(chat_redirect))
        .route("/chat/", get(chat_redirect))
        .route("/chat/{*path}", get(asset))
        .route("/horizon", get(app_redirect))
        .route("/horizon/", get(app_redirect))
        .route("/horizon/{file}", get(horizon_asset))
        .route("/app", get(app_redirect))
        .route("/app/", get(app_redirect))
        .route("/app/chat", get(index))
        .route("/app/chat/", get(index))
        .route("/app/legacy", get(index))
        .route("/app/legacy/", get(index))
        .route("/app/chat/{id}", get(index))
        .route("/app/pages", get(index))
        .route("/app/pages/", get(index))
        .route("/app/pages/{id}", get(index))
        .route("/app/webhooks", get(index))
        .route("/app/webhooks/", get(index))
        .route("/app/webhooks/{id}", get(index))
        .route("/app/wakeups", get(index))
        .route("/app/wakeups/", get(index))
        .route("/app/wakeups/{id}", get(index))
        .route("/app/profile", get(index))
        .route("/app/profile/", get(index))
        .route("/app/settings", get(index))
        .route("/app/settings/", get(index))
        .with_state(state)
}

async fn authorize(
    State(mut state): State<WebState>,
    headers: HeaderMap,
    mut request: Request,
    next: Next,
) -> Response {
    let Some(token) = request_token(&headers) else {
        return error(StatusCode::UNAUTHORIZED, "Sign in to continue");
    };
    let auth = state.auth.clone();
    let identity = match tokio::task::spawn_blocking(move || {
        auth.identity(&token, chrono::Utc::now().timestamp())
    })
    .await
    {
        Ok(Ok(Some(identity))) => identity,
        Ok(Ok(None)) => return error(StatusCode::UNAUTHORIZED, "Sign in to continue"),
        Ok(Err(error)) => return internal(error),
        Err(error) => return internal(error.into()),
    };
    if request.method() != Method::GET
        && request.method() != Method::HEAD
        && !valid_origin(&state.settings, &headers)
    {
        return error(StatusCode::FORBIDDEN, "Invalid request origin");
    }
    if let Identity::Telegram(user) = identity
        && let Err(response) = state.scope_account(Some(user)).await
    {
        return response;
    }
    request.extensions_mut().insert(state);
    next.run(request).await
}

async fn chat_redirect(State(state): State<WebState>, OriginalUri(uri): OriginalUri) -> Redirect {
    let mut url = state.settings.base_url.join("app/chat").unwrap();
    url.set_query(uri.query());
    let params: HashMap<_, _> = url.query_pairs().into_owned().collect();
    url.set_query(None);
    let (section, id) = if let Some(id) = params.get("page") {
        ("pages", Some(id))
    } else if let Some(id) = params.get("webhook") {
        ("webhooks", Some(id))
    } else if let Some(section @ ("pages" | "webhooks")) = params.get("section").map(String::as_str)
    {
        (section, None)
    } else {
        ("chat", params.get("conversation"))
    };
    url.set_path(&format!("{}app/{section}", state.settings.prefix()));
    if let Some(id) = id.filter(|id| !id.is_empty()) {
        url.path_segments_mut().unwrap().push(id);
    }
    Redirect::to(url.path())
}

async fn horizon_asset(Path(file): Path<String>) -> Response {
    macro_rules! asset {
        ($name:literal) => {
            include_bytes!(concat!("../../gpui-client/web/", $name)).as_slice()
        };
    }
    let source = match file.as_str() {
        "start.js" => asset!("start.js"),
        "horizon.js" => asset!("horizon.js"),
        "marked.js" => asset!("marked.js"),
        "syntax.js" => asset!("syntax.js"),
        "i18n.js" => asset!("i18n.js"),
        "portable.js" => asset!("portable.js"),
        "transport.js" => asset!("transport.js"),
        "MedeoMonoVariable-Italic.woff2" => asset!("MedeoMonoVariable-Italic.woff2"),
        "MedeoMonoVariable.woff2" => asset!("MedeoMonoVariable.woff2"),
        "MedeoSansVariable-Italic.woff2" => asset!("MedeoSansVariable-Italic.woff2"),
        "MedeoSansVariable.woff2" => asset!("MedeoSansVariable.woff2"),
        "OFL.txt" => asset!("OFL.txt"),
        "apple-touch-icon.png" => asset!("apple-touch-icon.png"),
        "logo-dark.svg" => asset!("logo-dark.svg"),
        "logo.svg" => asset!("logo.svg"),
        _ => return StatusCode::NOT_FOUND.into_response(),
    };
    let mime = match file.rsplit('.').next() {
        Some("woff2") => "font/woff2",
        Some("svg") => "image/svg+xml",
        Some("png") => "image/png",
        Some("txt") => "text/plain; charset=utf-8",
        _ => "text/javascript; charset=utf-8",
    };
    (
        [
            (header::CONTENT_TYPE, mime),
            (header::CACHE_CONTROL, "no-cache"),
        ],
        source,
    )
        .into_response()
}

async fn app_redirect(State(state): State<WebState>) -> Redirect {
    Redirect::to(&format!("{}app/chat", state.settings.prefix()))
}

async fn index(
    State(state): State<WebState>,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
) -> Response {
    match state.authenticated(&headers).await {
        Ok(true) if uri.path() == format!("{}app/chat/", state.settings.prefix()) => {
            let mut url = state.settings.base_url.join("app/chat").unwrap();
            url.set_query(uri.query());
            Redirect::to(url.as_str()).into_response()
        }
        Ok(true) if uri.path() == format!("{}app/chat", state.settings.prefix()) => {
            // The Chrome side panel needs the classic client's iframe integration.
            if uri
                .query()
                .is_some_and(|q| q.split('&').any(|pair| pair == "browser_sidebar=1"))
            {
                return super::chat_assets::index(state.settings.prefix());
            }
            let html = include_str!("../../gpui-client/web/index.html")
                .replacen("<html ", "<html data-horizon ", 1)
                .replace("./start.js", "../horizon/start.js")
                .replace(r#"url("Medeo"#, r#"url("../horizon/Medeo"#)
                .replace("<title>Кодрик / Горизонт — прототип</title>", "<title>Горизонт · Кодрик</title><link rel=apple-touch-icon href=../horizon/apple-touch-icon.png><link rel=manifest href=../chat/manifest.webmanifest>");
            ([(header::CONTENT_SECURITY_POLICY, "default-src 'self'; script-src 'self'; style-src 'self' 'unsafe-inline'; img-src 'self' blob:; frame-ancestors 'none'; base-uri 'none'; form-action 'self'; object-src 'none'"), (header::CACHE_CONTROL, "no-store")], axum::response::Html(html)).into_response()
        }
        Ok(true) => super::chat_assets::index(state.settings.prefix()),
        Ok(false) => {
            let mut url = state.settings.base_url.join("auth/login").unwrap();
            url.query_pairs_mut()
                .append_pair("return_to", uri.path_and_query().unwrap().as_str());
            Redirect::to(url.as_str()).into_response()
        }
        Err(response) => response,
    }
}

async fn asset(Path(path): Path<String>) -> Response {
    super::chat_assets::response(&format!("chat/{path}"))
}

pub(super) fn error(status: StatusCode, message: &str) -> Response {
    (status, Json(json!({"error":message}))).into_response()
}

fn validate_conversation_id(id: &str) -> Result<(), Response> {
    if id.is_empty()
        || id.len() > 256
        || !id
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b':' | b'-' | b'_'))
        || uuid::Uuid::parse_str(id).is_ok_and(|uuid| uuid.to_string() != id)
    {
        return Err(error(StatusCode::BAD_REQUEST, "Invalid conversation ID"));
    }
    Ok(())
}

pub(crate) fn personal_session(session: &Session) -> bool {
    session.telegram_group().is_none() && personal_session_id(session.id().as_str())
}

pub(crate) fn listed_session(session: &Session) -> bool {
    session.telegram_group().is_none() && listed_session_id(session.id().as_str())
}

fn listed_session_id(id: &str) -> bool {
    personal_session_id(id) || id.starts_with(crate::agent::subagents::PREFIX)
}

fn webhook_source(session: &Session) -> Option<Value> {
    let recorded = session
        .webhook_instruction
        .as_deref()?
        .strip_prefix("## Recorded delivery source\n")?
        .lines()
        .next()?;
    let source: Value = serde_json::from_str(recorded).ok()?;
    Some(json!({"id":source["webhook_id"].as_str()?,"name":source["webhook_name"].as_str()?}))
}

fn personal_session_id(id: &str) -> bool {
    !id.starts_with("companion:")
        && !id.ends_with(":guest")
        && !(id.starts_with("telegram:")
            && id
                .rsplit(':')
                .next()
                .is_some_and(|chat| chat.starts_with('-')))
}

fn internal(error_value: anyhow::Error) -> Response {
    log::warn!("Web chat failed: {error_value:#}");
    error(
        StatusCode::INTERNAL_SERVER_ERROR,
        "Unable to complete the request. See server logs.",
    )
}

async fn create(
    Extension(state): Extension<WebState>,
) -> Result<(StatusCode, Json<Value>), Response> {
    let chat = state.chat().map_err(IntoResponse::into_response)?;
    Ok((StatusCode::CREATED, Json(chat.create_conversation().await?)))
}

async fn read(
    Extension(state): Extension<WebState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, Response> {
    let chat = state.chat().map_err(IntoResponse::into_response)?;
    let view = chat.readable_view(&id).await?;
    let session = &view.session;
    let root = chat.root_id(&id).await.map_err(internal)?;
    let title_pending = chat.title_jobs.lock().await.contains(&root);
    let (title, title_default) = chat.display_title(session).await.map_err(internal)?;
    let mut messages = history(session);
    attach_associative_recall(session, &mut messages);
    Ok(Json(
        json!({"id":id, "root_id":root, "title_pending":title_pending,
        "title":title, "title_default":title_default,"webhook":webhook_source(session),
        "subagent":id.starts_with(crate::agent::subagents::PREFIX),
        "updated_at":session.last_message_at(),
        "messages":messages, "busy":view.busy, "blocked_reason":view.blocked_reason}),
    ))
}

async fn answer_question(
    Extension(state): Extension<WebState>,
    Path((id, question_id)): Path<(String, uuid::Uuid)>,
    Json(answer): Json<crate::agent::tools::ask_user::Answer>,
) -> Result<StatusCode, Response> {
    tokio::spawn(async move {
        let chat = state.chat().map_err(IntoResponse::into_response)?;
        chat.accept_question(id, question_id, "web", answer).await?;
        Ok(StatusCode::ACCEPTED)
    })
    .await
    .map_err(|e| internal(e.into()))?
}

impl Chat {
    async fn accept_question(
        &self,
        id: String,
        question_id: uuid::Uuid,
        recipient: &str,
        answer: crate::agent::tools::ask_user::Answer,
    ) -> Result<(), Response> {
        use crate::agent::run_state::RunPhase;
        let session = self.session(&id).await?;
        let conversation = web_conversation(&id);
        let mut workers = self.runs.lock().await;
        if self
            .runner
            .answer_async_question(
                &conversation,
                session.id(),
                question_id,
                recipient,
                answer.clone(),
            )
            .await
            .map_err(internal)?
            .is_some()
        {
            if workers.insert(id) {
                let worker = self.clone();
                tokio::spawn(async move {
                    worker.work(conversation, false).await;
                });
            }
            return Ok(());
        }
        if workers.contains(&id) || workers.len() >= 4 {
            return Err(error(
                StatusCode::CONFLICT,
                "Answer cannot be accepted yet; try again",
            ));
        }
        let view = self
            .sessions
            .conversation_view(&id)
            .await
            .map_err(internal)?;
        let run = view
            .run
            .filter(|run| run.run.conversation_id == conversation.as_str())
            .ok_or_else(|| error(StatusCode::CONFLICT, "Question no longer pending"))?;
        let RunPhase::AwaitingAnswer { question } = &run.run.phase else {
            return Err(error(StatusCode::CONFLICT, "Question no longer pending"));
        };
        if question.id != question_id || question.recipient != recipient {
            return Err(error(StatusCode::CONFLICT, "Question no longer pending"));
        }
        question
            .question
            .resolve(answer.clone())
            .map_err(|e| error(StatusCode::BAD_REQUEST, &e.to_string()))?;
        if !self
            .sessions
            .answer_question(&run.run.id, session.id(), question_id, recipient, answer)
            .await
            .map_err(internal)?
        {
            return Err(error(StatusCode::CONFLICT, "Question no longer pending"));
        }
        workers.insert(id);
        let worker = self.clone();
        tokio::spawn(async move {
            worker.work(conversation, true).await;
        });
        Ok(())
    }
}

#[cfg(test)]
#[path = "chat_stop_exact_tests.rs"]
mod stop_exact_tests;

async fn stop_exact(
    Extension(state): Extension<WebState>,
    Path((id, run_id)): Path<(String, String)>,
) -> Result<StatusCode, Response> {
    tokio::spawn(async move {
        let chat = state.chat().map_err(IntoResponse::into_response)?;
        let _runs = chat.runs.lock().await;
        chat.session(&id).await?;
        let (run, _) = chat
            .sessions
            .load_run(&run_id)
            .await
            .map_err(internal)?
            .filter(|(run, _)| {
                // Shared history is not control authority. Steering can change web_chat,
                // but the question recipient stays bound to the initiating interface.
                run.session_id == id
                    && run.conversation_id == web_conversation(&id).as_str()
                    && run.web_chat
                    && matches!(run.question_recipient.as_deref(), None | Some("web"))
            })
            .ok_or_else(|| error(StatusCode::NOT_FOUND, "Run not found"))?;
        if run.phase.terminal() {
            return Err(error(StatusCode::CONFLICT, "Run already finished"));
        }
        let latest = chat.sessions.previews.channel(&id).borrow().clone();
        if let Some((owner, partial)) = latest
            && owner == run_id
            && partial.attempt == run.model_attempts
        {
            chat.sessions
                .save_preview(&run_id, partial)
                .await
                .map_err(internal)?;
        }
        chat.sessions.cancel_run(&run_id).await.map_err(internal)?;
        Ok(StatusCode::ACCEPTED)
    })
    .await
    .map_err(|e| internal(e.into()))?
}

async fn stop(
    Extension(state): Extension<WebState>,
    Path(id): Path<String>,
) -> Result<StatusCode, Response> {
    let chat = state.chat().map_err(IntoResponse::into_response)?;
    chat.stop_conversation(id).await?;
    Ok(StatusCode::ACCEPTED)
}

async fn resume(
    Extension(state): Extension<WebState>,
    Path(id): Path<String>,
) -> Result<StatusCode, Response> {
    // A disconnected observer must not separate unblocking from worker startup.
    tokio::spawn(async move {
        let chat = state.chat().map_err(IntoResponse::into_response)?;
        let mut runs = chat.runs.lock().await;
        chat.session(&id).await?;
        if !runs.contains(&id) && runs.len() >= 4 {
            return Err(error(
                StatusCode::TOO_MANY_REQUESTS,
                "Too many active conversations",
            ));
        }
        let conversation = web_conversation(&id);
        if chat
            .sessions
            .conversation_view(&id)
            .await
            .map_err(internal)?
            .blocked_reason
            .is_some()
            && chat
                .sessions
                .inbox_blocked(conversation.as_str())
                .await
                .map_err(internal)?
                .is_none()
        {
            return Err(error(
                StatusCode::CONFLICT,
                "Resume the queue in its original interface",
            ));
        }
        chat.sessions
            .resume_inbox(conversation.as_str())
            .await
            .map_err(|reason| {
                if reason.is::<crate::agent::inbox::AdmissionRejected>() {
                    error(StatusCode::CONFLICT, "Conversation is still running")
                } else {
                    internal(reason)
                }
            })?;
        if !runs.contains(&id)
            && chat
                .runner
                .next_input(&conversation)
                .await
                .map_err(internal)?
                .is_some()
        {
            runs.insert(id.clone());
            let worker = chat.clone();
            tokio::spawn(async move {
                worker.work(conversation, false).await;
            });
        }
        Ok(StatusCode::ACCEPTED)
    })
    .await
    .map_err(|error| internal(error.into()))?
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Input {
    id: String,
    #[serde(default = "new_request_id")]
    request_id: String,
    text: String,
    #[serde(default)]
    browser_context: Option<crate::agent::BrowserContext>,
    #[serde(default)]
    browser_client_id: Option<uuid::Uuid>,
}

fn new_request_id() -> String {
    uuid::Uuid::new_v4().to_string()
}

async fn request_status(
    Extension(state): Extension<WebState>,
    Path((id, request)): Path<(String, String)>,
) -> Result<Json<Value>, Response> {
    let chat = state.chat().map_err(IntoResponse::into_response)?;
    chat.session(&id).await?;
    let record = chat
        .sessions
        .submission(web_conversation(&id).as_str(), &request)
        .await
        .map_err(internal)?
        .ok_or_else(|| error(StatusCode::NOT_FOUND, "Request not found"))?;
    let blocked = chat
        .sessions
        .inbox_blocked(web_conversation(&id).as_str())
        .await
        .map_err(internal)?;
    Ok(Json(
        json!({"request_id":record.request.request_id,"status":record.status,"run_id":record.run_id,"blocked_reason":blocked}),
    ))
}

async fn send(
    Extension(state): Extension<WebState>,
    request: Request,
) -> Result<Response, Response> {
    let (input, uploads) = super::chat_upload::parse(request).await?;
    // A lost HTTP observer must not interrupt admission or its attachment ownership.
    tokio::spawn(admit(state, input, uploads))
        .await
        .map_err(|e| internal(e.into()))?
}

async fn admit(
    state: WebState,
    input: Input,
    uploads: Vec<super::chat_upload::Upload>,
) -> Result<Response, Response> {
    let chat = state.chat().map_err(IntoResponse::into_response)?.clone();
    admit_message(chat, input, uploads, false, BusyMode::Steer)
        .await
        .map(|value| Json(value).into_response())
}

async fn admit_message(
    chat: Chat,
    input: Input,
    uploads: Vec<super::chat_upload::Upload>,
    from_tui: bool,
    mode: BusyMode,
) -> Result<Value, Response> {
    if let Some(context) = &input.browser_context {
        context
            .validate()
            .map_err(|e| error(StatusCode::BAD_REQUEST, &e.to_string()))?;
    }
    if input.text.trim().is_empty() && uploads.is_empty() && input.browser_context.is_none() {
        return Err(error(
            StatusCode::BAD_REQUEST,
            "Message must contain text or attachments",
        ));
    }
    if !uuid::Uuid::parse_str(&input.request_id).is_ok_and(|id| id.to_string() == input.request_id)
    {
        return Err(error(StatusCode::BAD_REQUEST, "Invalid request ID"));
    }
    let mut runs = chat.runs.lock().await;
    let session = chat.session(&input.id).await?;
    let conversation = web_conversation(&input.id);
    // Ignore old Web handoff selections; new input goes to the session the user opened.
    if chat
        .sessions
        .active_id(&conversation)
        .await
        .map_err(internal)?
        != *session.id()
    {
        chat.sessions
            .select(&conversation, session.id())
            .await
            .map_err(internal)?;
    }
    let existing = chat
        .sessions
        .submission(conversation.as_str(), &input.request_id)
        .await
        .map_err(internal)?;
    if existing.is_none() {
        if let Some(client) = &input.browser_client_id {
            crate::agent::tools::browser_context::BROKER
                .validate_client(
                    &(
                        chat.sessions.directory().to_owned(),
                        session.id().as_str().to_owned(),
                    ),
                    &client.to_string(),
                )
                .map_err(|e| error(StatusCode::BAD_REQUEST, &e.to_string()))?;
        }
        if !runs.contains(&input.id) && runs.len() >= 4 {
            return Err(error(
                StatusCode::TOO_MANY_REQUESTS,
                "Too many active conversations",
            ));
        }
    }
    let mut message = crate::gateway::IncomingMessage::new(
        crate::gateway::InterfaceId("web".into()),
        &input.id,
        &input.text,
    );
    message.browser_client_id = existing
        .as_ref()
        .map(|r| r.request.message.browser_client_id.clone())
        .unwrap_or_else(|| input.browser_client_id.map(|id| id.to_string()));
    message.browser_context = input.browser_context;
    message.request_id = input.request_id.clone();
    message.from_tui = from_tui;
    let directory = chat.attachment_directory.join(&input.id);
    let mut attachments = tokio::task::spawn_blocking(move || {
        super::chat_upload::Attachments::save(&directory, uploads)
    })
    .await
    .map_err(|e| internal(e.into()))?
    .map_err(|e| error(StatusCode::BAD_REQUEST, &e.to_string()))?;
    message.files = attachments.files.clone();
    message.images = attachments.images.clone();
    attachments.start_admission();
    let record = chat
        .runner
        .submit(crate::agent::inbox::SubmissionRequest::new(
            &conversation,
            message,
            existing
                .as_ref()
                .map(|record| record.request.mode)
                .unwrap_or(mode),
        ))
        .await;
    let record = match record {
        Ok(record) => record,
        Err(e) => {
            if let Ok(saved) = chat
                .sessions
                .submission(conversation.as_str(), &input.request_id)
                .await
            {
                attachments.retain_accepted(
                    saved
                        .as_ref()
                        .map(|record| record.request.message.files.as_slice())
                        .unwrap_or_default(),
                );
            }
            return Err(
                if e.downcast_ref::<crate::agent::inbox::AdmissionRejected>()
                    .is_some_and(|reason| reason.0 == "Inbox queue is full")
                {
                    error(StatusCode::TOO_MANY_REQUESTS, "Inbox queue is full")
                } else if e.is::<crate::agent::inbox::AdmissionRejected>()
                    || e.to_string().contains("conflict")
                    || e.to_string().contains("busy")
                {
                    error(StatusCode::CONFLICT, &e.to_string())
                } else {
                    internal(e)
                },
            );
        }
    };
    attachments.retain_accepted(&record.request.message.files);
    if record.status == crate::agent::inbox::SubmissionStatus::Queued && !runs.contains(&input.id) {
        runs.insert(input.id.clone());
        let worker = chat.clone();
        let id = conversation;
        tokio::spawn(async move {
            worker.work(id, false).await;
        });
    }
    Ok(
        json!({"request_id":record.request.request_id,"submission_id":record.id,
        "run_id":record.run_id,"status":record.status}),
    )
}

async fn attachment(
    Extension(state): Extension<WebState>,
    Path((id, message, kind, index)): Path<(String, usize, String, usize)>,
) -> Result<Response, Response> {
    let chat = state.chat().map_err(IntoResponse::into_response)?;
    let session = chat.readable_session(&id).await?;
    attachment_response(chat, session, message, kind, index).await
}

async fn attachment_response(
    chat: &Chat,
    session: Session,
    message: usize,
    kind: String,
    index: usize,
) -> Result<Response, Response> {
    use axum::http::header;
    use base64::{Engine, engine::general_purpose::STANDARD};
    let stored = session.messages().get(message);
    let user = match stored {
        Some(crate::agent::message::Message::User(user)) => Some(user),
        _ => None,
    };
    let (mime, filename, bytes) = match kind.as_str() {
        "tool_files" if index == 0 => {
            let Some(crate::agent::message::Message::ToolResult(result)) = stored else {
                return Err(error(StatusCode::NOT_FOUND, "Attachment not found"));
            };
            let call = session.messages()[..message]
                .iter()
                .rev()
                .find_map(|item| match item {
                    crate::agent::message::Message::ToolCall(call)
                        if call.call_id == result.call_id =>
                    {
                        Some(call.clone())
                    }
                    _ => None,
                })
                .ok_or_else(|| error(StatusCode::NOT_FOUND, "Attachment not found"))?;
            let file = chat
                .sessions
                .remote_saved_file(session.id(), call, result.content.output.clone())
                .await
                .map_err(internal)?
                .ok_or_else(|| error(StatusCode::NOT_FOUND, "Attachment not found"))?;
            (
                file.mime_type.clone(),
                file.filename.clone(),
                file.bytes().await.map_err(internal)?,
            )
        }
        "files" => {
            let user = user.ok_or_else(|| error(StatusCode::NOT_FOUND, "Attachment not found"))?;
            let file = user
                .files
                .get(index)
                .ok_or_else(|| error(StatusCode::NOT_FOUND, "Attachment not found"))?;
            (
                file.mime_type.clone(),
                file.filename.clone(),
                file.bytes().await.map_err(internal)?,
            )
        }
        "images" | "tool_images" => {
            let images = if kind == "images" {
                &user
                    .ok_or_else(|| error(StatusCode::NOT_FOUND, "Attachment not found"))?
                    .images
            } else if let Some(crate::agent::message::Message::ToolResult(result)) = stored {
                &result.content.images
            } else {
                return Err(error(StatusCode::NOT_FOUND, "Attachment not found"));
            };
            let image = images
                .get(index)
                .ok_or_else(|| error(StatusCode::NOT_FOUND, "Attachment not found"))?;
            let (prefix, data) = image
                .data_url
                .split_once(";base64,")
                .ok_or_else(|| internal(anyhow::anyhow!("Invalid stored image")))?;
            let mime = prefix
                .strip_prefix("data:")
                .unwrap_or("application/octet-stream")
                .to_owned();
            let extension = mime.strip_prefix("image/").unwrap_or("bin");
            (
                mime.clone(),
                format!("photo-{}.{}", index + 1, extension),
                STANDARD.decode(data).map_err(|e| internal(e.into()))?,
            )
        }
        _ => return Err(error(StatusCode::NOT_FOUND, "Attachment not found")),
    };
    let encoded: String = filename
        .as_bytes()
        .iter()
        .map(|byte| format!("%{byte:02X}"))
        .collect();
    Ok((
        [
            (header::CONTENT_TYPE, mime),
            (
                header::CONTENT_DISPOSITION,
                format!("attachment; filename*=UTF-8''{encoded}"),
            ),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff".into()),
            (
                header::CONTENT_SECURITY_POLICY,
                "default-src 'none'; sandbox".into(),
            ),
        ],
        bytes,
    )
        .into_response())
}

const SIDEBAR_INTERVAL: Duration = Duration::from_secs(1);

fn activity_json(sample: &SidebarSample) -> Value {
    let (unread_chats, unread_events) = sample.unread;
    json!({"busy":sample.busy_rows.iter().any(|(_, active)| *active),
        "unread":unread_chats != 0 || unread_events != 0,
        "unread_chats":unread_chats,"unread_events":unread_events})
}

impl Chat {
    async fn sidebar_sample(&self, cached: bool) -> anyhow::Result<Arc<SidebarSample>> {
        // The lock shares each sample across tabs without an idle background task.
        let mut sidebar = self.sidebar.lock().await;
        if let Some((at, sample)) = &*sidebar
            && cached
            && at.elapsed() < SIDEBAR_INTERVAL
        {
            return Ok(sample.clone());
        }
        let running = self.runs.lock().await.iter().cloned().collect();
        let previous = sidebar.as_ref().map(|(_, sample)| sample.clone());
        let sample = Arc::new(self.sessions.chat_sidebar_sample(running, previous).await?);
        *sidebar = Some((tokio::time::Instant::now(), sample.clone()));
        Ok(sample)
    }
}

async fn activity(Extension(state): Extension<WebState>) -> Result<Json<Value>, Response> {
    let chat = state.chat().map_err(IntoResponse::into_response)?;
    let sample = chat.sidebar_sample(false).await.map_err(internal)?;
    Ok(Json(activity_json(&sample)))
}

async fn updates(
    Extension(state): Extension<WebState>,
    headers: HeaderMap,
) -> Result<Response, Response> {
    let chat = state.chat().map_err(IntoResponse::into_response)?.clone();
    // Reserve a separate per-user allowance so a limit of one still permits an open chat.
    let (user_permit, stream_permit) = event_permits(&state, &chat.update_streams)?;
    let mut shutdown = chat.runner.shutdown_receiver();
    let stream = futures::stream::unfold(
        (None::<Arc<SidebarSample>>, tokio::time::Instant::now()),
        move |(mut previous, mut auth_check)| {
            let (state, chat, headers) = (state.clone(), chat.clone(), headers.clone());
            async move {
                loop {
                    if tokio::time::Instant::now() >= auth_check {
                        if !matches!(state.authenticated(&headers).await, Ok(true)) {
                            return None;
                        }
                        auth_check = tokio::time::Instant::now() + Duration::from_secs(5);
                    }
                    let sample = match chat.sidebar_sample(true).await {
                        Ok(sample) => sample,
                        Err(error) => {
                            log::warn!("Chat updates sample failed: {error:#}");
                            return None;
                        }
                    };
                    let sessions_changed = previous.as_ref().is_none_or(|last| {
                        last.revision != sample.revision
                            || !last
                                .busy_rows
                                .iter()
                                .map(|(id, _)| id)
                                .eq(sample.busy_rows.iter().map(|(id, _)| id))
                    });
                    let activity = activity_json(&sample);
                    let changed = sessions_changed
                        || previous
                            .as_ref()
                            .is_some_and(|last| activity_json(last) != activity);
                    previous = Some(sample);
                    if changed {
                        let event = Event::default().data(
                            json!({"activity":activity,"sessions_changed":sessions_changed})
                                .to_string(),
                        );
                        return Some((Ok::<_, Infallible>(event), (previous, auth_check)));
                    }
                    tokio::time::sleep(SIDEBAR_INTERVAL).await;
                }
            }
        },
    )
    .take_until(async move {
        let _ = shutdown.wait_for(|stopped| *stopped).await;
    });
    Ok(event_response(stream, user_permit, stream_permit))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ReadRequest {
    revision: String,
}

async fn mark_read(
    Extension(state): Extension<WebState>,
    Path(id): Path<String>,
    Json(input): Json<ReadRequest>,
) -> Result<StatusCode, Response> {
    let chat = state.chat().map_err(IntoResponse::into_response)?;
    chat.readable_session(&id).await?;
    if input.revision.len() > 64 {
        return Err(error(StatusCode::BAD_REQUEST, "Invalid read revision"));
    }
    if !chat
        .sessions
        .mark_chat_read(&id, &input.revision)
        .await
        .map_err(internal)?
    {
        return Err(error(StatusCode::CONFLICT, "Snapshot is stale"));
    }
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ReadAllRequest {
    webhooks: bool,
}

async fn mark_all_read(
    Extension(state): Extension<WebState>,
    Json(input): Json<ReadAllRequest>,
) -> Result<StatusCode, Response> {
    let chat = state.chat().map_err(IntoResponse::into_response)?;
    chat.sessions
        .mark_all_chat_read(input.webhooks)
        .await
        .map_err(internal)?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(serde::Deserialize)]
struct CostQuery {
    model: String,
    before: Option<i64>,
}

async fn cost_calls(
    Extension(state): Extension<WebState>,
    Path(id): Path<String>,
    axum::extract::Query(query): axum::extract::Query<CostQuery>,
) -> Result<Json<crate::billing::ModelHistory>, Response> {
    let chat = state.chat().map_err(IntoResponse::into_response)?;
    let session = chat.readable_session(&id).await?;
    Ok(Json(
        crate::billing::model_history(
            &chat.sessions,
            &id,
            session.generation(),
            &query.model,
            query.before,
        )
        .await
        .map_err(internal)?,
    ))
}

async fn run_snapshot(
    Extension(state): Extension<WebState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, Response> {
    let chat = state.chat().map_err(IntoResponse::into_response)?;
    let view = chat.readable_view(&id).await?;
    Ok(Json(chat.snapshot_view(&id, view).await.map_err(internal)?))
}

async fn events(
    Extension(state): Extension<WebState>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Result<Response, Response> {
    let chat = state.chat().map_err(IntoResponse::into_response)?.clone();
    chat.readable_session(&id).await?;
    let (user_permit, stream_permit) = event_permits(&state, &chat.streams)?;
    let mut shutdown = chat.runner.shutdown_receiver();
    // Pull one latest snapshot at a time: a slow browser cannot accumulate a backlog.
    let channel = chat.sessions.previews.channel(&id);
    let mut updates = channel.subscribe();
    let fast = headers.contains_key("x-horizon-stream");
    updates.mark_changed();
    let deadline = tokio::time::Instant::now();
    let stream = futures::stream::unfold(
        (state, chat, id, headers, None, channel, updates, deadline),
        move |(state, chat, id, headers, mut revision, channel, mut updates, mut deadline)| async move {
            loop {
                if revision.is_some() {
                    tokio::select! {
                        biased;
                        _ = tokio::time::sleep_until(deadline) => {},
                        _ = updates.changed(), if fast => {
                            let value = updates.borrow_and_update().clone();
                            if let Some((run, partial)) = value {
                                let data = json!({"type":"preview","session_id":id,"run_id":run,"busy":true,"live":{"current":partial}});
                                return Some((Ok::<_, Infallible>(Event::default().data(data.to_string())),
                                    (state, chat, id, headers, revision, channel, updates, deadline)));
                            }
                        }
                    }
                }
                deadline = tokio::time::Instant::now()+Duration::from_millis(250);
                match state.authenticated(&headers).await {
                    Ok(true) => {}
                    _ => return None,
                }
                let environment_revision = chat.environment_revision();
                match chat.sessions.view_revision().await {
                    Ok(current) if revision == Some((current, environment_revision)) => {
                        continue;
                    }
                    Ok(_) => {}
                    Err(error) => {
                        log::warn!("Web revision read failed: {error:#}");
                        return None;
                    }
                }
                match chat.snapshot(&id).await {
                    Ok(snapshot) => {
                        let next = (
                            snapshot["revision"].as_i64().unwrap_or_default(),
                            snapshot["environment_revision"]
                                .as_u64()
                                .unwrap_or_default(),
                        );
                        if revision != Some(next) {
                            revision = Some(next);
                            let event = Event::default().data(snapshot.to_string());
                            return Some((
                                Ok::<_, Infallible>(event),
                                (state, chat, id, headers, revision, channel, updates, deadline),
                            ));
                        }
                    }
                    Err(error) => {
                        log::warn!("Web watch failed: {error:#}");
                        return None;
                    }
                }
            }
        },
    )
    .take_until(async move {
        // Graceful HTTP shutdown must not wait for the browser to disconnect.
        let _ = shutdown.wait_for(|stopped| *stopped).await;
    });
    Ok(event_response(stream, user_permit, stream_permit))
}

fn event_permits(
    state: &WebState,
    streams: &Arc<Semaphore>,
) -> Result<
    (
        tokio::sync::OwnedSemaphorePermit,
        tokio::sync::OwnedSemaphorePermit,
    ),
    Response,
> {
    let user = streams
        .clone()
        .try_acquire_owned()
        .map_err(|_| error(StatusCode::TOO_MANY_REQUESTS, "Too many event streams"))?;
    let gateway = state.streams.clone().try_acquire_owned().map_err(|_| {
        error(
            StatusCode::SERVICE_UNAVAILABLE,
            "Event stream capacity reached",
        )
    })?;
    Ok((user, gateway))
}

fn event_response(
    stream: impl futures::Stream<Item = Result<Event, Infallible>> + Send + 'static,
    user_permit: tokio::sync::OwnedSemaphorePermit,
    stream_permit: tokio::sync::OwnedSemaphorePermit,
) -> Response {
    let mut response = Sse::new(stream)
        .keep_alive(KeepAlive::new().interval(Duration::from_secs(10)))
        .into_response();
    response
        .headers_mut()
        .insert("x-accel-buffering", "no".parse().unwrap());
    response = super::server::hold_permit(response, user_permit);
    response = super::server::hold_permit(response, stream_permit);
    response.extensions_mut().insert(super::server::EventStream);
    response
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn drain_waits_for_user_worker_clean_suspend_without_http_observer() {
        use crate::agent::{
            Agent, ContextBuilder, LlmContext, llm::LlmProvider, message::Message,
            tools::ToolRegistry,
        };
        struct PendingLlm;
        #[async_trait::async_trait]
        impl LlmProvider<crate::agent::llm::Kodrik> for PendingLlm {
            async fn generate(
                &self,
                _: &LlmContext<'_>,
                _: &[&dyn crate::agent::tools::Tool],
                _: Option<&mpsc::Sender<crate::agent::AgentEvent>>,
            ) -> anyhow::Result<(Vec<Message>, Option<u64>)> {
                std::future::pending().await
            }
        }
        let data = tempfile::tempdir().unwrap();
        let owner = super::super::chat_tests::chat(data.path()).await;
        let sessions = SqliteSessionStore::open(data.path().join("user-sessions")).unwrap();
        let runner = AgentRunner::new(
            Arc::new(Agent::new(
                Arc::new(PendingLlm),
                ToolRegistry::default(),
                ContextBuilder::new("test"),
            )),
            Arc::new(sessions),
        );
        let user = Chat::new(&runner, data.path()).await.unwrap();
        owner.user_chats.lock().await.insert(7, user.clone());
        let id = SessionId::new(uuid::Uuid::new_v4().to_string());
        user.runner
            .submit(crate::agent::inbox::SubmissionRequest::new(
                &id,
                crate::gateway::IncomingMessage::new(
                    crate::gateway::InterfaceId("web".into()),
                    id.as_str(),
                    "pending",
                ),
                crate::agent::inbox::BusyMode::FollowUp,
            ))
            .await
            .unwrap();
        user.runs.lock().await.insert(id.as_str().into());
        let worker = user.clone();
        let worker_id = id.clone();
        tokio::spawn(async move {
            worker.work(worker_id, false).await;
        });
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if user
                    .sessions
                    .unfinished_runs()
                    .await
                    .unwrap()
                    .iter()
                    .any(|run| run.attempt_active)
                {
                    break;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        tokio::time::timeout(Duration::from_secs(5), owner.drain())
            .await
            .unwrap();
        assert!(user.runs.lock().await.is_empty());
        let runs = user.sessions.unfinished_runs().await.unwrap();
        assert_eq!(runs.len(), 1);
        assert!(
            !runs[0].attempt_active,
            "drain returned before clean_suspend persisted"
        );
        assert!(!runs[0].phase.terminal());
    }

    #[tokio::test]
    async fn snapshot_rejects_private_sessions_before_projecting_history() {
        let data = tempfile::tempdir().unwrap();
        let chat = super::super::chat_tests::chat(data.path()).await;
        chat.sessions
            .save(&Session::new(SessionId::new("companion:private")))
            .await
            .unwrap();
        assert!(chat.snapshot("companion:private").await.is_err());
    }

    #[tokio::test]
    async fn chat_stays_busy_until_the_worker_retires() {
        let data = tempfile::tempdir().unwrap();
        let chat = super::super::chat_tests::chat(data.path()).await;
        let id = SessionId::new(uuid::Uuid::new_v4().to_string());
        chat.sessions.save(&Session::new(id.clone())).await.unwrap();

        // A terminal run can have no durable work while its web worker is still registered.
        chat.runs.lock().await.insert(id.as_str().into());
        let before = chat.snapshot(id.as_str()).await.unwrap();
        assert_eq!(before["busy"], true);
        assert_eq!(
            chat.remote_snapshot(&id).await.unwrap().run.unwrap()["busy"],
            true
        );

        chat.work(id.clone(), false).await;
        let after = chat.snapshot(id.as_str()).await.unwrap();
        assert_eq!(after["busy"], false);
        assert!(after["revision"].as_i64().unwrap() > before["revision"].as_i64().unwrap());
    }

    #[tokio::test]
    async fn edited_versions_share_the_dialogue_usage_but_not_the_context() -> anyhow::Result<()> {
        use crate::agent::{llm::GenerationUsage, message::Message};

        let data = tempfile::tempdir()?;
        let chat = super::super::chat_tests::chat(data.path()).await;
        let id = SessionId::new("original-version");
        let branch_id = SessionId::new("edited-version");
        let mut original = Session::new(id.clone());
        original.push(Message::User(crate::agent::UserMessage {
            content: "original message".into(),
            browser_client_id: None,
            browser_context: None,
            images: vec![],
            files: vec![],
        }));
        let mut edited = original.fork_before(branch_id.clone(), 0)?;
        edited.push(Message::User(crate::agent::UserMessage {
            content: "edited message".into(),
            browser_client_id: None,
            browser_context: None,
            images: vec![],
            files: vec![],
        }));
        let mut unrelated = Session::new(SessionId::new("unrelated-dialogue"));
        for (session, call_id, input) in [
            (&mut original, "original-call", 100),
            (&mut edited, "edited-call", 200),
            (&mut unrelated, "unrelated-call", 400),
        ] {
            let usage = GenerationUsage {
                input_tokens: Some(input),
                output_tokens: Some(20),
                cached_tokens: Some(0),
                total_tokens: Some(input + 20),
            };
            session.record_token_usage(usage);
            session.input_tokens = Some(input);
            chat.sessions.save(session).await?;
            crate::billing::record_call(
                &chat.sessions,
                session.id().as_str(),
                session.generation(),
                crate::billing::Call {
                    id: call_id,
                    model: "test-model",
                    kind: "chat",
                    run_id: Some(call_id),
                    origin: None,
                    usage,
                    rates: Some(crate::billing::Rates {
                        input_usd_per_million: Some(1_000_000.0),
                        output_usd_per_million: Some(1_000_000.0),
                        ..Default::default()
                    }),
                },
            )
            .await?;
        }
        chat.sessions.with_connection(|db| {
            db.execute("INSERT INTO web_chat_branches VALUES('edited-version','original-version','original-version',0)", [])?;
            Ok(())
        }).await?;

        for (id, context) in [(&id, 100), (&branch_id, 200)] {
            for snapshot in [
                chat.snapshot(id.as_str()).await?,
                chat.remote_snapshot(id).await.unwrap().run.unwrap(),
            ] {
                assert_eq!(snapshot["token_usage"]["total_tokens"], 340);
                assert_eq!(snapshot["token_usage"]["requests"], 2);
                assert_eq!(snapshot["session_cost"]["total_usd"], 340.0);
                assert_eq!(snapshot["session_cost"]["partial"], false);
                assert_eq!(snapshot["session_cost"]["models"][0]["count"], 2);
                assert_eq!(snapshot["context_tokens"], context);
            }
        }
        let history = crate::billing::model_history(
            &chat.sessions,
            branch_id.as_str(),
            edited.generation(),
            "test-model",
            None,
        )
        .await?;
        let history = serde_json::to_value(history)?;
        assert_eq!(history["calls"].as_array().unwrap().len(), 2);
        assert_eq!(history["calls"][1]["id"], "original-call");
        Ok(())
    }

    #[tokio::test]
    async fn snapshots_expose_session_cost() {
        let data = tempfile::tempdir().unwrap();
        let chat = super::super::chat_tests::chat(data.path()).await;
        let id = SessionId::new(uuid::Uuid::new_v4().to_string());
        chat.sessions.save(&Session::new(id.clone())).await.unwrap();

        let expected = json!({"total_usd":0.0,"partial":false,"calls":[],"models":[]});
        assert_eq!(
            chat.snapshot(id.as_str()).await.unwrap()["session_cost"],
            expected
        );
        assert_eq!(
            chat.remote_snapshot(&id).await.unwrap().run.unwrap()["session_cost"],
            expected
        );
    }

    #[tokio::test]
    async fn shutdown_finishes_with_chat_observer_still_connected() {
        let data = tempfile::tempdir().unwrap();
        let chat = super::super::chat_tests::chat(data.path()).await;
        let id = uuid::Uuid::new_v4().to_string();
        chat.sessions
            .save(&Session::new(SessionId::new(&id)))
            .await
            .unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}/", listener.local_addr().unwrap());
        let settings = Settings {
            trusted_proxies: Vec::new(),
            listen: listener.local_addr().unwrap(),
            base_url: base.parse().unwrap(),
        };
        let auth = AuthStore::new(data.path());
        auth.set_password("test-owner-passphrase").unwrap();
        let token = auth
            .login("test-owner-passphrase", chrono::Utc::now().timestamp())
            .unwrap()
            .unwrap();
        let cookie = super::super::auth::session_cookie(&settings, &token, false)
            .split(';')
            .next()
            .unwrap()
            .to_owned();
        let router =
            super::super::server::router_with_chat(settings, data.path(), Some(chat.clone()));
        let mut server = tokio::spawn(super::super::server::serve_with_shutdown(
            listener,
            router,
            chat.runner.shutdown_receiver(),
        ));
        let mut observer = reqwest::Client::new()
            .get(format!("{base}api/chat/sessions/{id}/events"))
            .header("Cookie", cookie)
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap();
        let first = observer.chunk().await.unwrap().unwrap();
        assert!(String::from_utf8_lossy(&first).contains("snapshot"));

        chat.runner.suspend();
        let stopped = tokio::time::timeout(Duration::from_secs(2), &mut server).await;
        if stopped.is_err() {
            server.abort();
        }
        stopped
            .expect("graceful shutdown waited for the browser to close its SSE connection")
            .unwrap()
            .unwrap();
        assert!(observer.chunk().await.unwrap().is_none());
    }

    #[tokio::test]
    async fn cancelled_resume_handler_still_drains_saved_queue() {
        let data = tempfile::tempdir().unwrap();
        let chat = super::super::chat_tests::chat(data.path()).await;
        let id = uuid::Uuid::new_v4().to_string();
        chat.sessions
            .save(&Session::new(SessionId::new(&id)))
            .await
            .unwrap();
        let request = crate::agent::inbox::SubmissionRequest::new(
            &SessionId::new(&id),
            crate::gateway::IncomingMessage::new(
                crate::gateway::InterfaceId("web".into()),
                &id,
                "resume saved input",
            ),
            crate::agent::inbox::BusyMode::FollowUp,
        );
        let request_id = request.request_id.clone();
        chat.sessions.submit(request).await.unwrap();
        let db =
            rusqlite::Connection::open(data.path().join("owner-sessions/state.sqlite3")).unwrap();
        db.execute(
            "INSERT INTO inbox_controls VALUES(?1,'Stopped by user')",
            [&id],
        )
        .unwrap();
        db.execute_batch("BEGIN IMMEDIATE").unwrap();
        let state = WebState {
            streams: Arc::new(Semaphore::new(64)),
            settings: Settings {
                trusted_proxies: Vec::new(),
                listen: "127.0.0.1:0".parse().unwrap(),
                base_url: "http://127.0.0.1/".parse().unwrap(),
            },
            auth: AuthStore::new(data.path()),
            chat: Some(chat.clone()),
        };
        let handler = tokio::spawn(resume(Extension(state), Path(id.clone())));
        tokio::time::timeout(Duration::from_secs(3), async {
            while chat.runs.try_lock().is_ok() {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .unwrap();
        handler.abort();
        let _ = handler.await;
        db.execute_batch("COMMIT").unwrap();
        tokio::time::timeout(Duration::from_secs(3), async {
            loop {
                if chat
                    .sessions
                    .submission(&id, &request_id)
                    .await
                    .unwrap()
                    .is_some_and(|record| {
                        record.status == crate::agent::inbox::SubmissionStatus::Done
                    })
                {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("Disconnected resume handler stranded an unblocked queue");
    }

    #[tokio::test]
    async fn cancelled_http_handler_keeps_admitted_files_and_starts_worker() {
        let data = tempfile::tempdir().unwrap();
        let chat = super::super::chat_tests::chat(data.path()).await;
        let id = uuid::Uuid::new_v4().to_string();
        chat.sessions
            .save(&Session::new(SessionId::new(&id)))
            .await
            .unwrap();
        let state = WebState {
            streams: Arc::new(Semaphore::new(64)),
            settings: Settings {
                trusted_proxies: Vec::new(),
                listen: "127.0.0.1:0".parse().unwrap(),
                base_url: "http://127.0.0.1/".parse().unwrap(),
            },
            auth: AuthStore::new(data.path()),
            chat: Some(chat.clone()),
        };
        let request_id = uuid::Uuid::new_v4().to_string();
        let request = Request::builder()
            .header("Content-Type", "multipart/form-data; boundary=chat-test")
            .body(axum::body::Body::from(super::super::chat_tests::multipart(
                &id,
                &request_id,
                "",
                &[("notes.txt", b"keep this file")],
            )))
            .unwrap();
        let db =
            rusqlite::Connection::open(data.path().join("owner-sessions/state.sqlite3")).unwrap();
        db.execute_batch("BEGIN IMMEDIATE").unwrap();
        let handler = tokio::spawn(send(Extension(state), request));
        let directory = chat.attachment_directory.join(&id);
        tokio::time::timeout(Duration::from_secs(3), async {
            loop {
                if std::fs::read_dir(&directory).is_ok_and(|mut entries| entries.next().is_some()) {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .unwrap();
        handler.abort();
        let _ = handler.await;
        db.execute_batch("COMMIT").unwrap();
        tokio::time::timeout(Duration::from_secs(3), async {
            loop {
                if let Some(record) = chat.sessions.submission(&id, &request_id).await.unwrap()
                    && record.status == crate::agent::inbox::SubmissionStatus::Done
                {
                    assert_eq!(
                        record.request.message.files[0].bytes().await.unwrap(),
                        b"keep this file"
                    );
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("accepted upload lost its files or worker when the HTTP handler was cancelled");
    }
}
