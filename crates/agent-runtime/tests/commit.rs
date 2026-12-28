use agent_runtime::{CommitGuard, may_replay};
#[tokio::test]
async fn lost_acknowledgement_blocks_overwrite_until_reconciled() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("record");
    let mut guard = CommitGuard::default();
    let result: anyhow::Result<()> = guard
        .commit(async {
            std::fs::write(&path, "saved")?;
            anyhow::bail!("lost ack")
        })
        .await;
    assert!(result.is_err());
    assert!(
        guard
            .commit(async {
                std::fs::write(&path, "overwrite")?;
                Ok(())
            })
            .await
            .is_err()
    );
    assert_eq!(std::fs::read_to_string(&path)?, "saved");
    guard.reconciled();
    guard
        .commit(async {
            std::fs::write(&path, "next")?;
            Ok(())
        })
        .await?;
    assert_eq!(std::fs::read_to_string(path)?, "next");
    Ok(())
}
#[tokio::test]
async fn cancelled_write_needs_reconciliation() {
    let mut guard = CommitGuard::default();
    {
        let mut f = Box::pin(guard.commit(std::future::pending::<anyhow::Result<()>>()));
        assert!(
            std::future::poll_fn(|cx| std::task::Poll::Ready(f.as_mut().poll(cx).is_pending()))
                .await
        );
    }
    assert!(guard.is_uncertain());
}
#[test]
fn replay_needs_both_policies() {
    assert!(!may_replay(false, || panic!("no lookup needed")));
    assert!(!may_replay(true, || false));
    assert!(may_replay(true, || true));
}
