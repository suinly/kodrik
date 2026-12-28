use agent_messages::Message;
use agent_protocol::{ToolCall, ToolResult};
use agent_session::{SessionId, SessionStore, interrupted_tool_results, valid_id};
use anyhow::Result;
use serde_json::json;

#[test]
fn ids_preserve_wire_format_and_check_storage_keys() {
    let id = SessionId::new("telegram:-123");
    assert_eq!(serde_json::to_value(&id).unwrap(), json!("telegram:-123"));
    assert_eq!(
        serde_json::from_value::<SessionId>(json!("telegram:-123")).unwrap(),
        id
    );
    valid_id(id.as_str()).unwrap();
    id.ensure_matches("telegram:-123").unwrap();
    assert!(id.ensure_matches("other").is_err());
    for invalid in ["", ".", "..", "a/b", "a\\b", "a\n", "\0"] {
        assert!(valid_id(invalid).is_err());
    }
}

#[test]
fn recovery_preserves_call_order_and_never_repeats_completed_results() {
    let mut history: Vec<Message<()>> = ["b", "done", "a"]
        .into_iter()
        .map(|id| {
            Message::ToolCall(ToolCall {
                call_id: id.into(),
                name: "tool".into(),
                arguments: json!({}),
            })
        })
        .collect();
    history.push(Message::ToolResult(ToolResult {
        call_id: "done".into(),
        content: json!({"ok": true}).into(),
    }));
    let results = interrupted_tool_results(&history);
    assert_eq!(
        results
            .iter()
            .map(|r| r.call_id.as_str())
            .collect::<Vec<_>>(),
        ["b", "a"]
    );
    assert_eq!(
        results[0].content.output,
        json!({"error":"Interrupted by user; tool outcome may be unknown"})
    );
    history.extend(results.into_iter().map(Message::ToolResult));
    assert!(interrupted_tool_results(&history).is_empty());
}

struct ReadOnly(SessionId);

#[async_trait::async_trait]
impl SessionStore<SessionId> for ReadOnly {
    async fn active_id(&self, conversation: &SessionId) -> Result<SessionId> {
        Ok(conversation.clone())
    }
    async fn new_session(&self, _: &SessionId) -> Result<SessionId> {
        anyhow::bail!("read-only")
    }
    async fn list(&self) -> Result<Vec<SessionId>> {
        Ok(vec![self.0.clone()])
    }
    async fn select(&self, _: &SessionId, _: &SessionId) -> Result<SessionId> {
        anyhow::bail!("read-only")
    }
    async fn load(&self, id: &SessionId) -> Result<Option<SessionId>> {
        Ok((id == &self.0).then(|| self.0.clone()))
    }
    async fn save(&self, _: &SessionId) -> Result<()> {
        anyhow::bail!("read-only")
    }
    async fn delete(&self, _: &SessionId) -> Result<()> {
        anyhow::bail!("read-only")
    }
}

#[tokio::test]
async fn dyn_store_needs_no_runtime_and_drafts_are_opt_in() -> Result<()> {
    let id = SessionId::new("cli:main");
    let store: &dyn SessionStore<SessionId> = &ReadOnly(id.clone());
    assert!(store.prepare_session(&id).await.is_err());
    assert_eq!(store.load(&id).await?, Some(id));
    Ok(())
}
