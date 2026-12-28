use super::*;
use std::sync::{Arc, Mutex};

#[derive(Default)]
struct State {
    saved: Option<(RunRecord, Session)>,
    lose_ack: bool,
    audits: Vec<(&'static str, i64)>,
}

#[derive(Clone, Default)]
struct MemoryStore(Arc<Mutex<State>>);

impl CheckpointStore<Session, RunRecord, ToolExecution> for MemoryStore {
    async fn guard_compaction_storage(&self, _run: &str) -> anyhow::Result<()> {
        Ok(())
    }

    async fn commit_owned_step(
        &self,
        expected_revision: i64,
        session: &Session,
        run: &RunRecord,
        _tool: Option<&ToolExecution>,
        _ownership: Option<Arc<crate::agent::session::ExecutionOwnership>>,
    ) -> anyhow::Result<()> {
        let mut state = self.0.lock().unwrap();
        let revision = state.saved.as_ref().map_or(0, |(r, _)| r.revision);
        assert_eq!(expected_revision, revision);
        assert_eq!(run.revision, revision + 1);
        state.saved = Some((run.clone(), session.clone()));
        anyhow::ensure!(!std::mem::take(&mut state.lose_ack), "lost acknowledgement");
        Ok(())
    }

    async fn load_run(&self, id: &str) -> anyhow::Result<Option<(RunRecord, Session)>> {
        let state = self.0.lock().unwrap();
        Ok(state.saved.as_ref().filter(|(r, _)| r.id == id).cloned())
    }

    async fn audit_run(&self, run: &RunRecord, category: &'static str) -> anyhow::Result<()> {
        let mut state = self.0.lock().unwrap();
        let (saved, _) = state.saved.as_ref().expect("persist before audit");
        assert_eq!(saved.id, run.id);
        assert_eq!(saved.revision, run.revision);
        assert_eq!(saved.recovery_attempts, run.recovery_attempts);
        state.audits.push((category, run.revision));
        Ok(())
    }
}

#[tokio::test]
async fn unconfirmed_commit_blocks_blind_overwrite() {
    let store = MemoryStore::default();
    let id = SessionId::new("chat");
    let session = Session::new(id.clone());
    let mut checkpoint = StoredCheckpoint::new(&store, &id, &session);
    store.0.lock().unwrap().lose_ack = true;
    assert!(checkpoint.persist(&session, None).await.is_err());
    assert!(checkpoint.commit_guard.is_uncertain());
    let retry = checkpoint.save(&session, RunPhase::Cancelled, None).await;
    assert!(retry.unwrap_err().to_string().contains("unconfirmed"));
    let (saved, _) = store
        .load_run(&checkpoint.record.id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(saved.revision, 1);
    assert!(matches!(saved.phase, RunPhase::NeedModel));
}

#[tokio::test]
async fn prepare_recovery_persists_before_audit() {
    let store = MemoryStore::default();
    let id = SessionId::new("chat");
    let session = Session::new(id.clone());
    let mut checkpoint = StoredCheckpoint::new(&store, &id, &session);
    checkpoint.record.attempt_active = true;
    assert!(checkpoint.prepare_recovery(&session, 2).await.unwrap());
    assert_eq!(checkpoint.record.recovery_attempts, 1);
    assert_eq!(store.0.lock().unwrap().audits, [("recovery", 1)]);
}
