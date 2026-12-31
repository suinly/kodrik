use super::{Session, SessionId, SessionStore, SqliteSessionStore};
use crate::agent::run_state::{Checkpoint, RunPhase};
use crate::web::chat_tests::Fixture;

async fn check_stop(
    session_id: &str,
    conversation: &str,
    recipient: &str,
    web_chat: bool,
    allowed: bool,
) {
    let root = tempfile::tempdir().unwrap();
    let f = Fixture::configured(Some(root.path()), "127.0.0.1:0").await;
    let store = SqliteSessionStore::open(root.path().join("owner-sessions")).unwrap();
    let session = Session::new(SessionId::new(session_id));
    let selector = SessionId::new(conversation);
    store.save(&session).await.unwrap();
    store.select(&selector, session.id()).await.unwrap();
    let mut cp = Checkpoint::new(&store, &selector, &session);
    cp.record.web_chat = web_chat;
    cp.record.question_recipient = Some(recipient.into());
    cp.save(&session, RunPhase::NeedModel, None).await.unwrap();
    let run = cp.record.id;
    let response = f
        .request(
            reqwest::Method::POST,
            &format!("sessions/{session_id}/runs/{run}/stop"),
        )
        .send()
        .await
        .unwrap();
    assert_eq!(
        response.status(),
        if allowed { 202 } else { 404 },
        "{conversation}"
    );
    let (saved, _) = store.load_run(&run).await.unwrap().unwrap();
    assert_eq!(saved.cancel_requested, allowed);
    if allowed {
        assert!(matches!(saved.phase, RunPhase::Cancelled));
    } else {
        assert!(matches!(saved.phase, RunPhase::NeedModel));
    }
}

#[tokio::test]
async fn rejects_cli_run() {
    check_stop("cli:main", "cli:main", "cli", false, false).await;
}

#[tokio::test]
async fn rejects_private_telegram_run() {
    check_stop(
        "telegram:main:42",
        "telegram:main:42",
        "telegram:main:42:42",
        false,
        false,
    )
    .await;
}

#[tokio::test]
async fn rejects_non_web_origin_even_on_web_selector() {
    let id = uuid::Uuid::new_v4().to_string();
    check_stop(&id, &id, "remote_tui", false, false).await;
}

#[tokio::test]
async fn allows_web_run_in_private_telegram_history() {
    check_stop(
        "telegram:main:42",
        "web:telegram:main:42",
        "web",
        true,
        true,
    )
    .await;
}

#[tokio::test]
async fn web_steering_does_not_transfer_remote_tui_run_ownership() {
    let id = uuid::Uuid::new_v4().to_string();
    check_stop(&id, &id, "remote_tui", true, false).await;
}
