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
        json!({"request_id":Uuid::new_v4(),"text":"Task: recovery"}),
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
async fn horizon_stale_telegram_reply_after_web_answer_cannot_resume_another_thread() {
    use crate::agent::tools::ask_user::Answer;

    let root = tempfile::tempdir().unwrap();
    let f = Fixture::configured(Some(root.path()), "127.0.0.1:0").await;
    let (a, first) = start(&f).await;
    let (b, second) = start(&f).await;
    f.request(Method::PUT, "horizon/telegram")
        .json(&json!({"enabled":true}))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();

    for (thread, session, message) in [(&a, &first, 101), (&b, &second, 102)] {
        post(
            &f,
            "horizon/messages",
            json!({"thread":thread,"request_id":Uuid::new_v4(),"text":"post an async question"}),
        )
        .await;
        f.idle(session).await;
        assert!(
            f.owner
                .publish_horizon(|_| async { Ok(message) })
                .await
                .unwrap()
        );
    }
    let before = feed(&f).await;
    let questions = before["questions"].as_array().unwrap();
    assert_eq!(questions.len(), 2);
    let id = |thread: &str| {
        questions.iter().find(|q| q["thread_id"] == thread).unwrap()["id"]
            .as_str()
            .unwrap()
            .parse::<Uuid>()
            .unwrap()
    };
    let (old, live) = (id(&a), id(&b));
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
    for thread in [a, b] {
        assert_eq!(
            after["events"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|e| e["thread_id"] == thread && e["body"] == "Answer received: South")
                .count(),
            1,
            "{after}"
        );
    }
}
