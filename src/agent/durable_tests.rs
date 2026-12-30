use super::{
    message::{Message, ToolCall},
    session::{SessionId, SqliteSessionStore},
    tools::{Tool, ToolOutput, ToolRegistry},
    *,
};
use crate::gateway::{IncomingMessage, InterfaceId};
use std::{
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
};
use tokio::sync::mpsc;

#[tokio::test]
async fn ask_user_pauses_interactive_run_and_resumes_original_history() {
    let (_dir, runner, calls, _) = setup("ask_user").await;
    let id = SessionId::new("cli:question-test");
    let mut message = IncomingMessage::new(InterfaceId("cli".into()), "question-test", "hello");
    message.interactive_cli = true;
    let result = runner.run(id.clone(), message, None).await;
    let store = runner.sqlite_store().unwrap();
    let runs = store.unfinished_runs().await.unwrap();
    assert_eq!(runs.len(), 1, "expected a waiting run, got {result:?}");
    let run = &runs[0];
    let super::run_state::RunPhase::AwaitingAnswer { question } = &run.phase else {
        panic!("expected a question, got {:?}", run.phase);
    };
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert!(
        store
            .answer_question(
                &run.id,
                &SessionId::new(&run.session_id),
                question.id,
                "cli",
                tools::ask_user::Answer::Text {
                    text: "my target".into()
                }
            )
            .await
            .unwrap()
    );
    let report = runner
        .recover(recovery::RecoveryTarget::Conversation(id))
        .await
        .unwrap();
    assert_eq!(report.completed[0].1.content, "done");
    assert_eq!(calls.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn nonblocking_ask_user_completes_and_admits_one_late_answer() {
    use tools::ask_user::Answer;
    for (interface, recipient) in [("cli", "local_tui"), ("web", "remote_tui"), ("web", "web")] {
        let (_dir, runner, calls, _) = setup("async_question").await;
        let id = SessionId::new(format!("{interface}:async-question"));
        let mut message = IncomingMessage::new(InterfaceId(interface.into()), id.as_str(), "hello");
        message.from_tui = recipient != "web";
        if interface == "cli" {
            message.tui_directory = Some("/tmp".into());
        }
        assert_eq!(
            runner.run(id.clone(), message, None).await.unwrap().content,
            "done"
        );
        assert_eq!(calls.load(Ordering::SeqCst), 2);
        let store = runner.sqlite_store().unwrap();
        assert!(store.unfinished_runs().await.unwrap().is_empty());
        let session = runner.load_session(id.clone()).await.unwrap();
        let question = store
            .async_questions(&session, recipient)
            .await
            .unwrap()
            .pop()
            .unwrap();
        let answer = Answer::Choice { index: 1 };
        assert!(
            runner
                .answer_async_question(
                    &SessionId::new("wrong"),
                    session.id(),
                    question.id,
                    recipient,
                    answer.clone()
                )
                .await
                .unwrap()
                .is_none()
        );
        assert!(
            runner
                .answer_async_question(
                    &id,
                    session.id(),
                    question.id,
                    "wrong-recipient",
                    answer.clone()
                )
                .await
                .unwrap()
                .is_none()
        );
        let (a, b) = tokio::join!(
            runner.answer_async_question(&id, session.id(), question.id, recipient, answer.clone()),
            runner.answer_async_question(&id, session.id(), question.id, recipient, answer.clone())
        );
        assert_ne!(a.unwrap().is_some(), b.unwrap().is_some());
        let next = runner.next_input(&id).await.unwrap().unwrap();
        assert_eq!(next.request_id, question.id.to_string());
        assert_eq!(
            runner.run(id.clone(), next, None).await.unwrap().content,
            "done"
        );
        assert_eq!(calls.load(Ordering::SeqCst), 3);
        assert!(runner.next_input(&id).await.unwrap().is_none());
        assert!(
            store
                .async_questions(&session, recipient)
                .await
                .unwrap()
                .is_empty()
        );
    }
}

#[tokio::test]
async fn stop_invalidates_questions_from_completed_turns() {
    let (_dir, runner, _, _) = setup("async_question").await;
    let conversation = SessionId::new("web:stopped-question");
    let input = |text| IncomingMessage::new(InterfaceId("web".into()), "stopped-question", text);
    runner
        .run(conversation.clone(), input("hello"), None)
        .await
        .unwrap();
    let session = runner.load_session(conversation.clone()).await.unwrap();
    let store = runner.sqlite_store().unwrap();
    let question = store
        .async_questions(&session, "web")
        .await
        .unwrap()
        .pop()
        .unwrap();

    runner
        .apply_control(&conversation, &input("/stop"))
        .await
        .unwrap();
    let answer = runner
        .answer_async_question(
            &conversation,
            session.id(),
            question.id,
            "web",
            tools::ask_user::Answer::Choice { index: 0 },
        )
        .await
        .unwrap();
    assert!(
        answer.is_none(),
        "a stopped question must not admit an answer"
    );
    assert!(
        store
            .async_questions(&session, "web")
            .await
            .unwrap()
            .is_empty()
    );
}

#[tokio::test]
async fn nonblocking_ask_user_steers_an_active_run() {
    use tools::ask_user::Answer;
    let (_dir, runner, calls, _) = setup("async_question_active").await;
    let id = SessionId::new("web:async-active");
    let message = IncomingMessage::new(InterfaceId("web".into()), "async-active", "hello");
    let submit_answer = async {
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            loop {
                let session = runner.load_session(id.clone()).await.unwrap();
                let questions = runner
                    .sqlite_store()
                    .unwrap()
                    .async_questions(&session, "web")
                    .await
                    .unwrap();
                if let Some(question) = questions.first() {
                    runner
                        .answer_async_question(
                            &id,
                            session.id(),
                            question.id,
                            "web",
                            Answer::Choice { index: 1 },
                        )
                        .await
                        .unwrap()
                        .unwrap();
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
    };
    let (result, ()) = tokio::join!(runner.run(id.clone(), message, None), submit_answer);
    assert_eq!(result.unwrap().content, "done");
    assert!((2..=3).contains(&calls.load(Ordering::SeqCst)));
    assert!(runner.next_input(&id).await.unwrap().is_none());
}

#[tokio::test]
async fn ask_user_checkpoint_accepts_only_one_matching_answer() {
    use super::{
        run_state::{Checkpoint, RunPhase},
        tools::ask_user::{Answer, PendingQuestion, Question},
    };
    use serde_json::json;
    let dir = tempfile::tempdir().unwrap();
    let store = SqliteSessionStore::open_async(dir.path().into())
        .await
        .unwrap();
    let id = SessionId::new("test:question");
    let mut session = session::Session::new(id.clone());
    let mut cp = Checkpoint::new(&store, &id, &session);
    let args = json!({"question":"Choose", "options":["Web","TUI"]});
    let call = ToolCall {
        name: "ask_user".into(),
        call_id: "question-call".into(),
        arguments: args.clone(),
    };
    session.push(Message::ToolCall(call.clone()));
    cp.record.pending_calls.push(call);
    let question = PendingQuestion {
        telegram_message_id: None,
        id: uuid::Uuid::new_v4(),
        call_id: "question-call".into(),
        generation: session.generation().to_owned(),
        recipient: "test:recipient".into(),
        question: Question::parse(args).unwrap(),
    };
    cp.save(
        &session,
        RunPhase::AwaitingAnswer {
            question: Box::new(question.clone()),
        },
        None,
    )
    .await
    .unwrap();
    let run_id = cp.record.id.clone();
    assert!(!cp.prepare_recovery(&session, 3).await.unwrap());
    assert!(matches!(cp.record.phase, RunPhase::AwaitingAnswer { .. }));
    drop(cp);
    let store = SqliteSessionStore::open_async(dir.path().into())
        .await
        .unwrap();
    assert!(
        !store
            .answer_question(
                &run_id,
                &id,
                question.id,
                "other",
                Answer::Choice { index: 0 }
            )
            .await
            .unwrap()
    );
    assert!(
        !store
            .answer_question(
                &run_id,
                &SessionId::new("test:other-dialogue"),
                question.id,
                "test:recipient",
                Answer::Choice { index: 0 }
            )
            .await
            .unwrap()
    );
    assert!(
        !store
            .answer_question(
                &run_id,
                &id,
                uuid::Uuid::new_v4(),
                "test:recipient",
                Answer::Choice { index: 0 }
            )
            .await
            .unwrap()
    );
    assert!(
        store
            .answer_question(
                &run_id,
                &id,
                question.id,
                "test:recipient",
                Answer::Choice { index: 1 }
            )
            .await
            .unwrap()
    );
    assert!(
        !store
            .answer_question(
                &run_id,
                &id,
                question.id,
                "test:recipient",
                Answer::Choice { index: 0 }
            )
            .await
            .unwrap()
    );
    let (run, history) = store.load_run(&run_id).await.unwrap().unwrap();
    assert!(matches!(run.phase, RunPhase::NeedModel));
    assert!(!run.attempt_active);
    assert!(run.pending_calls.is_empty());
    assert!(
        matches!(history.messages(), [Message::ToolCall(_), Message::ToolResult(result)] if result.content.output == json!({"kind":"choice","index":1,"text":"TUI"}))
    );
}

fn read(db: &PathBuf, table: &str) -> Vec<serde_json::Value> {
    let db = rusqlite::Connection::open(db).unwrap();
    let mut stmt = db.prepare(&format!("SELECT payload FROM {table}")).unwrap();
    stmt.query_map([], |row| row.get::<_, Vec<u8>>(0))
        .unwrap()
        .map(|r| serde_json::from_slice(&r.unwrap()).unwrap())
        .collect()
}
struct Model {
    db: PathBuf,
    check: &'static str,
    calls: Arc<AtomicUsize>,
}
#[async_trait::async_trait]
impl llm::LlmProvider<llm::Kodrik> for Model {
    async fn generate(
        &self,
        context: &LlmContext<'_>,
        tools: &[&dyn Tool],
        _: Option<&mpsc::Sender<AgentEvent>>,
    ) -> anyhow::Result<(Vec<Message>, Option<u64>)> {
        let n = self.calls.fetch_add(1, Ordering::SeqCst);
        if self.check.starts_with("async_question") {
            match n {
                0 => {
                    return Ok((
                        vec![Message::ToolCall(ToolCall {
                            call_id: "async-1".into(),
                            name: "ask_user".into(),
                            arguments: serde_json::json!({"question":"Choose", "options":["Web","TUI"]}),
                        })],
                        None,
                    ));
                }
                1 => {
                    if self.check == "async_question_active"
                        && !matches!(context.messages.last(), Some(Message::User(_)))
                    {
                        tokio::time::timeout(std::time::Duration::from_secs(5), async {
                            while read(&self.db, "submissions").len() < 2 {
                                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
                            }
                        })
                        .await
                        .unwrap();
                    }
                    assert!(
                        matches!(context.messages.last(), Some(Message::ToolResult(r)) if r.content.output["status"] == "pending")
                            || (self.check == "async_question_active"
                                && matches!(context.messages.last(), Some(Message::User(m)) if m.content.contains(r#""text":"TUI""#)))
                    );
                }
                2 => assert!(
                    matches!(context.messages.last(), Some(Message::User(m)) if m.content.contains(r#""text":"TUI""#))
                ),
                _ => panic!("unexpected model call"),
            }
        }
        if self.check == "ask_user" {
            if n == 0 {
                assert!(tools.iter().any(|tool| tool.name() == "ask_user"));
                return Ok((
                    vec![Message::ToolCall(ToolCall {
                        call_id: "question-1".into(),
                        name: "ask_user".into(),
                        arguments: serde_json::json!({"question":"Choose", "options":["Web","TUI"]}),
                    })],
                    None,
                ));
            }
            assert!(
                matches!(context.messages.last(), Some(Message::ToolResult(r)) if r.content.output == serde_json::json!({"kind":"text","text":"my target"}))
            );
        }
        if self.check == "input" {
            let sessions = read(&self.db, "sessions");
            assert_eq!(sessions.len(), 1, "input must be committed before model");
            assert_eq!(sessions[0]["messages"][0]["User"]["content"], "hello");
            assert_eq!(read(&self.db, "runs")[0]["phase"], "NeedModel");
        }
        if self.check == "result" && n == 1 {
            let executions = read(&self.db, "tool_executions");
            assert_eq!(
                executions.len(),
                1,
                "result must be committed before next model"
            );
            assert_eq!(executions[0]["result"]["output"]["ok"], true);
            let sessions = read(&self.db, "sessions");
            assert!(
                sessions[0]["messages"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|m| m["ToolResult"]["output"]["ok"] == true)
            );
            assert!(matches!(
                context.messages.last(),
                Some(Message::ToolResult(_))
            ));
        }
        if self.check == "audit_start" || self.check == "audit_final" {
            break_journal(&self.db);
        }
        if n == 0 && self.check != "input" && self.check != "audit_final" {
            let mut calls = vec![Message::ToolCall(ToolCall {
                call_id: "call-1".into(),
                name: "effect".into(),
                arguments: serde_json::json!({"value":42}),
            })];
            if self.check == "multi" {
                calls.push(Message::ToolCall(ToolCall {
                    call_id: "call-2".into(),
                    name: "effect".into(),
                    arguments: serde_json::json!({"value":43}),
                }));
            }
            Ok((calls, None))
        } else {
            Ok((
                vec![Message::Assistant(AssistantMessage {
                    phase: None,
                    content: "done".into(),
                })],
                None,
            ))
        }
    }
}
struct Effect {
    db: PathBuf,
    check: bool,
    safe: bool,
    break_audit: bool,
    calls: Arc<AtomicUsize>,
}
#[async_trait::async_trait]
impl Tool for Effect {
    fn replay_policy(&self) -> tools::ReplayPolicy {
        if self.safe {
            tools::ReplayPolicy::Safe
        } else {
            tools::ReplayPolicy::Never
        }
    }
    fn name(&self) -> String {
        "effect".into()
    }
    fn description(&self) -> String {
        "test effect".into()
    }
    fn parameters(&self) -> serde_json::Value {
        serde_json::json!({"type":"object"})
    }
    async fn execute(&self, args: serde_json::Value) -> anyhow::Result<ToolOutput> {
        if self.check {
            let runs = read(&self.db, "runs");
            assert_eq!(runs.len(), 1, "intent must be committed before effect");
            assert_eq!(runs[0]["phase"]["ExecutingTool"]["call_id"], "call-1");
            let executions = read(&self.db, "tool_executions");
            assert_eq!(executions[0]["call"]["arguments"], args);
            assert_eq!(executions[0]["replay"], "Never");
        }
        if self.break_audit {
            break_journal(&self.db);
        }
        self.calls.fetch_add(1, Ordering::SeqCst);
        Ok(serde_json::json!({"ok":true}).into())
    }
}
async fn setup(
    check: &'static str,
) -> (
    tempfile::TempDir,
    AgentRunner,
    Arc<AtomicUsize>,
    Arc<AtomicUsize>,
) {
    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(
        SqliteSessionStore::open_async(dir.path().to_owned())
            .await
            .unwrap(),
    );
    let db = dir.path().join("state.sqlite3");
    let models = Arc::new(AtomicUsize::new(0));
    let effects = Arc::new(AtomicUsize::new(0));
    let agent = Agent::new(
        Arc::new(Model {
            db: db.clone(),
            check,
            calls: models.clone(),
        }),
        ToolRegistry::default().register(Arc::new(Effect {
            db,
            check: check == "intent",
            safe: check == "safe",
            break_audit: check == "audit_finish",
            calls: effects.clone(),
        })),
        ContextBuilder::new("test"),
    );
    let agent = if check.starts_with("audit") {
        agent.with_journal(crate::audit::Journal::new(dir.path().join("actions")))
    } else {
        agent
    };
    (
        dir,
        AgentRunner::new(Arc::new(agent), store),
        models,
        effects,
    )
}
async fn run(runner: &AgentRunner) -> anyhow::Result<AssistantMessage> {
    runner
        .run(
            SessionId::new("test:chat"),
            IncomingMessage::new(InterfaceId("test".into()), "chat", "hello"),
            None,
        )
        .await
}
#[tokio::test]
async fn durable_input_saved_before_model() {
    let (_dir, r, _, _) = setup("input").await;
    run(&r).await.unwrap();
}
#[tokio::test]
async fn durable_intent_saved_before_tool() {
    let (_dir, r, _, e) = setup("intent").await;
    run(&r).await.unwrap();
    assert_eq!(e.load(Ordering::SeqCst), 1);
}
#[tokio::test]
async fn durable_result_saved_before_next_model() {
    let (_dir, r, _, _) = setup("result").await;
    run(&r).await.unwrap();
}
#[tokio::test]
async fn durable_commit_failure_stops_effects() {
    let (dir, r, m, e) = setup("failure").await;
    let db = rusqlite::Connection::open(dir.path().join("state.sqlite3")).unwrap();
    db.execute_batch(
        "CREATE TRIGGER fail_run BEFORE INSERT ON runs BEGIN SELECT RAISE(FAIL,'disk full'); END;",
    )
    .unwrap();
    assert!(run(&r).await.is_err());
    assert_eq!(m.load(Ordering::SeqCst), 0);
    assert_eq!(e.load(Ordering::SeqCst), 0);
    assert!(read(&dir.path().join("state.sqlite3"), "sessions").is_empty());
}

#[tokio::test]
async fn durable_failed_boundaries_never_advance_effects_or_publish_completion() {
    for (table, condition, models, effects, phase) in [
        ("tool_executions", "1", 1, 0, "NeedTool"),
        (
            "tool_executions",
            "json_extract(CAST(NEW.payload AS TEXT),'$.result') IS NOT NULL",
            1,
            1,
            "ExecutingTool",
        ),
        ("runs", "NEW.terminal=1", 2, 1, "NeedModel"),
    ] {
        let (dir, r, m, e) = setup("failure").await;
        let path = dir.path().join("state.sqlite3");
        let db = rusqlite::Connection::open(&path).unwrap();
        db.execute_batch(&format!("CREATE TRIGGER fail_boundary BEFORE INSERT ON {table} WHEN {condition} BEGIN SELECT RAISE(FAIL,'disk full'); END;")).unwrap();
        let (tx, mut rx) = mpsc::channel(32);
        assert!(
            r.run(
                SessionId::new("test:chat"),
                IncomingMessage::new(InterfaceId("test".into()), "chat", "hello"),
                Some(tx)
            )
            .await
            .is_err()
        );
        assert_eq!(m.load(Ordering::SeqCst), models);
        assert_eq!(e.load(Ordering::SeqCst), effects);
        let saved = read(&path, "runs");
        assert!(saved[0]["phase"] == phase || saved[0]["phase"].get(phase).is_some());
        assert!(
            !read(&path, "sessions")[0]["messages"]
                .as_array()
                .unwrap()
                .iter()
                .any(|m| m["Assistant"]["content"] == "done")
        );
        while let Some(event) = rx.recv().await {
            assert!(!matches!(event, AgentEvent::Message(_)));
        }
    }
}

#[tokio::test]
async fn durable_multiple_calls_preserve_order_and_duplicate_results_are_rejected() {
    use super::run_state::{RunRecord, ToolExecution};
    use super::session::Session;
    let (dir, r, m, e) = setup("multi").await;
    let path = dir.path().join("state.sqlite3");
    let db = rusqlite::Connection::open(&path).unwrap();
    db.execute_batch("CREATE TRIGGER stop_second BEFORE INSERT ON tool_executions WHEN NEW.call_id='call-2' BEGIN SELECT RAISE(FAIL,'crash boundary'); END;").unwrap();
    assert!(run(&r).await.is_err());
    assert_eq!(m.load(Ordering::SeqCst), 1);
    assert_eq!(e.load(Ordering::SeqCst), 1);
    let mut record: RunRecord = serde_json::from_value(read(&path, "runs").remove(0)).unwrap();
    assert_eq!(record.pending_calls[0].call_id, "call-2");
    let mut session: Session = serde_json::from_value(read(&path, "sessions").remove(0)).unwrap();
    assert!(matches!(&session.messages()[3],Message::ToolResult(r) if r.call_id=="call-1"));
    let execution: ToolExecution =
        serde_json::from_value(read(&path, "tool_executions").remove(0)).unwrap();
    let store = SqliteSessionStore::open_async(dir.path().to_owned())
        .await
        .unwrap();
    store
        .commit_step(record.revision - 1, &session, &record, Some(&execution))
        .await
        .unwrap();
    assert_eq!(
        read(&path, "sessions")[0]["messages"]
            .as_array()
            .unwrap()
            .len(),
        4
    );
    let old = record.revision;
    record.revision += 1;
    session.push(session.messages()[3].clone());
    assert!(
        store
            .commit_step(old, &session, &record, Some(&execution))
            .await
            .is_err()
    );
    assert_eq!(
        read(&path, "sessions")[0]["messages"]
            .as_array()
            .unwrap()
            .len(),
        4
    );
}

#[tokio::test]
async fn recovery_dispatches_only_the_remaining_call() {
    let (dir, runner, models, effects) = setup("multi").await;
    let path = dir.path().join("state.sqlite3");
    let db = rusqlite::Connection::open(&path).unwrap();
    db.execute_batch("CREATE TRIGGER stop_second BEFORE INSERT ON tool_executions WHEN NEW.call_id='call-2' BEGIN SELECT RAISE(FAIL,'crash boundary'); END;").unwrap();
    assert!(run(&runner).await.is_err());
    assert_eq!(effects.load(Ordering::SeqCst), 1);
    db.execute_batch("DROP TRIGGER stop_second").unwrap();
    let report = runner
        .recover(super::recovery::RecoveryTarget::Conversation(
            SessionId::new("test:chat"),
        ))
        .await
        .unwrap();
    assert_eq!(report.completed.len(), 1, "{:?}", report.blocked);
    assert_eq!(report.completed[0].1.content, "done");
    assert_eq!(models.load(Ordering::SeqCst), 2);
    assert_eq!(effects.load(Ordering::SeqCst), 2);
    let sessions = read(&path, "sessions");
    assert_eq!(
        sessions[0]["messages"][4]["ToolResult"]["call_id"],
        "call-2"
    );
}

#[tokio::test]
async fn durable_read_policy_is_saved_in_intent() {
    let (dir, r, _, _) = setup("safe").await;
    run(&r).await.unwrap();
    assert_eq!(
        read(&dir.path().join("state.sqlite3"), "tool_executions")[0]["replay"],
        "Safe"
    );
}

fn break_journal(db: &std::path::Path) {
    let file = db
        .parent()
        .unwrap()
        .join("actions")
        .join(format!("{}.jsonl", chrono::Utc::now().format("%Y-%m-%d")));
    std::fs::rename(&file, file.with_extension("saved")).unwrap();
    std::fs::create_dir(file).unwrap();
}
#[tokio::test]
async fn durable_audit_failure_preserves_known_outcome_and_blocks_next_action() {
    for (check, count) in [("audit_start", 0), ("audit_finish", 1)] {
        let (dir, r, m, e) = setup(check).await;
        assert!(run(&r).await.is_err());
        assert_eq!(m.load(Ordering::SeqCst), 1);
        assert_eq!(e.load(Ordering::SeqCst), count);
        let path = dir.path().join("state.sqlite3");
        let result = read(&path, "tool_executions").remove(0);
        assert_eq!(result["result"].is_null(), count == 0);
        if count == 1 {
            assert_eq!(result["result"]["output"]["ok"], true);
        }
        assert!(read(&path, "runs")[0]["phase"].get("Failed").is_some());
    }
}
#[tokio::test]
async fn durable_audit_records_correlate_with_saved_run() {
    let (dir, r, _, _) = setup("audit_ok").await;
    run(&r).await.unwrap();
    let id = read(&dir.path().join("state.sqlite3"), "runs")[0]["id"].clone();
    let file = dir
        .path()
        .join("actions")
        .join(format!("{}.jsonl", chrono::Utc::now().format("%Y-%m-%d")));
    for line in std::fs::read_to_string(file).unwrap().lines() {
        let row: serde_json::Value = serde_json::from_str(line).unwrap();
        assert_eq!(row["run_id"], id);
    }
}
#[test]
fn durable_known_readers_opt_into_safe_replay() {
    use tools::*;
    let dir = tempfile::tempdir().unwrap();
    let readers: Vec<Box<dyn Tool>> = vec![
        Box::new(SessionSearchTool::new(dir.path().to_owned())),
        Box::new(EncyclopediaTool),
        Box::new(ViewImageTool),
    ];
    for tool in readers {
        assert_eq!(tool.replay_policy(), ReplayPolicy::Safe, "{}", tool.name());
    }
    assert_eq!(ExecCommandTool.replay_policy(), ReplayPolicy::Never);
}

#[tokio::test]
async fn durable_completed_session_can_be_deleted_but_live_run_cannot() {
    use session::SessionStore;
    let (dir, r, _, _) = setup("input").await;
    run(&r).await.unwrap();
    let store = SqliteSessionStore::open_async(dir.path().to_owned())
        .await
        .unwrap();
    store.delete(&SessionId::new("test:chat")).await.unwrap();
    assert!(
        store
            .load(&SessionId::new("test:chat"))
            .await
            .unwrap()
            .is_none()
    );
    assert!(read(&dir.path().join("state.sqlite3"), "runs").is_empty());

    let (dir, r, _, _) = setup("failure").await;
    let path = dir.path().join("state.sqlite3");
    let db = rusqlite::Connection::open(&path).unwrap();
    db.execute_batch("CREATE TRIGGER stop_intent BEFORE INSERT ON tool_executions BEGIN SELECT RAISE(FAIL,'stop'); END;").unwrap();
    assert!(run(&r).await.is_err());
    let store = SqliteSessionStore::open_async(dir.path().to_owned())
        .await
        .unwrap();
    assert!(store.delete(&SessionId::new("test:chat")).await.is_err());
    assert_eq!(read(&path, "runs").len(), 1);
}

#[tokio::test]
async fn durable_final_audit_failure_does_not_claim_completed_run() {
    let (dir, r, _, _) = setup("audit_final").await;
    assert!(run(&r).await.is_err());
    let path = dir.path().join("state.sqlite3");
    assert!(read(&path, "runs")[0]["phase"].get("Failed").is_some());
    assert_eq!(
        read(&path, "sessions")[0]["messages"][1]["Assistant"]["content"],
        "done"
    );
}

struct CompactionCheck {
    db: PathBuf,
    calls: Arc<AtomicUsize>,
}
#[async_trait::async_trait]
impl llm::LlmProvider<llm::Kodrik> for CompactionCheck {
    async fn generate(
        &self,
        _: &LlmContext<'_>,
        _: &[&dyn Tool],
        _: Option<&mpsc::Sender<AgentEvent>>,
    ) -> anyhow::Result<(Vec<Message>, Option<u64>)> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        assert!(
            read(&self.db, "sessions")[0]["messages"]
                .as_array()
                .unwrap()
                .iter()
                .any(|m| m["User"]["content"] == "steer"),
            "steering must be durable before compaction model call"
        );
        Ok((
            vec![Message::Assistant(AssistantMessage {
                phase: None,
                content: "short summary".into(),
            })],
            None,
        ))
    }
}
#[tokio::test]
async fn durable_steering_saved_before_compaction_model_request() {
    use session::{Session, SessionStore};
    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(
        SqliteSessionStore::open_async(dir.path().to_owned())
            .await
            .unwrap(),
    );
    let mut session = Session::new(SessionId::new("test:chat"));
    for _ in 0..10 {
        session.push(Message::User(UserMessage {
            browser_client_id: None,
            browser_context: None,
            content: "history ".repeat(1500),
            images: vec![],
            files: vec![],
        }));
    }
    session.input_tokens = Some(9000);
    store.save(&session).await.unwrap();
    let calls = Arc::new(AtomicUsize::new(0));
    let provider = Arc::new(CompactionCheck {
        db: dir.path().join("state.sqlite3"),
        calls: calls.clone(),
    });
    let agent = Agent::new(
        provider.clone(),
        ToolRegistry::default(),
        ContextBuilder::new("test"),
    )
    .with_compaction(provider, 8000);
    let r = AgentRunner::new(Arc::new(agent), store);
    let (tx, mut rx) = mpsc::unbounded_channel();
    tx.send(UserMessage {
        browser_client_id: None,
        browser_context: None,
        content: "steer".into(),
        images: vec![],
        files: vec![],
    })
    .unwrap();
    r.run_with_cancel(
        SessionId::new("test:chat"),
        IncomingMessage::new(InterfaceId("test".into()), "chat", "hello"),
        None,
        None,
        Some(&mut rx),
    )
    .await
    .unwrap();
    assert!(calls.load(Ordering::SeqCst) > 1);
}

#[tokio::test]
async fn durable_preflight_cancel_cannot_overwrite_an_existing_live_run() {
    let (dir, runner, _, effects) = setup("failure").await;
    let path = dir.path().join("state.sqlite3");
    let db = rusqlite::Connection::open(&path).unwrap();
    db.execute_batch("CREATE TRIGGER stop_result BEFORE INSERT ON tool_executions WHEN json_extract(CAST(NEW.payload AS TEXT),'$.result') IS NOT NULL BEGIN SELECT RAISE(FAIL,'disk full'); END;").unwrap();
    assert!(run(&runner).await.is_err());
    assert_eq!(effects.load(Ordering::SeqCst), 1);
    let before = read(&path, "sessions");
    let runs_before = read(&path, "runs");
    let tools_before = read(&path, "tool_executions");
    let (cancel, cancelled) = tokio::sync::oneshot::channel();
    cancel.send(()).unwrap();
    assert!(
        runner
            .run_with_cancel(
                SessionId::new("test:chat"),
                IncomingMessage::new(InterfaceId("test".into()), "chat", "another input"),
                None,
                Some(cancelled),
                None
            )
            .await
            .is_err()
    );
    assert_eq!(
        read(&path, "sessions"),
        before,
        "early cancellation must not overwrite the previous live run"
    );
    assert_eq!(read(&path, "runs"), runs_before);
    assert_eq!(read(&path, "tool_executions"), tools_before);
}

#[tokio::test]
async fn durable_another_conversation_cannot_overwrite_a_live_session() {
    use session::SessionStore;
    let (dir, runner, models, _) = setup("failure").await;
    let path = dir.path().join("state.sqlite3");
    let db = rusqlite::Connection::open(&path).unwrap();
    db.execute_batch("CREATE TRIGGER stop_result BEFORE INSERT ON tool_executions WHEN json_extract(CAST(NEW.payload AS TEXT),'$.result') IS NOT NULL BEGIN SELECT RAISE(FAIL,'disk full'); END;").unwrap();
    assert!(run(&runner).await.is_err());
    let before = read(&path, "sessions");
    let runs_before = read(&path, "runs");
    let tools_before = read(&path, "tool_executions");
    let store = SqliteSessionStore::open_async(dir.path().to_owned())
        .await
        .unwrap();
    store
        .select(
            &SessionId::new("another:chat"),
            &SessionId::new("test:chat"),
        )
        .await
        .unwrap();
    assert!(
        runner
            .run(
                SessionId::new("another:chat"),
                IncomingMessage::new(InterfaceId("another".into()), "chat", "another input"),
                None
            )
            .await
            .is_err()
    );
    assert_eq!(models.load(Ordering::SeqCst), 1);
    assert_eq!(read(&path, "sessions"), before);
    assert_eq!(read(&path, "runs"), runs_before);
    assert_eq!(read(&path, "tool_executions"), tools_before);
}
