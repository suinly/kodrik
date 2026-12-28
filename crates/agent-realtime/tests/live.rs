use agent_realtime::live::{Conversation, commentary};
use serde_json::json;

fn request(id: &str, at: u64) -> serde_json::Value {
    json!({"type":"session.delegation.created","offset_ms":at,
           "delegation":{"id":id,"type":"delegation","target":"client"}})
}

#[test]
fn uses_both_speakers_and_only_the_new_request_once() {
    let mut call = Conversation::default();
    for (role, delta, start) in [
        ("output", "Что запомнить?", 0),
        ("input", "Мой ", 10),
        ("input", "город Казань", 20),
    ] {
        call.receive(
            &json!({"type":format!("session.{role}_transcript.delta"),"delta":delta,
            "start_ms":start,"end_ms":start+10}),
        );
    }
    let job = call.receive(&request("task_1", 30)).unwrap();
    assert!(call.receive(&request("task_1", 30)).is_none());
    call.receive(&json!({"type":"session.input_transcript.delta","delta":"Новый вопрос","start_ms":40,"end_ms":50}));
    assert_eq!(call.current_speech(&job), "Мой город Казань");
    let prompt = call.prompt(&job).unwrap();
    assert!(prompt.contains("Что запомнить?") && prompt.contains("Мой город Казань"));
    assert!(!prompt.contains("Новый вопрос"));
    let next = call.receive(&request("task_2", 50)).unwrap();
    assert_eq!(call.current_speech(&next), "Новый вопрос");
    assert!(call.prompt(&next).unwrap().contains("Новый вопрос"));
    let repeated = call.receive(&request("task_3", 55)).unwrap();
    assert!(call.current_speech(&repeated).is_empty());
    assert!(call.prompt(&repeated).is_none());
    let update = commentary(&job.id, "Готово");
    assert_eq!(update["type"], "session.commentary.append");
    assert_eq!(update["delegation_id"], "task_1");
    assert_eq!(update["content"], "Готово");
}

#[test]
fn handles_late_transcripts_and_ignores_non_client_events() {
    let mut call = Conversation::default();
    let mut other = request("task", 30);
    other["delegation"]["target"] = json!("responses");
    assert!(call.receive(&other).is_none());
    let task = call.receive(&request("task", 30)).unwrap();
    assert!(call.prompt(&task).is_none());
    call.receive(&json!({"type":"session.input_transcript.delta","delta":"Вопрос","start_ms":10,"end_ms":30}));
    assert!(call.prompt(&task).unwrap().contains("Вопрос"));
    assert!(Conversation::default().prompt(&task).is_none());
    assert!(
        commentary("id", &"🦀".repeat(300))["content"]
            .as_str()
            .unwrap()
            .len()
            <= 500
    );
}

#[test]
fn continuation_consumes_only_new_caller_speech_once() {
    let mut call = Conversation::default();
    assert!(call.continuation(10).is_none());
    call.receive(&request("compose", 10));
    call.receive(&json!({"type":"session.output_transcript.delta","start_ms":11,"delta":"OK"}));
    assert!(call.continuation(20).is_none());
    call.receive(
        &json!({"type":"session.input_transcript.delta","start_ms":12,"delta":"to support"}),
    );
    assert!(call.continuation(20).unwrap().contains("to support"));
    assert!(call.continuation(20).is_none());
    let duplicate = call.receive(&request("repeat", 25)).unwrap();
    assert!(call.prompt(&duplicate).is_none());
}

#[test]
fn adjacent_and_out_of_order_fragments_keep_their_turn() {
    let mut call = Conversation::default();
    let delta = |start, end, text: &str| json!({"type":"session.input_transcript.delta","start_ms":start,"end_ms":end,"delta":text});
    call.receive(&delta(10, 20, "chat"));
    call.receive(&delta(0, 10, "open "));
    call.receive(&delta(22, 21, "bad"));
    let event = request("first", 12);
    let mut first = call.receive(&event).unwrap();
    call.include_received(&mut first);
    assert_eq!(event["offset_ms"], 12);
    call.receive(&delta(20, 30, " in Notes"));
    assert_eq!(call.current_speech(&first), "open chat");
    let second = call.receive(&request("second", 30)).unwrap();
    assert_eq!(call.current_speech(&second), " in Notes");
    assert!(call.continuation(40).is_none());
}

#[test]
fn late_words_before_server_offset_still_steer_the_agent() {
    let mut call = Conversation::default();
    let mut job = call.receive(&request("early", 100)).unwrap();
    call.receive(
        &json!({"type":"session.input_transcript.delta","start_ms":0,"end_ms":40,"delta":"open"}),
    );
    call.include_received(&mut job);
    assert_eq!(call.current_speech(&job), "open");
    call.receive(&json!({"type":"session.input_transcript.delta","start_ms":40,"end_ms":70,"delta":" notes"}));
    assert!(call.continuation(70).unwrap().contains(" notes"));
    assert!(call.continuation(70).is_none());
}

#[test]
fn full_call_rejects_new_ids_without_reopening_old_ones() {
    let mut call = Conversation::default();
    for id in 0..4096 {
        assert!(call.receive(&request(&id.to_string(), id)).is_some());
    }
    assert!(call.receive(&request("next", 4096)).is_none());
    assert!(call.receive(&request("0", 4097)).is_none());
    assert!(
        Conversation::default()
            .receive(&request("next", 0))
            .is_some()
    );
}
