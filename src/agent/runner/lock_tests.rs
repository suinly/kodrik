use super::conversations::Conversations;
use crate::agent::session::{Session, SessionId, SessionStore, SqliteSessionStore};
use std::sync::Arc;

#[tokio::test]
async fn bound_locks_chat_and_exact_session_until_drop() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let store = Arc::new(SqliteSessionStore::open_async(dir.path().into()).await?);
    let conversations = Conversations::new(store.clone());
    let conversation_id = SessionId::new("chat");
    let competitor = SessionId::new("other-chat");
    let active = SessionId::new("active");
    let bound = SessionId::new("bound");
    store.save(&Session::new(active.clone())).await?;
    store.save(&Session::new(bound.clone())).await?;
    store.select(&conversation_id, &active).await?;
    store.select(&competitor, &bound).await?;

    let _active_lock = store.execution_lock("session", active.as_str()).await?;
    let guard = conversations
        .bound(&conversation_id, bound.as_str())
        .await?;
    assert!(
        store
            .execution_lock("conversation", conversation_id.as_str())
            .await
            .is_err()
    );
    // A different chat bypasses the local chat mutex and competes only for `bound`.
    assert!(conversations.active(&competitor).await.is_err());

    drop(guard);
    let _chat = store
        .execution_lock("conversation", conversation_id.as_str())
        .await?;
    let _session = conversations.active(&competitor).await?;
    Ok(())
}
