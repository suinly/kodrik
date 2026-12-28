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

pub(crate) fn truncate_tool_outputs(
    mut messages: std::borrow::Cow<'_, [Message]>,
) -> std::borrow::Cow<'_, [Message]> {
    // Match the context estimator's UTF-8 bytes / 3 heuristic: about 10,000 tokens.
    const MAX_BYTES: usize = 30_000;
    let searches: std::collections::HashSet<_> = messages
        .iter()
        .filter_map(|message| match message {
            Message::ToolCall(call) if call.name == "mcp_search" => Some(call.call_id.clone()),
            _ => None,
        })
        .collect();
    for index in 0..messages.len() {
        let Message::ToolResult(result) = &messages[index] else {
            continue;
        };
        // Discovery schemas are executable protocol data; truncating JSON loses callable tools.
        if searches.contains(&result.call_id)
            && result.content.output["tool_definitions"].is_array()
        {
            continue;
        }
        let text = result.content.output.to_string();
        if text.len() <= MAX_BYTES {
            continue;
        }
        let mut half = MAX_BYTES / 2;
        let output = loop {
            let head = &text[..text.floor_char_boundary(half)];
            let tail = &text[text.ceil_char_boundary(text.len() - half)..];
            let output = serde_json::Value::String(format!(
                "{head}\n... [tool output truncated for context; full result remains in session history] ...\n{tail}"
            ));
            let size = output.to_string().len();
            if size <= MAX_BYTES {
                break output;
            }
            half = half
                .saturating_sub((size - MAX_BYTES).div_ceil(2))
                .max(half / 2);
        };
        if let Message::ToolResult(result) = &mut messages.to_mut()[index] {
            result.content.output = output;
        }
    }
    messages
}
