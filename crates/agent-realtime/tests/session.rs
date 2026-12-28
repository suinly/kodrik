use agent_realtime::{Event, Input, Session};
use tokio::sync::{mpsc, oneshot};

#[tokio::test]
async fn barge_in_discards_buffered_and_late_audio_without_cancelling_work() {
    let (mic, rx) = mpsc::channel(4);
    let mut session = Session::new(rx);
    let (release, wait) = oneshot::channel();
    let job = session.delegate(async { wait.await.unwrap() });
    let old = session.start_response();
    old.send(vec![1]).await.unwrap();
    assert!(matches!(session.next().await, Some(Event::Play(v)) if v == [1]));
    mic.send(Input::Audio(vec![2])).await.unwrap();
    assert!(matches!(session.next().await, Some(Event::Input(Input::Audio(v))) if v == [2]));
    mic.send(Input::SpeechStarted).await.unwrap();
    old.send(vec![3]).await.unwrap();
    assert!(matches!(
        session.next().await,
        Some(Event::Input(Input::SpeechStarted))
    ));
    let new = session.start_response();
    assert!(old.send(vec![4]).await.is_err());
    new.send(vec![5]).await.unwrap();
    assert!(matches!(session.next().await, Some(Event::Play(v)) if v == [5]));
    release.send(42).unwrap();
    assert!(
        matches!(session.next().await, Some(Event::Completed { id, result: Ok(42) }) if id == job)
    );
    drop(mic);
    assert!(session.next().await.is_none());
    assert!(new.is_closed());
}

#[tokio::test]
async fn cancellation_and_disconnect_drop_workers_and_suppress_results() {
    let (mic, rx) = mpsc::channel(1);
    let mut session = Session::new(rx);
    let (first, wait) = oneshot::channel::<()>();
    let job = session.delegate(async move {
        let _ = wait.await;
    });
    assert!(session.cancel(job));
    assert!(!session.cancel(job));
    let (second, wait) = oneshot::channel::<()>();
    session.delegate(async move {
        let _ = wait.await;
    });
    drop(mic);
    assert!(session.next().await.is_none());
    assert!(first.is_closed() && second.is_closed());
}

#[tokio::test]
async fn a_cancelled_finished_job_cannot_leak_into_the_next_completion() {
    let (_mic, rx) = mpsc::channel(1);
    let mut session = Session::new(rx);
    let (done, ready) = oneshot::channel();
    let job = session.delegate(async move {
        done.send(()).unwrap();
        1
    });
    ready.await.unwrap();
    assert!(session.cancel(job));
    let other = session.delegate(async { 2 });
    assert!(
        matches!(session.next().await, Some(Event::Completed { id, result: Ok(2) }) if id == other)
    );
}

#[tokio::test]
async fn continuous_capture_does_not_starve_playback_or_finished_work() {
    let (mic, rx) = mpsc::channel(16);
    let mut session = Session::new(rx);
    let tx = session.start_response();
    tx.send(vec![42]).await.unwrap();
    let (done, ready) = oneshot::channel();
    session.delegate(async move { done.send(()).unwrap() });
    ready.await.unwrap();
    for i in 0..16 {
        mic.send(Input::Audio(vec![i])).await.unwrap();
    }
    let mut seen = Vec::new();
    let mut played = false;
    let mut finished = false;
    for _ in 0..4 {
        match session.next().await.unwrap() {
            Event::Input(Input::Audio(frame)) => seen.extend(frame),
            Event::Play(frame) => played = frame == [42],
            Event::Completed { result: Ok(()), .. } => finished = true,
            _ => panic!("unexpected event"),
        }
    }
    assert!(played && finished);
    assert_eq!(seen, [0, 1]);
}
