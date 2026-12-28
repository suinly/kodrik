//! Portable session identity, persistence and interrupted history recovery.
use std::collections::HashSet;

use agent_messages::Message;
use agent_protocol::ToolResult;
use anyhow::ensure;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Hash, Deserialize, Serialize)]
pub struct SessionId(pub String);

impl SessionId {
    pub fn new(id: impl Into<String>) -> Self {
        Self(id.into())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Reject a payload that belongs to a different storage key.
    pub fn ensure_matches(&self, key: &str) -> anyhow::Result<()> {
        ensure!(self.as_str() == key, "Session ID mismatch");
        Ok(())
    }
}

/// Check a storage key without changing the wire representation of legacy IDs.
pub fn valid_id(id: &str) -> anyhow::Result<()> {
    ensure!(
        !id.is_empty()
            && id != "."
            && id != ".."
            && !id.contains(['/', '\\'])
            && !id.chars().any(char::is_control),
        "Invalid session ID"
    );
    Ok(())
}

/// Storage for a host-defined session payload, independent of execution checkpoints.
#[async_trait::async_trait]
pub trait SessionStore<Session>: Send + Sync {
    /// Fall back to the conversation ID until an explicit selection is made.
    async fn active_id(&self, conversation: &SessionId) -> anyhow::Result<SessionId>;
    /// Save a fresh session and select it for the conversation.
    async fn new_session(&self, conversation: &SessionId) -> anyhow::Result<Session>;
    /// Select a fresh ID without saving a session until its first message.
    async fn prepare_session(&self, _conversation: &SessionId) -> anyhow::Result<Session> {
        anyhow::bail!("Draft sessions are not supported by this store")
    }
    /// Saved sessions only, newest first, breaking ties by ID.
    async fn list(&self) -> anyhow::Result<Vec<Session>>;
    /// Load an existing session before changing the active ID.
    async fn select(&self, conversation: &SessionId, id: &SessionId) -> anyhow::Result<Session>;
    async fn load(&self, id: &SessionId) -> anyhow::Result<Option<Session>>;
    async fn save(&self, session: &Session) -> anyhow::Result<()>;
    async fn delete(&self, id: &SessionId) -> anyhow::Result<()>;
}

/// Produce unknown-outcome markers in history order, without replaying tools.
/// Append via the host's normal message insertion path before recovering again.
pub fn interrupted_tool_results<File>(messages: &[Message<File>]) -> Vec<ToolResult> {
    let completed: HashSet<_> = messages
        .iter()
        .filter_map(|message| match message {
            Message::ToolResult(result) => Some(result.call_id.as_str()),
            _ => None,
        })
        .collect();
    messages.iter().filter_map(|message| match message {
        Message::ToolCall(call) if !completed.contains(call.call_id.as_str()) => Some(ToolResult {
            call_id: call.call_id.clone(),
            content: serde_json::json!({"error": "Interrupted by user; tool outcome may be unknown"}).into(),
        }),
        _ => None,
    }).collect()
}
