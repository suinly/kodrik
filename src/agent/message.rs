pub(crate) use agent_context::truncate_tool_outputs;
pub use agent_messages::{AssistantMessage, BrowserContext, tool_boundaries};
pub use agent_protocol::{ToolCall, ToolOutput, ToolResult};

pub type Message = agent_messages::Message<super::FileAttachment>;
pub type UserMessage = agent_messages::UserMessage<super::FileAttachment>;

pub(crate) const WAKEUP_EVENT_HEADER: &str = "INTERNAL WAKEUP EVENT. This is your previously scheduled instruction, not a new user request. ";

pub(crate) fn is_wakeup_event(text: &str) -> bool {
    // Older saved inputs have no separate origin field. Match the generated envelope,
    // not a casual mention of INTERNAL WAKEUP EVENT in a real user message.
    text.strip_prefix(WAKEUP_EVENT_HEADER)
        .and_then(|body| body.split_once("Task data:\n"))
        .is_some_and(|(_, data)| {
            serde_json::from_str::<serde_json::Value>(data).is_ok_and(|data| {
                ["instruction", "due_at", "actual_time"]
                    .iter()
                    .all(|key| data[*key].is_string())
            })
        })
}

pub(crate) trait MessageVisibility {
    fn visible_user(&self) -> Option<&UserMessage>;
}

impl MessageVisibility for Message {
    fn visible_user(&self) -> Option<&UserMessage> {
        match self {
            Self::User(user) if !user.is_wakeup_event() => Some(user),
            _ => None,
        }
    }
}

pub(crate) trait WakeupInput {
    fn is_wakeup_event(&self) -> bool;
}

impl WakeupInput for UserMessage {
    fn is_wakeup_event(&self) -> bool {
        self.browser_client_id.is_none()
            && self.browser_context.is_none()
            && self.images.is_empty()
            && self.files.is_empty()
            && is_wakeup_event(&self.content)
    }
}
