use agent_protocol::{ToolCall, ToolResult};
use serde_json::json;

#[test]
fn saved_calls_and_flat_results_round_trip_without_empty_images() {
    let call = json!({"call_id":"a", "name":"echo", "arguments":{"text":"hi"}});
    let parsed: ToolCall = serde_json::from_value(call.clone()).unwrap();
    assert_eq!(serde_json::to_value(&parsed).unwrap(), call);
    let result = json!({"call_id":"a", "output":{"text":"hi"}});
    let saved: ToolResult = serde_json::from_value(result.clone()).unwrap();
    assert_eq!(saved.call_id, parsed.call_id);
    assert!(saved.content.images.is_empty());
    assert_eq!(serde_json::to_value(saved).unwrap(), result);
}

#[test]
fn saved_images_round_trip_but_stay_out_of_debug_logs() {
    let result = json!({"call_id":"b", "output":null, "images":[{
        "data_url":"data:image/png;base64,c2VjcmV0", "width":2, "height":3
    }]});
    let saved: ToolResult = serde_json::from_value(result.clone()).unwrap();
    assert!(!format!("{saved:?}").contains("c2VjcmV0"));
    assert_eq!(serde_json::to_value(saved).unwrap(), result);
}
