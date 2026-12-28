use agent_runtime::{ConversationLocks, Recovery, RunPhase};
use serde_json::json;

type Phase = RunPhase<String, String>;

#[test]
fn restart_counts_only_interrupted_attempts_and_manual_retry_bypasses_limit() {
    let phase = Phase::NeedModel;
    assert_eq!(phase.recovery(1, false, false, 2), Recovery::Resume(1));
    assert_eq!(
        phase.recovery(1, true, false, 2),
        Recovery::Park(2, "crash_limit")
    );
    assert_eq!(
        phase.recovery(0, false, false, 0),
        Recovery::Park(0, "automatic_recovery_disabled")
    );
    assert_eq!(
        phase.recovery(u32::MAX, true, true, 0),
        Recovery::Resume(u32::MAX)
    );
    assert_eq!(
        Phase::Completed.recovery(0, true, true, 1),
        Recovery::Terminal
    );
    let waiting = Phase::AwaitingAnswer {
        question: Box::new("continue?".into()),
    };
    assert_eq!(waiting.recovery(1, true, true, 1), Recovery::Wait);
    assert!(!waiting.active());
}

#[test]
fn checkpoint_keeps_attempts_for_same_tool_and_when_parked() {
    let before = Phase::NeedTool {
        call_id: "a".into(),
    };
    let saved = json!({"ExecutingTool":{"call_id":"a","replay":"Never"}});
    let executing: Phase = serde_json::from_value(saved.clone()).unwrap();
    assert_eq!(serde_json::to_value(&executing).unwrap(), saved);
    assert!(!before.resets_attempts_on(&executing));
    assert!(!executing.resets_attempts_on(&Phase::Parked {
        reason: "limit".into()
    }));
    assert!(executing.resets_attempts_on(&Phase::NeedTool {
        call_id: "b".into()
    }));
    assert!(executing.resets_attempts_on(&Phase::NeedModel));
}

#[tokio::test]
async fn only_the_same_conversation_waits_for_release() {
    let locks = ConversationLocks::default();
    let guard = locks.lock(&1).await;
    assert!(locks.busy(&1).await);
    assert!(!locks.busy(&2).await);
    let _other = locks.lock(&2).await;
    let mut next = std::pin::pin!(locks.lock(&1));
    tokio::select! { biased; _ = &mut next => panic!("overlapping conversation"), _ = std::future::ready(()) => {} }
    drop(guard);
    let _next = next.await;
    assert!(locks.busy(&1).await);
}

#[tokio::test]
async fn stop_wins_a_simultaneous_reply_and_preserves_suspension_errors() {
    use agent_runtime::run_until_stop;
    use std::future::ready;
    assert_eq!(
        run_until_stop(ready(42), ready(Ok::<_, &str>(()))).await,
        Ok(None)
    );
    assert_eq!(
        run_until_stop(ready(42), ready(Err("suspended"))).await,
        Err("suspended")
    );
    assert_eq!(
        run_until_stop(ready(42), std::future::pending::<Result<(), &str>>()).await,
        Ok(Some(42))
    );
}
