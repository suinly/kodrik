use agent_runtime::ExecutionOwnership;
use std::sync::Arc;

#[test]
fn last_worker_releases_both_joined_guards() {
    let channel = Arc::new(());
    let session = Arc::new(());
    let owner = ExecutionOwnership::join(vec![
        ExecutionOwnership::hold(channel.clone()),
        ExecutionOwnership::hold(session.clone()),
    ]);
    let worker = owner.clone();
    drop(owner);
    assert_eq!(Arc::strong_count(&channel), 2);
    assert_eq!(Arc::strong_count(&session), 2);
    drop(worker);
    assert_eq!(Arc::strong_count(&channel), 1);
    assert_eq!(Arc::strong_count(&session), 1);
}
