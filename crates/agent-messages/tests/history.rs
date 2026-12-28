use agent_messages::{Message, tool_boundaries};
use serde_json::json;

#[test]
fn legacy_and_host_specific_attachments_round_trip() {
    #[derive(serde::Deserialize, serde::Serialize)]
    struct Attachment {
        id: String,
    }

    let history = json!([
        {"User":{"content":"legacy"}},
        {"User":{"content":"read", "files":[{"id":"blob-1"}]}},
        {"Assistant":{"content":"done"}}
    ]);
    let messages: Vec<Message<Attachment>> = serde_json::from_value(history.clone()).unwrap();
    assert_eq!(serde_json::to_value(messages).unwrap(), history);
}

#[test]
fn parallel_results_cannot_split_a_reasoning_group() {
    let messages: Vec<Message<String>> = serde_json::from_value(json!([
        {"User":{"content":"check"}},
        {"Reasoning":{"scope":"model","id":null,"encrypted_content":"data"}},
        {"Assistant":{"content":"checking"}},
        {"ToolCall":{"call_id":"a","name":"first","arguments":{}}},
        {"ToolCall":{"call_id":"b","name":"second","arguments":{}}},
        {"ToolResult":{"call_id":"b","output":2}},
        {"ToolResult":{"call_id":"a","output":1}}
    ]))
    .unwrap();
    assert_eq!(tool_boundaries(&messages[..6]), [0, 1]);
    assert_eq!(tool_boundaries(&messages), [0, 1, 7]);
}
