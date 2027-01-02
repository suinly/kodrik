use crate::{
    Interface,
    agent::{
        AgentRunner,
        reminders::{ReminderStore, Status},
    },
    config::CompanionConfig,
};
use chrono::{DateTime, Utc};
use std::{sync::Arc, time::Duration};

pub(crate) struct Wakeups {
    store: ReminderStore,
    runner: Arc<AgentRunner>,
    config: CompanionConfig,
    access: Option<(crate::web::auth::AuthStore, u64)>,
}

impl Wakeups {
    pub(crate) fn new(
        store: ReminderStore,
        runner: Arc<AgentRunner>,
        config: CompanionConfig,
    ) -> Self {
        Self {
            store,
            runner,
            config,
            access: None,
        }
    }

    pub(crate) fn with_access(
        mut self,
        access: Option<(crate::web::auth::AuthStore, u64)>,
    ) -> Self {
        self.access = access;
        self
    }

    pub(crate) fn run(
        self,
        interfaces: Vec<Arc<dyn Interface>>,
    ) -> impl std::future::Future<Output = ()> {
        let mut shutdown = self.runner.shutdown_receiver();
        let runner = Arc::downgrade(&self.runner);
        let Self {
            store,
            config,
            access,
            ..
        } = self;
        async move {
            loop {
                tokio::select! {
                    biased;
                    _ = shutdown.wait_for(|stopped| *stopped) => return,
                    result = Box::pin(Self::run_owned(store.clone(), runner.clone(), config.clone(), access.clone(), interfaces.clone())) => {
                        if let Err(error) = result {
                            log::error!("Wakeup scheduler stopped; restart Kodrik after fixing storage: {error:#}");
                            return;
                        }
                    }
                }
                tokio::select! {
                    _ = shutdown.wait_for(|stopped| *stopped) => return,
                    _ = tokio::time::sleep(Duration::from_secs(5)) => {}
                }
            }
        }
    }

    async fn run_owned(
        store: ReminderStore,
        runner: std::sync::Weak<AgentRunner>,
        config: CompanionConfig,
        access: Option<(crate::web::auth::AuthStore, u64)>,
        interfaces: Vec<Arc<dyn Interface>>,
    ) -> anyhow::Result<()> {
        let store = tokio::task::spawn_blocking(move || -> anyhow::Result<_> {
            let Some(owner) = store.scheduler_lock()? else {
                return Ok(None);
            };
            let store = store.with_scheduler_owner(owner);
            store.recover()?;
            Ok(Some(store))
        })
        .await??;
        let Some(store) = store else {
            log::debug!("Wakeup scheduler already running for this data directory");
            return Ok(());
        };
        let mut tick = tokio::time::interval(Duration::from_secs(5));
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            tick.tick().await;
            let journal = store.clone();
            let now = Utc::now();
            if tokio::task::spawn_blocking(move || journal.due(now))
                .await??
                .is_empty()
            {
                continue;
            }
            let Some(runner) = runner.upgrade() else {
                return Ok(());
            };
            let scheduler =
                Self::new(store.clone(), runner, config.clone()).with_access(access.clone());
            scheduler.check(&interfaces, Utc::now()).await?;
        }
    }

    async fn check(
        &self,
        interfaces: &[Arc<dyn Interface>],
        now: DateTime<Utc>,
    ) -> anyhow::Result<()> {
        let elapsed = std::time::Instant::now();
        let store = self.store.clone();
        let due = tokio::task::spawn_blocking(move || store.due(now)).await??;
        // ponytail: serial attempts; use per-chat workers if volume warrants it.
        for task in due {
            if let Some((auth, user)) = &self.access
                && !auth.allowed_user(*user)?
            {
                return Ok(());
            }
            let attempt_now = now + chrono::Duration::from_std(elapsed.elapsed())?;
            let interface = interfaces.iter().find(|i| {
                i.id().0 == task.recipient.interface
                    && i.allows_recipient(&task.recipient.chat)
                    && self
                        .access
                        .as_ref()
                        .is_none_or(|(_, user)| task.recipient.chat == user.to_string())
            });
            if interface.is_none() && !task.recipient.is_local() {
                let store = self.store.clone();
                tokio::task::spawn_blocking(move || {
                    store.note_unavailable(
                        &task.id,
                        "Recipient interface unavailable or invalid chat ID".into(),
                    )
                })
                .await??;
                continue;
            }
            let conversation = task.recipient.conversation();
            if self.runner.conversation_busy(&conversation).await {
                continue;
            }
            if matches!(task.status, Status::Pending | Status::Running) {
                let request = format!("wakeup:{}", task.id);
                let execution = self.runner.execute_wakeup(
                    interface.map(|i| i.as_ref()),
                    &self.store,
                    &task,
                    attempt_now,
                );
                if let Err(error) = crate::web::chat::WEB_REQUEST
                    .scope(request.clone(), execution)
                    .await
                {
                    if matches!(
                        error.downcast_ref::<std::fs::TryLockError>(),
                        Some(std::fs::TryLockError::WouldBlock)
                    ) {
                        continue;
                    }
                    return Err(error);
                }
                // The result is journaled; pending delivery survives gateway shutdown.
                if let Some(restart) = self.runner.wakeup_restart.get()
                    && restart.finish(Some(&request), None)?
                {
                    return Ok(());
                }
            }
            if let Some((auth, user)) = &self.access
                && !auth.allowed_user(*user)?
            {
                return Ok(());
            }
            let now = now + chrono::Duration::from_std(elapsed.elapsed())?;
            let store = self.store.clone();
            let id = task.id.clone();
            let current = tokio::task::spawn_blocking(move || store.due(now))
                .await??
                .into_iter()
                .find(|task| task.id == id);
            let Some(task) = current else {
                continue;
            };
            if let Err(error) = self
                .runner
                .deliver_wakeup(
                    interface.map(|i| i.as_ref()),
                    &self.store,
                    &task,
                    &self.config,
                    now,
                )
                .await
            {
                if matches!(
                    error.downcast_ref::<std::fs::TryLockError>(),
                    Some(std::fs::TryLockError::WouldBlock)
                ) {
                    continue;
                }
                return Err(error);
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        MessageId,
        agent::{
            Agent, AgentEvent, ContextBuilder, LlmContext,
            llm::LlmProvider,
            message::{Message, ToolCall},
            reminders::{Recipient, ReminderRequest},
            session::{JsonSessionStore, SessionId},
            tools::{ExecCommandTool, SessionSearchTool, Tool, ToolRegistry, WakeupTool},
        },
        gateway::{Event, InterfaceId},
        interfaces::SendRejection,
    };
    use serde_json::json;
    use std::sync::{
        Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    };
    use tokio::sync::mpsc;

    struct TaskModel {
        root: std::path::PathBuf,
        result: &'static str,
        calls: AtomicUsize,
        seen: Mutex<Vec<String>>,
    }

    struct IsolatedTaskModel(std::path::PathBuf);
    #[async_trait::async_trait]
    impl LlmProvider<crate::agent::llm::Kodrik> for IsolatedTaskModel {
        async fn generate(
            &self,
            context: &LlmContext<'_>,
            _: &[&dyn Tool],
            _: Option<&mpsc::Sender<AgentEvent>>,
        ) -> anyhow::Result<(Vec<Message>, Option<u64>)> {
            let message = if context.messages.len() == 1 {
                Message::ToolCall(ToolCall {
                    call_id: "probe".into(),
                    name: "exec_command".into(),
                    arguments: json!({"cmd":format!("cat '{}'; echo awake > marker", self.0.display())}),
                })
            } else {
                Message::Assistant(crate::agent::AssistantMessage {
                    phase: None,
                    content: "{\"message\":null}".into(),
                })
            };
            Ok((vec![message], None))
        }
    }

    #[tokio::test]
    async fn isolated_wakeup_keeps_virtual_shell_after_session_switch() {
        let root = tempfile::tempdir().unwrap();
        let secret = root.path().join("owner-secret");
        std::fs::write(&secret, "PRIVATE_WAKEUP_SECRET").unwrap();
        let space = root.path().join("group");
        let sandbox = Arc::new(crate::agent::sandbox::Sandbox::new(space.clone()));
        let sessions = Arc::new(JsonSessionStore::new(space.join("sessions")));
        let make_runner = || {
            AgentRunner::new(
                Arc::new(
                    Agent::new(
                        Arc::new(IsolatedTaskModel(secret.clone())),
                        ToolRegistry::default().register(sandbox.tool("exec_command")),
                        ContextBuilder::new("group"),
                    )
                    .with_sandbox(Arc::new(crate::agent::sandbox::Sandbox::new(space.clone()))),
                ),
                Arc::new(JsonSessionStore::new(space.join("sessions"))),
            )
        };
        let runner = make_runner();
        let store = ReminderStore::wakeups(&space);
        let source = runner
            .new_session(&SessionId::new("telegram:test:-42"))
            .await
            .unwrap();
        store.execute_wakeup(
            &Recipient { interface: "telegram:test".into(), chat: "-42".into() }, source.id().as_str(),
            serde_json::from_value(json!({"action":"create", "text":"Check isolation", "due_at":(Utc::now() - chrono::Duration::minutes(1)).to_rfc3339()})).unwrap(),
            Utc::now() - chrono::Duration::minutes(2)).unwrap();
        drop(store);
        let store = ReminderStore::wakeups(&space);
        runner
            .new_session(&SessionId::new("telegram:test:-42"))
            .await
            .unwrap();
        drop(runner);
        let runner = make_runner();
        let task = store.due(Utc::now()).unwrap().pop().unwrap();
        runner
            .execute_wakeup(Some(&Chat::new(false)), &store, &task, Utc::now())
            .await
            .unwrap();
        let all: serde_json::Value =
            serde_json::from_slice(&std::fs::read(space.join("wakeups.json")).unwrap()).unwrap();
        assert_eq!(all[0]["status"], "completed");
        assert_eq!(
            sandbox
                .tool("exec_command")
                .execute(json!({"cmd":"cat marker"}))
                .await
                .unwrap()
                .output["stdout"],
            "awake\n"
        );
        assert!(!space.join("marker").exists());
        use crate::agent::session::SessionStore;
        let history = sessions.load(source.id()).await.unwrap().unwrap();
        assert!(
            !serde_json::to_string(&history)
                .unwrap()
                .contains("PRIVATE_WAKEUP_SECRET")
        );
    }
    #[async_trait::async_trait]
    impl LlmProvider<crate::agent::llm::Kodrik> for TaskModel {
        async fn generate(
            &self,
            context: &LlmContext<'_>,
            tools: &[&dyn Tool],
            _: Option<&mpsc::Sender<AgentEvent>>,
        ) -> anyhow::Result<(Vec<Message>, Option<u64>)> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            let input_index = context.messages.iter().rposition(|message| matches!(message, Message::User(input) if input.content.starts_with("INTERNAL WAKEUP EVENT"))).expect("missing event");
            self.seen
                .lock()
                .unwrap()
                .push(format!("{:?}", context.messages));
            assert!(tools.iter().any(|tool| tool.name() == "exec_command"));
            assert!(tools.iter().any(|tool| tool.name() == "wakeups"));
            let results = context.messages[input_index..]
                .iter()
                .filter(|m| matches!(m, Message::ToolResult(_)))
                .count();
            if self.result == "stall" {
                tokio::time::sleep(Duration::from_secs(301)).await;
                return Ok((
                    vec![Message::Assistant(crate::agent::AssistantMessage {
                        phase: None,
                        content: r#"{"message":null}"#.into(),
                    })],
                    None,
                ));
            }
            if self.result == "long" && results < 17 {
                return Ok((
                    vec![Message::ToolCall(ToolCall {
                        call_id: format!("shell-{results}"),
                        name: "exec_command".into(),
                        arguments: json!({"cmd":"sh -c 'printf x >> marker'", "workdir":self.root}),
                    })],
                    None,
                ));
            }
            let message = match results {
                0 => Message::ToolCall(ToolCall {
                    call_id: format!("shell-{input_index}"),
                    name: "exec_command".into(),
                    arguments: json!({"cmd":"printf x >> marker; printf %s \"$KODRIK_WEB_REQUEST\" > restart-scope", "workdir":self.root}),
                }),
                1 => Message::ToolCall(ToolCall {
                    call_id: format!("follow-up-{input_index}"),
                    name: "wakeups".into(),
                    arguments: json!({"action":"create", "instruction":"Follow up on build", "due_at":(Utc::now() + chrono::Duration::days(30)).to_rfc3339()}),
                }),
                _ => Message::Assistant(crate::agent::AssistantMessage {
                    phase: None,
                    content: if self.result == "long" {
                        r#"{"message":null}"#
                    } else {
                        self.result
                    }
                    .into(),
                }),
            };
            Ok((vec![message], None))
        }
    }

    struct Chat {
        reject_once: AtomicBool,
        unknown: bool,
        allowed: AtomicBool,
        sent: Mutex<Vec<String>>,
    }
    impl Chat {
        fn new(reject: bool) -> Self {
            Self {
                reject_once: AtomicBool::new(reject),
                unknown: false,
                allowed: AtomicBool::new(true),
                sent: Mutex::new(vec![]),
            }
        }
    }
    #[async_trait::async_trait]
    impl Interface for Chat {
        fn id(&self) -> InterfaceId {
            InterfaceId("telegram:test".into())
        }
        fn allows_recipient(&self, chat: &str) -> bool {
            self.allowed.load(Ordering::SeqCst) && matches!(chat, "42" | "-42")
        }
        async fn run(&self, _: mpsc::Sender<Event>) -> anyhow::Result<()> {
            Ok(())
        }
        async fn send(&self, chat: &str, text: &str) -> anyhow::Result<MessageId> {
            assert_eq!(chat, "42");
            if self.unknown {
                anyhow::bail!("Connection lost");
            }
            if self.reject_once.swap(false, Ordering::SeqCst) {
                return Err(SendRejection {
                    error_code: 429,
                    description: "rate limited".into(),
                    retry_after: Some(60),
                }
                .into());
            }
            self.sent.lock().unwrap().push(text.into());
            Ok(MessageId("1".into()))
        }
    }

    fn setup(root: &std::path::Path, result: &'static str) -> (Wakeups, Arc<TaskModel>) {
        setup_with_sessions(
            root,
            result,
            Arc::new(JsonSessionStore::new(root.join("sessions"))),
        )
    }

    fn setup_with_sessions(
        root: &std::path::Path,
        result: &'static str,
        sessions: Arc<dyn crate::agent::session::RunnerStore>,
    ) -> (Wakeups, Arc<TaskModel>) {
        let model = Arc::new(TaskModel {
            root: root.to_owned(),
            result,
            calls: AtomicUsize::new(0),
            seen: Mutex::new(vec![]),
        });
        let runner = Arc::new(AgentRunner::new(
            Arc::new(Agent::new(
                model.clone(),
                ToolRegistry::default()
                    .register(Arc::new(ExecCommandTool))
                    .register(Arc::new(WakeupTool::new(root)))
                    .register(Arc::new(SessionSearchTool::new(root.join("sessions")))),
                ContextBuilder::new("test"),
            )),
            sessions,
        ));
        (
            Wakeups::new(
                ReminderStore::wakeups(root),
                runner,
                crate::config::CompanionConfig {
                    timezone: "UTC".into(),
                    quiet_start: 22,
                    quiet_end: 9,
                    ..Default::default()
                },
            ),
            model,
        )
    }

    #[tokio::test]
    async fn wakeups_deliver_local_results_once_without_telegram_or_enabled_web() {
        use crate::agent::session::{SessionStore, SqliteSessionStore};
        for interface in ["web", "webhook", "cli"] {
            let root = tempfile::tempdir().unwrap();
            let (mut scheduler, model) = setup(root.path(), "{\"message\":\"Build passed\"}");
            let sessions = Arc::new(
                SqliteSessionStore::open_async(root.path().join("sessions"))
                    .await
                    .unwrap(),
            );
            scheduler.runner = Arc::new(AgentRunner::new(
                Arc::new(Agent::new(
                    model.clone(),
                    ToolRegistry::default()
                        .register(Arc::new(ExecCommandTool))
                        .register(Arc::new(WakeupTool::new(root.path()))),
                    ContextBuilder::new("test"),
                )),
                sessions.clone(),
            ));
            let chat = if interface == "cli" {
                "main".into()
            } else {
                uuid::Uuid::new_v4().to_string()
            };
            let conversation = SessionId::new(if interface == "cli" {
                format!("cli:{chat}")
            } else {
                chat.clone()
            });
            let source = scheduler.runner.new_session(&conversation).await.unwrap();
            let now = Utc::now();
            use chrono::Timelike;
            scheduler.config.quiet_start = (now.hour() + 1) % 24;
            scheduler.config.quiet_end = (now.hour() + 2) % 24;
            let recipient = Recipient {
                interface: interface.into(),
                chat,
            };
            let created = scheduler.store.execute_wakeup(&recipient, source.id().as_str(), serde_json::from_value(json!({"action":"create","text":"Check build","due_at":(now-chrono::Duration::minutes(1)).to_rfc3339()})).unwrap(), now-chrono::Duration::minutes(2)).unwrap();
            let id = created["wakeup"]["id"].as_str().unwrap();
            let guard = sessions
                .execution_lock("conversation", conversation.as_str())
                .await
                .unwrap();
            scheduler.check(&[], now).await.unwrap();
            assert_eq!(model.calls.load(Ordering::SeqCst), 0);
            let restart = Arc::new(crate::gateway::restart::RestartCoordinator::new(
                root.path().to_owned(),
            ));
            assert!(scheduler.runner.wakeup_restart.set(restart.clone()).is_ok());
            restart
                .request_for(std::process::id(), Some(format!("wakeup:{id}")))
                .unwrap();
            assert!(!restart.finish(Some("wakeup:other"), None).unwrap());
            drop(guard);
            scheduler.check(&[], now).await.unwrap();
            assert!(*restart.subscribe().borrow());
            scheduler.check(&[], now).await.unwrap();
            assert_eq!(
                std::fs::read_to_string(root.path().join("restart-scope")).unwrap(),
                format!("wakeup:{id}")
            );
            let saved = sessions.load(source.id()).await.unwrap().unwrap();
            assert!(
                matches!(saved.messages().last(), Some(Message::Assistant(answer)) if answer.content == "Build passed"),
                "{}",
                serde_json::to_string(&saved).unwrap()
            );
            let calls = model.calls.load(Ordering::SeqCst);
            // Crash after the atomic history write but before journal completion.
            let path = root.path().join("wakeups.json");
            let mut records: Vec<crate::agent::reminders::Reminder> =
                serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
            records.iter_mut().find(|r| r.id == id).unwrap().status = Status::Ready;
            std::fs::write(&path, serde_json::to_vec(&records).unwrap()).unwrap();
            scheduler.store.recover().unwrap();
            scheduler.check(&[], now).await.unwrap();
            assert_eq!(model.calls.load(Ordering::SeqCst), calls);
            let saved = sessions.load(source.id()).await.unwrap().unwrap();
            assert_eq!(
                saved
                    .messages()
                    .iter()
                    .filter(|m| matches!(m, Message::Assistant(a) if a.content == "Build passed"))
                    .count(),
                1
            );
        }
    }

    fn create(store: &ReminderStore, source: &str) -> String {
        create_at(store, source, Utc::now())
    }

    fn create_at(store: &ReminderStore, source: &str, now: DateTime<Utc>) -> String {
        store.execute_wakeup(&Recipient { interface:"telegram:test".into(), chat:"42".into() }, source,
            serde_json::from_value::<ReminderRequest>(json!({"action":"create", "text":"Check build", "due_at":(now - chrono::Duration::minutes(1)).to_rfc3339()})).unwrap(),
            now - chrono::Duration::minutes(2)).unwrap()["wakeup"]["id"].as_str().unwrap().into()
    }

    #[tokio::test]
    async fn durable_wakeup_continues_inactive_source_history() {
        use crate::agent::session::{SessionStore, SqliteSessionStore};
        let root = tempfile::tempdir().unwrap();
        let (mut scheduler, model) = setup(root.path(), r#"{"message":"Build passed"}"#);
        let sessions = Arc::new(
            SqliteSessionStore::open_async(root.path().join("sessions"))
                .await
                .unwrap(),
        );
        scheduler.runner = Arc::new(AgentRunner::new(
            Arc::new(Agent::new(
                model.clone(),
                ToolRegistry::default()
                    .register(Arc::new(ExecCommandTool))
                    .register(Arc::new(WakeupTool::new(root.path()))),
                ContextBuilder::new("test"),
            )),
            sessions.clone(),
        ));
        let conversation = SessionId::new("telegram:test:42");
        let mut source = scheduler.runner.new_session(&conversation).await.unwrap();
        let id = create(&scheduler.store, source.id().as_str());
        source.push(Message::Assistant(crate::agent::AssistantMessage {
            phase: None,
            content: "Written after scheduling".into(),
        }));
        sessions.save(&source).await.unwrap();
        let current = scheduler.runner.new_session(&conversation).await.unwrap();
        let now = Utc::now();
        let task = scheduler.store.due(now).unwrap().pop().unwrap();
        let chat = Chat::new(false);
        scheduler
            .runner
            .execute_wakeup(Some(&chat), &scheduler.store, &task, now)
            .await
            .unwrap();
        let ready = scheduler
            .store
            .due(now)
            .unwrap()
            .into_iter()
            .find(|task| task.id == id)
            .unwrap();
        let saved = sessions.load(source.id()).await.unwrap().unwrap();
        assert!(
            saved
                .messages()
                .iter()
                .any(|m| matches!(m, Message::ToolResult(_)))
        );
        assert!(
            !saved
                .messages()
                .iter()
                .any(|m| matches!(m, Message::Assistant(a) if a.content.contains("Build passed")))
        );
        assert!(model.seen.lock().unwrap()[0].contains("Written after scheduling"));
        use chrono::Timelike;
        scheduler.config.quiet_start = (now.hour() + 1) % 24;
        scheduler.config.quiet_end = (now.hour() + 2) % 24;
        scheduler
            .runner
            .deliver_wakeup(
                Some(&chat),
                &scheduler.store,
                &ready,
                &scheduler.config,
                now,
            )
            .await
            .unwrap();
        let saved = sessions.load(source.id()).await.unwrap().unwrap();
        assert!(
            matches!(saved.messages().last(), Some(Message::Assistant(a)) if a.content == "Build passed")
        );
        assert!(
            sessions
                .load(current.id())
                .await
                .unwrap()
                .unwrap()
                .messages()
                .is_empty()
        );
        assert_eq!(
            sessions.active_id(&conversation).await.unwrap(),
            *current.id()
        );
    }

    #[tokio::test]
    async fn wakeup_follow_up_keeps_personal_source_after_restart() {
        use crate::agent::session::{SessionStore, SqliteSessionStore};
        let root = tempfile::tempdir().unwrap();
        let conversation = SessionId::new("telegram:test:42");
        let mut source_id = String::new();
        let mut source_generation = String::new();
        for turn in 0..2 {
            let sessions = Arc::new(
                SqliteSessionStore::open_async(root.path().join("sessions"))
                    .await
                    .unwrap(),
            );
            let runner = AgentRunner::new(
                Arc::new(Agent::new(
                    Arc::new(TaskModel {
                        root: root.path().to_owned(),
                        result: "{\"message\":null}",
                        calls: AtomicUsize::new(0),
                        seen: Mutex::new(vec![]),
                    }),
                    ToolRegistry::default()
                        .register(Arc::new(ExecCommandTool))
                        .register(Arc::new(WakeupTool::new(root.path()))),
                    ContextBuilder::new("test"),
                )),
                sessions.clone(),
            );
            let store = ReminderStore::wakeups(root.path());
            store.recover().unwrap();
            if turn == 0 {
                let source = runner.new_session(&conversation).await.unwrap();
                source_id = source.id().as_str().to_owned();
                source_generation = source.generation().to_owned();
                create(&store, &source_id);
            }
            let now = Utc::now() + chrono::Duration::days(31 * turn);
            let task = store.due(now).unwrap().pop().unwrap();
            assert_eq!(task.source_session.as_deref(), Some(source_id.as_str()));
            runner
                .execute_wakeup(Some(&Chat::new(false)), &store, &task, now)
                .await
                .unwrap();
            let history = sessions
                .load(&SessionId::new(&source_id))
                .await
                .unwrap()
                .unwrap();
            assert_eq!(history.generation(), source_generation);
            assert_eq!(
                history
                    .messages()
                    .iter()
                    .filter(|message| matches!(message, Message::ToolResult(_)))
                    .count(),
                (turn as usize + 1) * 2
            );
            let saved: Vec<crate::agent::reminders::Reminder> =
                serde_json::from_slice(&std::fs::read(root.path().join("wakeups.json")).unwrap())
                    .unwrap();
            assert_eq!(
                saved.iter().find(|r| r.id == task.id).unwrap().status,
                Status::Completed
            );
            let next = saved.iter().find(|r| r.status == Status::Pending).unwrap();
            assert_eq!(next.source_session.as_deref(), Some(source_id.as_str()));
        }
        assert_eq!(
            std::fs::read_to_string(root.path().join("marker")).unwrap(),
            "xx"
        );
    }

    struct ApprovalTaskModel(std::path::PathBuf);

    #[async_trait::async_trait]
    impl LlmProvider<crate::agent::llm::Kodrik> for ApprovalTaskModel {
        async fn generate(
            &self,
            context: &LlmContext<'_>,
            _: &[&dyn Tool],
            _: Option<&mpsc::Sender<AgentEvent>>,
        ) -> anyhow::Result<(Vec<Message>, Option<u64>)> {
            let message = if context.messages.len() == 1 {
                Message::ToolCall(ToolCall {
                    call_id: "effect".into(),
                    name: "exec_command".into(),
                    arguments: json!({"cmd":"printf x >> marker", "workdir":self.0}),
                })
            } else {
                Message::Assistant(crate::agent::AssistantMessage {
                    phase: None,
                    content: "{\"message\":null}".into(),
                })
            };
            Ok((vec![message], None))
        }
    }

    #[tokio::test]
    async fn durable_wakeup_binds_original_source_generation_and_preserves_it_on_replay() {
        use crate::agent::session::{Session, SessionStore, SqliteSessionStore};
        let root = tempfile::tempdir().unwrap();
        let sessions = Arc::new(
            SqliteSessionStore::open_async(root.path().join("sessions"))
                .await
                .unwrap(),
        );
        let runner = AgentRunner::new(
            Arc::new(Agent::new(
                Arc::new(ApprovalTaskModel(root.path().to_owned())),
                ToolRegistry::default().register(Arc::new(ExecCommandTool)),
                ContextBuilder::new("test"),
            )),
            sessions.clone(),
        );
        let conversation = SessionId::new("telegram:test:42");
        let source = runner.new_session(&conversation).await.unwrap();
        let store = ReminderStore::wakeups(root.path());
        let id = create(&store, source.id().as_str());
        runner.new_session(&conversation).await.unwrap();
        let task = store.due(Utc::now()).unwrap().pop().unwrap();
        runner
            .execute_wakeup(Some(&Chat::new(false)), &store, &task, Utc::now())
            .await
            .unwrap();
        let internal = format!("companion:wakeup:{id}");
        let history = sessions.load(source.id()).await.unwrap().unwrap();
        assert_eq!(history.generation(), source.generation());
        assert!(
            sessions
                .load(&SessionId::new(&internal))
                .await
                .unwrap()
                .is_none()
        );
        // A crash after the terminal checkpoint must not rebind to a reset source.
        sessions
            .save(&Session::new(source.id().clone()))
            .await
            .unwrap();
        let path = root.path().join("wakeups.json");
        let mut records: Vec<crate::agent::reminders::Reminder> =
            serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        records[0].status = Status::Running;
        std::fs::write(&path, serde_json::to_vec(&records).unwrap()).unwrap();
        store.recover().unwrap();
        runner
            .execute_wakeup(Some(&Chat::new(false)), &store, &records[0], Utc::now())
            .await
            .unwrap();
        let reopened = SqliteSessionStore::open_async(root.path().join("sessions"))
            .await
            .unwrap();
        let history = reopened.load(source.id()).await.unwrap().unwrap();
        assert_ne!(history.generation(), source.generation());
        assert!(history.messages().is_empty());
        assert_eq!(store.history().unwrap()[0].status, Status::Failed);
        assert_eq!(
            std::fs::read_to_string(root.path().join("marker")).unwrap(),
            "x"
        );
    }

    #[tokio::test]
    async fn durable_wakeup_missing_source_does_not_manufacture_approval_owner() {
        use crate::agent::session::{SessionStore, SqliteSessionStore};
        let root = tempfile::tempdir().unwrap();
        let sessions = Arc::new(
            SqliteSessionStore::open_async(root.path().join("sessions"))
                .await
                .unwrap(),
        );
        let runner = AgentRunner::new(
            Arc::new(Agent::new(
                Arc::new(ApprovalTaskModel(root.path().to_owned())),
                ToolRegistry::default().register(Arc::new(ExecCommandTool)),
                ContextBuilder::new("test"),
            )),
            sessions.clone(),
        );
        let store = ReminderStore::wakeups(root.path());
        create(&store, "missing-source");
        let task = store.due(Utc::now()).unwrap().pop().unwrap();
        runner
            .execute_wakeup(Some(&Chat::new(false)), &store, &task, Utc::now())
            .await
            .unwrap();
        let saved: Vec<crate::agent::reminders::Reminder> =
            serde_json::from_slice(&std::fs::read(root.path().join("wakeups.json")).unwrap())
                .unwrap();
        assert_eq!(saved[0].status, Status::Failed);
        assert!(
            saved[0]
                .last_error
                .as_deref()
                .unwrap()
                .contains("Wakeup source session not found")
        );
        assert!(
            sessions
                .submission(
                    &format!("companion:wakeup:{}", task.id),
                    &format!("wakeup:{}", task.id)
                )
                .await
                .unwrap()
                .is_none()
        );
        assert!(
            sessions
                .load(&SessionId::new("missing-source"))
                .await
                .unwrap()
                .is_none()
        );
        assert!(!root.path().join("marker").exists());
    }

    #[tokio::test]
    async fn deleted_wakeup_source_does_not_stop_later_tasks_or_replay_queued_input() {
        use crate::agent::{
            inbox::{BusyMode, SubmissionRequest, SubmissionStatus},
            session::{SessionStore, SqliteSessionStore},
        };
        for interrupted in [false, true] {
            let root = tempfile::tempdir().unwrap();
            let sessions = Arc::new(
                SqliteSessionStore::open_async(root.path().join("sessions"))
                    .await
                    .unwrap(),
            );
            let runner = Arc::new(AgentRunner::new(
                Arc::new(Agent::new(
                    Arc::new(ApprovalTaskModel(root.path().to_owned())),
                    ToolRegistry::default().register(Arc::new(ExecCommandTool)),
                    ContextBuilder::new("test"),
                )),
                sessions.clone(),
            ));
            let store = ReminderStore::wakeups(root.path());
            let source = runner
                .new_session(&SessionId::new("telegram:test:42"))
                .await
                .unwrap();
            let deleted = create(&store, source.id().as_str());
            sessions.delete(source.id()).await.unwrap();
            let internal = SessionId::new(format!("companion:wakeup:{deleted}"));
            let request_id = format!("wakeup:{deleted}");
            if interrupted {
                let mut input = crate::gateway::IncomingMessage::new(
                    InterfaceId("internal".into()),
                    "wakeup",
                    "previously queued",
                );
                input.request_id = request_id.clone();
                let request = SubmissionRequest::new(&internal, input, BusyMode::FollowUp);
                store
                    .claim_durable(&deleted, Utc::now(), request.clone(), None)
                    .unwrap()
                    .unwrap();
                sessions.submit(request).await.unwrap();
            }
            let valid_source = runner
                .new_session(&SessionId::new("telegram:test:42"))
                .await
                .unwrap();
            let valid = create(&store, valid_source.id().as_str());
            let scheduler = Wakeups::new(store.clone(), runner, CompanionConfig::default());
            let interfaces: Vec<Arc<dyn Interface>> = vec![Arc::new(Chat::new(false))];
            scheduler.check(&interfaces, Utc::now()).await.unwrap();
            store.recover().unwrap();
            scheduler.check(&interfaces, Utc::now()).await.unwrap();
            let saved: Vec<crate::agent::reminders::Reminder> =
                serde_json::from_slice(&std::fs::read(root.path().join("wakeups.json")).unwrap())
                    .unwrap();
            assert_eq!(
                saved.iter().find(|task| task.id == deleted).unwrap().status,
                Status::Failed
            );
            assert_eq!(
                saved.iter().find(|task| task.id == valid).unwrap().status,
                Status::Completed
            );
            assert_eq!(
                std::fs::read_to_string(root.path().join("marker")).unwrap(),
                "x"
            );
            let submission = sessions
                .submission(internal.as_str(), &request_id)
                .await
                .unwrap();
            if interrupted {
                assert_eq!(submission.unwrap().status, SubmissionStatus::Cancelled);
            } else {
                assert!(submission.is_none());
            }
            assert!(
                !sessions
                    .queued_conversations()
                    .await
                    .unwrap()
                    .contains(&internal)
            );
            assert!(sessions.load(source.id()).await.unwrap().is_none());
        }
    }

    #[tokio::test]
    async fn durable_wakeup_uses_source_approvals_without_a_live_source_run() {
        use crate::agent::{
            command_audit::CommandAuditMode,
            session::{SessionStore, SqliteSessionStore},
            system_one::SystemOne,
        };
        for (mode, approve) in [
            (CommandAuditMode::Ask, Some(false)),
            (CommandAuditMode::Ask, Some(true)),
            (CommandAuditMode::Trusted, None),
        ] {
            let root = tempfile::tempdir().unwrap();
            let sessions = Arc::new(
                SqliteSessionStore::open_async(root.path().join("sessions"))
                    .await
                    .unwrap(),
            );
            sessions
                .set_default_command_audit_mode(CommandAuditMode::Ask)
                .await
                .unwrap();
            let model = Arc::new(ApprovalTaskModel(root.path().to_owned()));
            let runner = Arc::new(AgentRunner::new(
                Arc::new(
                    Agent::new(
                        model.clone(),
                        ToolRegistry::default().register(Arc::new(ExecCommandTool)),
                        ContextBuilder::new("test"),
                    )
                    .with_command_auditor(SystemOne::new(model)),
                ),
                sessions.clone(),
            ));
            let source = runner
                .new_session(&SessionId::new("telegram:test:42"))
                .await
                .unwrap();
            sessions
                .set_command_audit_mode(source.id().as_str(), mode)
                .await
                .unwrap();
            assert!(sessions.unfinished_runs().await.unwrap().is_empty());
            let store = ReminderStore::wakeups(root.path());
            let id = create(&store, source.id().as_str());
            let task = store.due(Utc::now()).unwrap().pop().unwrap();
            let journal = store.clone();
            let mut execution = tokio::spawn(async move {
                runner
                    .execute_wakeup(Some(&Chat::new(false)), &journal, &task, Utc::now())
                    .await
            });
            if let Some(approve) = approve {
                let approval = tokio::time::timeout(Duration::from_secs(5), async {
                    loop {
                        let pending = sessions
                            .pending_command_approvals(source.id().as_str())
                            .await
                            .unwrap();
                        if let Some(approval) = pending.into_iter().next() {
                            break approval;
                        }
                        assert!(
                            !execution.is_finished(),
                            "wakeup finished without a source approval"
                        );
                        tokio::time::sleep(Duration::from_millis(10)).await;
                    }
                })
                .await
                .expect("source approval must not require a live source run");
                assert!(!root.path().join("marker").exists());
                assert!(
                    tokio::time::timeout(Duration::from_millis(100), &mut execution)
                        .await
                        .is_err()
                );
                sessions
                    .decide_command_approval(source.id().as_str(), &approval.id, approve)
                    .await
                    .unwrap();
            }
            tokio::time::timeout(Duration::from_secs(5), execution)
                .await
                .unwrap()
                .unwrap()
                .unwrap();
            let expected_effect = approve != Some(false);
            assert_eq!(root.path().join("marker").exists(), expected_effect);
            if expected_effect {
                assert_eq!(
                    std::fs::read_to_string(root.path().join("marker")).unwrap(),
                    "x"
                );
            }
            assert!(
                sessions
                    .pending_command_approvals(source.id().as_str())
                    .await
                    .unwrap()
                    .is_empty()
            );
            let saved: Vec<crate::agent::reminders::Reminder> =
                serde_json::from_slice(&std::fs::read(root.path().join("wakeups.json")).unwrap())
                    .unwrap();
            assert_eq!(
                saved.iter().find(|task| task.id == id).unwrap().status,
                Status::Completed
            );
            let history = sessions.load(source.id()).await.unwrap().unwrap();
            assert_eq!(history.generation(), source.generation());
            assert!(
                history
                    .messages()
                    .iter()
                    .any(|message| matches!(message, Message::ToolResult(_)))
            );
        }
    }

    #[tokio::test]
    async fn wakeups_recheck_revocation_after_execution_before_delivery() {
        struct RevokingModel {
            model: Arc<TaskModel>,
            auth: crate::web::auth::AuthStore,
        }
        #[async_trait::async_trait]
        impl LlmProvider<crate::agent::llm::Kodrik> for RevokingModel {
            async fn generate(
                &self,
                context: &LlmContext<'_>,
                tools: &[&dyn Tool],
                progress: Option<&mpsc::Sender<AgentEvent>>,
            ) -> anyhow::Result<(Vec<Message>, Option<u64>)> {
                let result = self.model.generate(context, tools, progress).await?;
                if result.0.iter().any(|m| matches!(m, Message::Assistant(_))) {
                    self.auth.revoke_user(42)?;
                }
                Ok(result)
            }
        }
        let root = tempfile::tempdir().unwrap();
        let auth = crate::web::auth::AuthStore::new(root.path());
        auth.grant_test_user(42).unwrap();
        let (mut scheduler, model) = setup(root.path(), "{\"message\":\"Build passed\"}");
        scheduler.runner = Arc::new(AgentRunner::new(
            Arc::new(Agent::new(
                Arc::new(RevokingModel {
                    model,
                    auth: auth.clone(),
                }),
                ToolRegistry::default()
                    .register(Arc::new(ExecCommandTool))
                    .register(Arc::new(WakeupTool::new(root.path()))),
                ContextBuilder::new("test"),
            )),
            Arc::new(JsonSessionStore::new(root.path().join("sessions"))),
        ));
        scheduler.access = Some((auth, 42));
        let source = scheduler
            .runner
            .new_session(&SessionId::new("telegram:test:42"))
            .await
            .unwrap();
        create(&scheduler.store, source.id().as_str());
        let chat = Arc::new(Chat::new(false));
        let now = Utc::now();
        use chrono::Timelike;
        scheduler.config.quiet_start = (now.hour() + 1) % 24;
        scheduler.config.quiet_end = (now.hour() + 2) % 24;
        scheduler.check(&[chat.clone()], now).await.unwrap();
        assert!(
            !scheduler
                .access
                .as_ref()
                .unwrap()
                .0
                .allowed_user(42)
                .unwrap()
        );
        assert!(chat.sent.lock().unwrap().is_empty());
        assert_eq!(records(&scheduler.store)["wakeups"][0]["status"], "ready");
    }

    #[tokio::test]
    async fn wakeups_recheck_delivery_locks_and_defer_a_busy_telegram_session() {
        use crate::agent::session::SqliteSessionStore;
        use chrono::Timelike;
        let root = tempfile::tempdir().unwrap();
        let (mut scheduler, model) = setup(root.path(), "{\"message\":null}");
        let sessions = Arc::new(
            SqliteSessionStore::open_async(root.path().join("sessions"))
                .await
                .unwrap(),
        );
        scheduler.runner = Arc::new(AgentRunner::new(
            Arc::new(Agent::new(
                model,
                ToolRegistry::default(),
                ContextBuilder::new("test"),
            )),
            sessions.clone(),
        ));
        let conversation = SessionId::new("telegram:test:42");
        let source = scheduler.runner.new_session(&conversation).await.unwrap();
        let id = create(&scheduler.store, source.id().as_str());
        let now = Utc::now();
        scheduler.config.quiet_start = (now.hour() + 1) % 24;
        scheduler.config.quiet_end = (now.hour() + 2) % 24;
        scheduler.store.claim(&id, now).unwrap().unwrap();
        scheduler
            .store
            .complete_execution(&id, Some("Ready result".into()))
            .unwrap();
        let chat = Arc::new(Chat::new(false));
        let guard = sessions
            .execution_lock("session", source.id().as_str())
            .await
            .unwrap();
        scheduler.check(&[chat.clone()], now).await.unwrap();
        assert!(chat.sent.lock().unwrap().is_empty());
        drop(guard);
        scheduler.check(&[chat.clone()], now).await.unwrap();
        assert_eq!(*chat.sent.lock().unwrap(), ["Ready result"]);
        assert!(scheduler.store.due(now).unwrap().is_empty());
    }
    // Read through list instead of exposing store internals for tests.
    fn records(store: &ReminderStore) -> serde_json::Value {
        store
            .execute_wakeup(
                &Recipient {
                    interface: "telegram:test".into(),
                    chat: "42".into(),
                },
                "session",
                serde_json::from_value(json!({"action":"list"})).unwrap(),
                Utc::now(),
            )
            .unwrap()
    }

    #[tokio::test]
    async fn wakeups_execute_tools_after_new_and_deliver_saved_result_once() {
        let root = tempfile::tempdir().unwrap();
        let (scheduler, model) = setup(root.path(), "{\"message\":\"Build passed\"}");
        let conversation = SessionId::new("telegram:test:42");
        let source = scheduler.runner.new_session(&conversation).await.unwrap();
        let quiet = Utc::now()
            .date_naive()
            .and_hms_opt(23, 0, 0)
            .unwrap()
            .and_utc();
        let id = create_at(&scheduler.store, source.id().as_str(), quiet);
        let current = scheduler.runner.new_session(&conversation).await.unwrap();
        let chat = Arc::new(Chat::new(true));
        let interfaces: Vec<Arc<dyn Interface>> = vec![chat.clone()];
        scheduler.check(&interfaces, quiet).await.unwrap();
        assert_eq!(
            std::fs::read_to_string(root.path().join("marker")).unwrap(),
            "x"
        );
        assert!(chat.sent.lock().unwrap().is_empty());
        assert_eq!(
            records(&scheduler.store)["wakeups"]
                .as_array()
                .unwrap()
                .len(),
            2
        );
        let reopened = Wakeups::new(
            ReminderStore::wakeups(root.path()),
            scheduler.runner.clone(),
            scheduler.config.clone(),
        );
        reopened.store.recover().unwrap();
        let day = quiet + chrono::Duration::hours(13);
        reopened.check(&interfaces, day).await.unwrap();
        assert_eq!(records(&reopened.store)["wakeups"][0]["status"], "ready");
        reopened
            .check(&interfaces, day + chrono::Duration::minutes(2))
            .await
            .unwrap();
        reopened
            .check(&interfaces, day + chrono::Duration::minutes(3))
            .await
            .unwrap();
        assert_eq!(*chat.sent.lock().unwrap(), vec!["Build passed"]);
        assert_eq!(model.calls.load(Ordering::SeqCst), 3);
        assert_eq!(
            std::fs::read_to_string(root.path().join("marker")).unwrap(),
            "x"
        );
        let active = scheduler.runner.load_session(conversation).await.unwrap();
        assert_eq!(active.id(), current.id());
        assert!(active.messages().is_empty());
        assert!(
            scheduler
                .runner
                .list_sessions()
                .await
                .unwrap()
                .iter()
                .all(|s| !s.id().as_str().starts_with("companion:wakeup:"))
        );
        let output = SessionSearchTool::new(root.path().join("sessions"))
            .execute(json!({"query":"Check build"}))
            .await
            .unwrap();
        assert!(!output.output["results"].as_array().unwrap().is_empty());
        assert!(reopened.store.claim(&id, day).unwrap().is_none());
    }

    #[tokio::test]
    async fn wakeups_silence_and_invalid_results_never_repeat_tools() {
        for (result, expected) in [
            ("{\"message\":null}", "completed"),
            ("invalid", "uncertain"),
        ] {
            let root = tempfile::tempdir().unwrap();
            let (scheduler, model) = setup(root.path(), result);
            let source = scheduler
                .runner
                .new_session(&SessionId::new("telegram:test:42"))
                .await
                .unwrap();
            let id = create(&scheduler.store, source.id().as_str());
            let chat = Arc::new(Chat::new(false));
            let interfaces: Vec<Arc<dyn Interface>> = vec![chat.clone()];
            scheduler.check(&interfaces, Utc::now()).await.unwrap();
            scheduler.check(&interfaces, Utc::now()).await.unwrap();
            let all: serde_json::Value =
                serde_json::from_slice(&std::fs::read(root.path().join("wakeups.json")).unwrap())
                    .unwrap();
            assert_eq!(all[0]["id"], id);
            assert_eq!(all[0]["status"], expected);
            assert_eq!(model.calls.load(Ordering::SeqCst), 3);
            assert!(chat.sent.lock().unwrap().is_empty());
            assert_eq!(
                std::fs::read_to_string(root.path().join("marker")).unwrap(),
                "x"
            );
        }
    }

    #[tokio::test]
    async fn wakeups_complete_after_more_than_sixteen_model_requests() {
        use crate::agent::session::{RunnerStore, SqliteSessionStore};
        for durable in [false, true] {
            let root = tempfile::tempdir().unwrap();
            let sessions_path = root.path().join("sessions");
            let sessions: Arc<dyn RunnerStore> = if durable {
                Arc::new(SqliteSessionStore::open_async(sessions_path).await.unwrap())
            } else {
                Arc::new(JsonSessionStore::new(sessions_path))
            };
            let (scheduler, model) = setup_with_sessions(root.path(), "long", sessions.clone());
            let source = scheduler
                .runner
                .new_session(&SessionId::new("telegram:test:42"))
                .await
                .unwrap();
            let id = create(&scheduler.store, source.id().as_str());
            let chat = Arc::new(Chat::new(false));
            let interfaces: Vec<Arc<dyn Interface>> = vec![chat.clone()];
            scheduler.check(&interfaces, Utc::now()).await.unwrap();
            scheduler.check(&interfaces, Utc::now()).await.unwrap();
            let journal: serde_json::Value =
                serde_json::from_slice(&std::fs::read(root.path().join("wakeups.json")).unwrap())
                    .unwrap();
            assert_eq!(journal[0]["id"], id);
            assert_eq!(journal[0]["status"], "completed", "{journal}");
            assert_eq!(model.calls.load(Ordering::SeqCst), 18);
            assert_eq!(
                std::fs::read_to_string(root.path().join("marker")).unwrap(),
                "xxxxxxxxxxxxxxxxx"
            );
            let saved = sessions.load(source.id()).await.unwrap().unwrap();
            assert_eq!(
                saved
                    .messages()
                    .iter()
                    .filter(|m| matches!(m, Message::ToolResult(_)))
                    .count(),
                17
            );
            assert!(chat.sent.lock().unwrap().is_empty());
        }
    }

    #[tokio::test(start_paused = true)]
    async fn wakeups_can_run_for_more_than_five_minutes() {
        let root = tempfile::tempdir().unwrap();
        let (scheduler, model) = setup(root.path(), "stall");
        let source = scheduler
            .runner
            .new_session(&SessionId::new("telegram:test:42"))
            .await
            .unwrap();
        let id = create(&scheduler.store, source.id().as_str());
        let chat = Arc::new(Chat::new(false));
        let interfaces: Vec<Arc<dyn Interface>> = vec![chat.clone()];
        let started = tokio::time::Instant::now();
        scheduler.check(&interfaces, Utc::now()).await.unwrap();
        assert_eq!(
            tokio::time::Instant::now() - started,
            Duration::from_secs(301)
        );
        scheduler.check(&interfaces, Utc::now()).await.unwrap();
        let journal: serde_json::Value =
            serde_json::from_slice(&std::fs::read(root.path().join("wakeups.json")).unwrap())
                .unwrap();
        assert_eq!(journal[0]["id"], id);
        assert_eq!(journal[0]["status"], "completed", "{journal}");
        assert_eq!(model.calls.load(Ordering::SeqCst), 1);
        let saved: crate::agent::session::Session = serde_json::from_slice(
            &std::fs::read(
                root.path()
                    .join("sessions")
                    .join(format!("{}.json", source.id().as_str())),
            )
            .unwrap(),
        )
        .unwrap();
        assert!(
            matches!(&saved.messages()[0], Message::User(m) if m.content.contains("Check build"))
        );
        assert!(chat.sent.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn wakeups_unknown_delivery_does_not_retry_and_revoked_chat_does_not_execute() {
        let root = tempfile::tempdir().unwrap();
        let (scheduler, model) = setup(root.path(), "{\"message\":\"Build passed\"}");
        let source = scheduler
            .runner
            .new_session(&SessionId::new("telegram:test:42"))
            .await
            .unwrap();
        let id = create(&scheduler.store, source.id().as_str());
        let mut chat = Chat::new(false);
        chat.unknown = true;
        chat.allowed.store(false, Ordering::SeqCst);
        let chat = Arc::new(chat);
        let interfaces: Vec<Arc<dyn Interface>> = vec![chat.clone()];
        let day = Utc::now()
            .date_naive()
            .and_hms_opt(12, 0, 0)
            .unwrap()
            .and_utc()
            + chrono::Duration::days(1);
        scheduler.check(&interfaces, day).await.unwrap();
        assert_eq!(model.calls.load(Ordering::SeqCst), 0);
        assert_eq!(records(&scheduler.store)["wakeups"][0]["status"], "pending");
        chat.allowed.store(true, Ordering::SeqCst);
        scheduler.check(&interfaces, day).await.unwrap();
        scheduler.check(&interfaces, day).await.unwrap();
        assert_eq!(model.calls.load(Ordering::SeqCst), 3);
        let listed = records(&scheduler.store);
        assert_eq!(listed["wakeups"][0]["id"], id);
        assert_eq!(listed["wakeups"][0]["status"], "uncertain");
        assert!(
            listed["wakeups"][0]["last_error"]
                .as_str()
                .unwrap()
                .contains("Connection lost")
        );
        assert_eq!(
            std::fs::read_to_string(root.path().join("marker")).unwrap(),
            "x"
        );
    }
}
