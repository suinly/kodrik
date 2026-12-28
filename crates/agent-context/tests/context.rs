use agent_context::{HistoryBudget, LlmContext, message_tokens, truncate_tool_outputs};
use agent_messages::{Message, UserMessage};
use agent_protocol::{ToolCall, ToolResult};
use serde_json::json;
use std::borrow::Cow;

fn user() -> Message<usize> {
    Message::User(UserMessage {
        content: "🙂".into(),
        files: vec![4, 1],
        images: vec![],
        browser_client_id: None,
        browser_context: None,
    })
}
fn call(name: &str) -> Message<usize> {
    Message::ToolCall(ToolCall {
        call_id: "a".into(),
        name: name.into(),
        arguments: json!({}),
    })
}
fn result() -> Message<usize> {
    Message::ToolResult(ToolResult {
        call_id: "a".into(),
        content: json!({"tool_definitions": ["🙂\"".repeat(9000)]}).into(),
    })
}

#[test]
fn history_estimate_includes_file_bytes_and_positioned_notes() {
    let mut context = LlmContext {
        instructions: "excluded".into(),
        messages: vec![user()].into(),
        cache_scope: None,
        turn_clocks: vec![],
    };
    context.append_developer_note("note".into());
    assert_eq!(context.turn_clocks, [(1, "note".into())]);
    assert_eq!(message_tokens(&user(), |size| *size), 21);
    assert_eq!(context.history_tokens(|size| *size), 39);
}

#[test]
fn truncation_preserves_discovery_and_original_encoded_data() {
    let discovery = [call("mcp_search"), result()];
    assert!(matches!(
        truncate_tool_outputs(Cow::Borrowed(&discovery)),
        Cow::Borrowed(_)
    ));
    let history = [call("other"), result()];
    let view = truncate_tool_outputs(Cow::Borrowed(&history));
    let Message::ToolResult(output) = &view[1] else {
        panic!()
    };
    assert!(output.content.output.to_string().len() <= 30_000);
    assert!(
        output
            .content
            .output
            .as_str()
            .unwrap()
            .contains("tool output truncated")
    );
    let Message::ToolResult(original) = &history[1] else {
        panic!()
    };
    assert!(original.content.output.is_object());
}

#[test]
fn selection_and_overflow_retries_keep_tool_groups_intact() {
    let messages = [user(), call("run"), result(), user(), user()];
    let budget = HistoryBudget::new(&messages, 80, |_| 10);
    assert_eq!(budget.compaction_end(0), Some(3));
    assert_eq!(budget.compaction_end(3), Some(4));
    assert_eq!(budget.compaction_end(4), None);
    assert_eq!(budget.next_chunk(0, 4), 4);
    assert_eq!(budget.smaller_chunk(0, 4), Some(1));
    assert_eq!(budget.smaller_chunk(1, 3), None);
    let tight = HistoryBudget::new(&messages, 20, |_| 10);
    assert_eq!(tight.compaction_end(0), Some(4));
    assert_eq!(tight.next_chunk(1, 4), 3);
    assert_eq!(tight.chunk_count(0, 4), 3);
    assert_eq!(tight.tokens(1, 4), 30);
}

#[test]
fn summary_merge_limits_are_strict_and_require_multiple_blocks() {
    let budget = HistoryBudget::new(&[user()], 80, |_| 1);
    assert!(!budget.should_merge(1, &"x".repeat(31)));
    assert!(!budget.should_merge(8, &"x".repeat(30)));
    assert!(budget.should_merge(2, &"x".repeat(31)));
    assert!(budget.should_merge(9, "short"));
}
