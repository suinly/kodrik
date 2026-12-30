//! Conversation history with host-defined file references.

mod browser;
use agent_protocol::Image;
use agent_protocol::{ToolCall, ToolResult};
pub use browser::BrowserContext;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Deserialize, Serialize)]
pub enum Message<File> {
    User(UserMessage<File>),
    Assistant(AssistantMessage),
    Reasoning {
        scope: String,
        id: Option<String>,
        encrypted_content: String,
    },
    ToolCall(ToolCall),
    ToolResult(ToolResult),
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(bound(deserialize = "File: Deserialize<'de>"))]
pub struct UserMessage<File> {
    pub content: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub browser_client_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub browser_context: Option<BrowserContext>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub images: Vec<Image>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub files: Vec<File>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum MessagePhase {
    Commentary,
    PartialAnswer,
    FinalAnswer,
    #[serde(other)]
    Unknown,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct AssistantMessage {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub phase: Option<MessagePhase>,
    pub content: String,
}

impl AssistantMessage {
    pub fn is_intermediate(&self) -> bool {
        matches!(
            self.phase,
            Some(MessagePhase::Commentary | MessagePhase::PartialAnswer)
        )
    }
}

// Keep reasoning, intervening assistant text, parallel calls and their results together.
pub fn tool_boundaries<File>(messages: &[Message<File>]) -> Vec<usize> {
    let mut pending = std::collections::HashSet::new();
    let mut awaiting_call = false;
    let mut boundaries = vec![0];
    for (index, message) in messages.iter().enumerate() {
        match message {
            Message::Reasoning { .. } => awaiting_call = pending.is_empty(),
            Message::ToolCall(call) => {
                awaiting_call = false;
                pending.insert(call.call_id.as_str());
            }
            Message::ToolResult(result) => {
                pending.remove(result.call_id.as_str());
            }
            _ => {}
        }
        if !awaiting_call && pending.is_empty() {
            boundaries.push(index + 1);
        }
    }
    boundaries
}
