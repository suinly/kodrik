use crate::web::chat_tests::Fixture;
use reqwest::Method;
use serde_json::{Value, json};
use std::time::Duration;
use uuid::Uuid;

async fn post(f: &Fixture, path: &str, data: Value) -> Value {
    f.request(Method::POST, path)
        .json(&data)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap()
}

async fn start(f: &Fixture) -> (String, String) {
    post(f, "horizon", json!({})).await;
    let task = post(
        f,
        "horizon/messages",
        json!({"request_id":Uuid::new_v4(),"text":"Task: recovery","new_thread":true}),
    )
    .await;
    let session = task["session_id"].as_str().unwrap();
    f.idle(session).await;
    (task["thread_id"].as_str().unwrap().into(), session.into())
}

async fn feed(f: &Fixture) -> Value {
    f.request(Method::GET, "horizon/feed")
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json::<Value>()
        .await
        .unwrap()
}

async fn active(f: &Fixture) -> Value {
    feed(f).await["active_runs"].clone()
}

async fn wait_run(f: &Fixture, thread: &str) -> String {
    post(
        f,
        "horizon/messages",
        json!({"thread":thread,"request_id":Uuid::new_v4(),"text":"wait"}),
    )
    .await;
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let runs = active(f).await;
            if let Some(item) = runs
                .as_array()
                .unwrap()
                .iter()
                .find(|r| r["thread_id"] == thread)
            {
                assert_eq!(item["title"], "Task: recovery");
                return item["run_id"].as_str().unwrap().into();
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap()
}

async fn stop(f: &Fixture, thread: &str, run: &str) -> u16 {
    f.request(
        Method::POST,
        &format!("horizon/threads/{thread}/runs/{run}/stop"),
    )
    .send()
    .await
    .unwrap()
    .status()
    .as_u16()
}

#[tokio::test]
async fn horizon_control_stop_is_exact_and_single_use() {
    let f = Fixture::configured(None, "127.0.0.1:0").await;
    let (a, session) = start(&f).await;
    let (b, other) = start(&f).await;
    let first = wait_run(&f, &a).await;
    let parallel = wait_run(&f, &b).await;
    assert_eq!(stop(&f, &b, &first).await, 409);
    let (x, y) = tokio::join!(stop(&f, &a, &first), stop(&f, &a, &first));
    assert!(matches!((x, y), (202, 409) | (409, 202)), "{x}, {y}");
    f.idle(&session).await;
    let next = wait_run(&f, &a).await;
    assert_ne!(first, next);
    assert_eq!(stop(&f, &a, &first).await, 409);
    assert_eq!(active(&f).await.as_array().unwrap().len(), 2);
    assert_eq!(stop(&f, &a, &next).await, 202);
    assert_eq!(stop(&f, &b, &parallel).await, 202);
    f.idle(&session).await;
    f.idle(&other).await;
    assert_eq!(active(&f).await, json!([]));
}

#[test]
fn horizon_control_recovers_same_active_run_after_restart() {
    let root = tempfile::tempdir().unwrap();
    let open = || Fixture::configured(Some(root.path()), "127.0.0.1:0");
    let runtime = || {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
    };
    let store = crate::agent::session::SqliteSessionStore::open(root.path().join("owner-sessions"))
        .unwrap();
    let attempted = |id: String, n| {
        let store = store.clone();
        async move {
            tokio::time::timeout(Duration::from_secs(5), async {
                while store.load_run(&id).await.unwrap().unwrap().0.model_attempts < n {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            })
            .await
            .unwrap();
        }
    };
    // Drop the worker runtime, not just the HTTP observer, mid-model-call.
    let (thread, session, run) = runtime().block_on(async {
        let f = open().await;
        let (thread, session) = start(&f).await;
        let run = wait_run(&f, &thread).await;
        attempted(run.clone(), 1).await;
        (thread, session, run)
    });
    runtime().block_on(async {
        let f = open().await;
        attempted(run.clone(), 2).await;
        assert_eq!(
            active(&f).await,
            json!([{"session_id":session,"thread_id":thread,"run_id":run,"title":"Task: recovery"}])
        );
        assert_eq!(stop(&f, &thread, &run).await, 202);
        f.idle(&session).await;
        assert!(matches!(
            store.load_run(&run).await.unwrap().unwrap().0.phase,
            crate::agent::run_state::RunPhase::Cancelled
        ));
        assert_eq!(active(&f).await, json!([]));
    });
}

#[tokio::test]
async fn horizon_stale_telegram_reply_after_web_answer_cannot_resume_another_question() {
    use crate::agent::tools::ask_user::Answer;

    let root = tempfile::tempdir().unwrap();
    let f = Fixture::configured(Some(root.path()), "127.0.0.1:0").await;
    post(&f, "horizon", json!({})).await;
    let mut msg = crate::gateway::IncomingMessage::new(
        crate::gateway::InterfaceId("telegram:main".into()),
        "42",
        "post an async question",
    );
    msg.telegram_sender_id = Some(42);
    let mut ids = vec![];
    for message in [101, 102] {
        msg.request_id = Uuid::new_v4().to_string();
        let session = f.owner.telegram_input(&msg).await.unwrap().unwrap();
        f.idle(&session).await;
        assert!(
            f.owner
                .publish_horizon(|q| {
                    ids.push(q.id);
                    async move { Ok(message) }
                })
                .await
                .unwrap()
        );
    }
    let first = f.owner.telegram_input(&msg).await.unwrap().unwrap();
    let second = first.clone();
    let before = feed(&f).await;
    let questions = before["questions"].as_array().unwrap();
    assert_eq!(questions.len(), 2);
    let (old, live) = (ids[0], ids[1]);
    post(
        &f,
        &format!("horizon/questions/{old}"),
        json!({"kind":"choice","index":1}),
    )
    .await;
    f.idle(&first).await;

    let reply = |message, expected| {
        f.owner.answer_horizon(
            "telegram:main:42:42",
            message,
            expected,
            Answer::Choice { index: 1 },
        )
    };
    // Neither a plain reply nor a button may fall back to the remaining question.
    assert!(!reply(101, None).await.unwrap());
    assert!(!reply(101, Some(old)).await.unwrap());
    assert!(!reply(101, Some(live)).await.unwrap());
    assert!(reply(102, Some(live)).await.unwrap());
    f.idle(&second).await;

    let after = feed(&f).await;
    assert_eq!(after["questions"], json!([]));
    assert_eq!(
        after["events"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|e| e["body"] == "Answer received: South")
            .count(),
        2,
        "{after}"
    );
}

#[tokio::test]
async fn horizon_reserved_main() {
    let f = Fixture::configured(None, "127.0.0.1:0").await;
    let mut held = Vec::new();
    for _ in 0..3 {
        let (thread, session) = start(&f).await;
        let run = wait_run(&f, &thread).await;
        held.push((thread, session, run));
    }
    let queued = json!({"request_id":Uuid::new_v4(),"text":"queued task","new_thread":true});
    let fourth = post(&f, "horizon/messages", queued.clone()).await;
    let main = post(
        &f,
        "horizon/messages",
        json!({"request_id":Uuid::new_v4(),"text":"да"}),
    )
    .await;
    assert!(main["thread_id"].is_null());
    f.idle(main["session_id"].as_str().unwrap()).await;
    let page = feed(&f).await;
    let events = page["events"].as_array().unwrap();
    assert!(
        events.iter().any(|e| e["thread_id"].is_null()
            && e["kind"] == "assistant"
            && !e["body"].as_str().unwrap().is_empty()),
        "{page}"
    );
    assert!(
        !events
            .iter()
            .any(|e| e["thread_id"] == fourth["thread_id"] && e["kind"] == "outcome")
    );
    for (thread, _, run) in &held {
        assert!(
            page["active_runs"]
                .as_array()
                .unwrap()
                .iter()
                .any(|r| r["thread_id"] == *thread && r["run_id"] == *run)
        );
    }
    for (thread, session, run) in held {
        assert_eq!(stop(&f, &thread, &run).await, 202);
        f.idle(&session).await;
    }
    f.idle(fourth["session_id"].as_str().unwrap()).await;
    let replay = post(&f, "horizon/messages", queued).await;
    assert_eq!(replay["message_id"], fourth["message_id"]);
    assert_eq!(
        feed(&f).await["events"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|e| e["thread_id"] == fourth["thread_id"] && e["kind"] == "outcome")
            .count(),
        1
    );
}

#[derive(Clone, Copy)]
enum Channel {
    Web,
    Telegram,
}

impl Channel {
    async fn send(self, f: &Fixture, text: &str) -> String {
        match self {
            Self::Web => {
                let ack = post(
                    f,
                    "horizon/messages",
                    json!({"request_id":Uuid::new_v4(),"text":text}),
                )
                .await;
                ack["session_id"].as_str().unwrap().to_owned()
            }
            Self::Telegram => {
                use crate::gateway::{IncomingMessage, InterfaceId};
                let mut msg = IncomingMessage::new(InterfaceId("telegram:main".into()), "42", text);
                msg.telegram_sender_id = Some(42);
                f.owner.telegram_input(&msg).await.unwrap().unwrap()
            }
        }
    }
}

async fn assert_main_burst(first: Channel, second: Channel, initial: &str, expected: &[&str]) {
    let root = tempfile::tempdir().unwrap();
    let f = Fixture::configured(Some(root.path()), "127.0.0.1:0").await;
    post(&f, "horizon", json!({})).await;
    let session = first.send(&f, initial).await;
    tokio::time::timeout(Duration::from_secs(5), f.llm.silent_started.notified())
        .await
        .expect("first input did not reach FakeLlm");
    if initial == "burst:visible" {
        tokio::time::timeout(Duration::from_secs(5), async {
            while !f.sessions.with_connection(|db| Ok(db.query_row(
                "SELECT EXISTS(SELECT 1 FROM runs WHERE json_extract(live,'$.current.text')='burst:visible')", [], |r|r.get::<_,bool>(0))?)).await.unwrap() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        }).await.unwrap();
    }
    assert_eq!(second.send(&f, "burst:second").await, session);
    f.llm.silent_release.notify_one();
    f.idle(&session).await;

    let page = feed(&f).await;
    let events = page["events"].as_array().unwrap();
    let bodies = |kind: &str| {
        events
            .iter()
            .filter(|e| e["thread_id"].is_null() && e["kind"] == kind)
            .map(|e| e["body"].as_str().unwrap())
            .collect::<Vec<_>>()
    };
    assert_eq!(bodies("user"), [initial, "burst:second"], "{page}");
    assert_eq!(bodies("assistant"), expected, "{page}");
}

#[tokio::test]
async fn horizon_main_before_first_text_combines_web() {
    assert_main_burst(
        Channel::Web,
        Channel::Web,
        "burst:first",
        &["burst:first burst:second"],
    )
    .await;
}

#[tokio::test]
async fn horizon_main_before_first_text_combines_linked_telegram() {
    assert_main_burst(
        Channel::Telegram,
        Channel::Telegram,
        "burst:first",
        &["burst:first burst:second"],
    )
    .await;
}

#[tokio::test]
async fn horizon_main_before_first_text_keeps_channels_separate() {
    assert_main_burst(
        Channel::Web,
        Channel::Telegram,
        "burst:first",
        &["burst:first", "burst:second"],
    )
    .await;
}

#[tokio::test]
async fn horizon_main_after_first_text_keeps_both_answers() {
    assert_main_burst(
        Channel::Web,
        Channel::Web,
        "burst:visible",
        &["burst:visible", "burst:second"],
    )
    .await;
}
