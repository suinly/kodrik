use live_engine::Call;
use serde_json::json;
use tokio::time::{Duration, advance};

#[tokio::test(start_paused = true)]
async fn delayed_speech_cancel_replay_and_isolation() {
    let mut call = Call::default();
    let event = json!({"type":"session.delegation.created","offset_ms":80,"delegation":{"target":"client","id":"a"}});
    assert_eq!(call.receive(&event), Some(json!({"type":"working"})));
    assert!(call.take_ready().is_none());
    call.receive(&json!({"type":"session.input_transcript.delta","delta":"hello","start_ms":10}));
    advance(Duration::from_millis(400)).await;
    let job = call.take_ready().unwrap();
    assert!(job.prompt.unwrap().contains("hello"));
    call.cancel();
    assert!(call.receive(&event).is_none());
    let mut other = Call::default();
    assert!(other.receive(&event).is_some());
    advance(Duration::from_millis(400)).await;
    assert!(other.take_ready().unwrap().prompt.is_none());
}

#[test]
fn overflow_is_rejected_and_cancel_drops_pending_requests() {
    let mut call = Call::default();
    for id in 0..5 {
        let event = json!({"type":"session.delegation.created","offset_ms":id,"delegation":{"target":"client","id":id.to_string()}});
        let response = call.receive(&event).unwrap();
        assert_eq!(
            response["type"],
            if id == 4 {
                "session.commentary.append"
            } else {
                "working"
            }
        );
    }
    call.cancel();
    assert!(call.deadline().is_none());
}
