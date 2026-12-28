//! Provider-independent model context and conversation compaction budgets.
use agent_messages::{Message, tool_boundaries};
use std::borrow::Cow;

pub struct LlmContext<'a, File: Clone> {
    pub instructions: Cow<'a, str>,
    pub messages: Cow<'a, [Message<File>]>,
    pub cache_scope: Option<(&'a str, &'a str)>,
    // Positioned developer notes: clocks, remote receipts and request-local state.
    pub turn_clocks: Vec<(usize, String)>,
}

impl<File: Clone> LlmContext<'_, File> {
    pub fn append_developer_note(&mut self, note: String) {
        self.turn_clocks.push((self.messages.len(), note));
    }

    /// Estimate history including developer notes, excluding instructions and tools.
    pub fn history_tokens(&self, file_bytes: impl Fn(&File) -> usize) -> u64 {
        self.messages
            .iter()
            .map(|message| message_tokens(message, &file_bytes))
            .sum::<u64>()
            + self
                .turn_clocks
                .iter()
                .map(|(_, note)| 16 + text_tokens(note))
                .sum::<u64>()
    }
}

pub fn truncate_tool_outputs<File: Clone>(
    mut messages: Cow<'_, [Message<File>]>,
) -> Cow<'_, [Message<File>]> {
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

// shortcut: model-independent estimates; use provider tokenization when endpoints expose it.
pub fn text_tokens(text: &str) -> u64 {
    text.len().div_ceil(3) as u64
}

pub fn message_tokens<File>(message: &Message<File>, file_bytes: impl Fn(&File) -> usize) -> u64 {
    16 + match message {
        Message::User(user) => {
            text_tokens(&user.content)
                + user
                    .browser_context
                    .as_ref()
                    .map_or(0, |context| text_tokens(&context.model_text()))
                + user.images.len() as u64 * 4096
                + user
                    .files
                    .iter()
                    .map(|file| (file_bytes(file) as u64).div_ceil(3))
                    .sum::<u64>()
        }
        Message::Reasoning {
            encrypted_content, ..
        } => text_tokens(encrypted_content),
        Message::Assistant(reply) => text_tokens(&reply.content),
        Message::ToolCall(call) => {
            text_tokens(&call.call_id)
                + text_tokens(&call.name)
                + text_tokens(&call.arguments.to_string())
        }
        Message::ToolResult(result) => {
            text_tokens(&result.call_id)
                + text_tokens(&result.content.output.to_string())
                + result.content.images.len() as u64 * 4096
        }
    }
}

pub fn tool_tokens(name: &str, description: &str, parameters: &str) -> u64 {
    text_tokens(name) + text_tokens(description) + text_tokens(parameters) + 16
}

/// Token prefix sums and safe cut points for a single model-visible history.
pub struct HistoryBudget {
    boundaries: Vec<usize>,
    sizes: Vec<u64>,
    threshold: u64,
}

impl HistoryBudget {
    pub fn new<File>(
        messages: &[Message<File>],
        threshold: u64,
        estimate: impl Fn(&Message<File>) -> u64,
    ) -> Self {
        let mut sizes = Vec::with_capacity(messages.len() + 1);
        sizes.push(0);
        for message in messages {
            sizes.push(sizes.last().unwrap() + estimate(message));
        }
        Self {
            boundaries: tool_boundaries(messages),
            sizes,
            threshold,
        }
    }

    pub fn tokens(&self, start: usize, end: usize) -> u64 {
        self.sizes[end] - self.sizes[start]
    }

    /// Keep a quarter of the budget as recent history, always retaining the last group.
    pub fn compaction_end(&self, start: usize) -> Option<usize> {
        let len = self.sizes.len() - 1;
        let eligible = || {
            self.boundaries
                .iter()
                .copied()
                .filter(|&end| end > start && end < len)
        };
        eligible()
            .find(|&end| self.tokens(end, len) <= self.threshold / 4)
            .or_else(|| eligible().next_back())
    }

    /// Advance by at least one complete group even if it exceeds half the budget.
    /// `end` must be a complete boundary after `start`.
    pub fn next_chunk(&self, start: usize, end: usize) -> usize {
        let mut next = None;
        for boundary in self
            .boundaries
            .iter()
            .copied()
            .filter(|&n| n > start && n <= end)
        {
            if self.tokens(start, boundary) > self.threshold / 2 {
                return next.unwrap_or(boundary);
            }
            next = Some(boundary);
        }
        next.expect("prepared snapshot has a complete message group")
    }

    pub fn chunk_count(&self, mut start: usize, end: usize) -> u64 {
        let mut count = 0;
        while start < end {
            start = self.next_chunk(start, end);
            count += 1;
        }
        count
    }

    /// On overflow, retry the prefix nearest the midpoint without splitting a group.
    pub fn smaller_chunk(&self, start: usize, end: usize) -> Option<usize> {
        self.boundaries
            .iter()
            .copied()
            .filter(|&b| b > start && b < end)
            .min_by_key(|&b| b.abs_diff(start + (end - start) / 2))
    }

    pub fn should_merge(&self, blocks: usize, rendered: &str) -> bool {
        blocks >= 2 && (blocks > 8 || text_tokens(rendered) > self.threshold / 8)
    }
}
