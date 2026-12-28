use agent_runtime::{
    CheckpointStore, CommitGuard, Cursor, ExecutionOwnership, RunPhase, prepare_recovery,
};
use anyhow::Result;
use std::{path::PathBuf, sync::Arc};

// Single writer fixture: one atomic file contains both the cursor and history.
#[derive(Clone)]
struct FileStore(PathBuf);
#[derive(serde::Serialize, serde::Deserialize)]
struct Record {
    revision: i64,
    phase: RunPhase<(), ()>,
    interrupted: Option<RunPhase<(), ()>>,
    attempts: u32,
    active: bool,
    manual: bool,
}
impl Record {
    fn cursor(&mut self) -> Cursor<'_, (), ()> {
        Cursor {
            id: "demo",
            revision: &mut self.revision,
            phase: &mut self.phase,
            interrupted: &mut self.interrupted,
            attempts: &mut self.attempts,
            active: &mut self.active,
            manual: &mut self.manual,
        }
    }
}
impl CheckpointStore<String, Record, ()> for FileStore {
    async fn guard_compaction_storage(&self, _: &str) -> Result<()> {
        Ok(())
    }
    async fn commit_owned_step(
        &self,
        expected: i64,
        history: &String,
        r: &Record,
        _: Option<&()>,
        _: Option<Arc<ExecutionOwnership>>,
    ) -> Result<()> {
        let old = self.load_run("demo").await?.map_or(0, |(r, _)| r.revision);
        anyhow::ensure!(old == expected && r.revision == old + 1, "stale revision");
        let mut tmp = tempfile::NamedTempFile::new_in(self.0.parent().unwrap())?;
        serde_json::to_writer(&mut tmp, &(r, history))?;
        tmp.as_file().sync_all()?;
        tmp.persist(&self.0)?;
        Ok(())
    }
    async fn load_run(&self, id: &str) -> Result<Option<(Record, String)>> {
        assert_eq!(id, "demo");
        if !self.0.try_exists()? {
            return Ok(None);
        }
        Ok(Some(serde_json::from_slice(&std::fs::read(&self.0)?)?))
    }
    async fn audit_run(&self, r: &Record, category: &'static str) -> Result<()> {
        let (saved, _) = self.load_run("demo").await?.unwrap();
        assert_eq!(saved.revision, r.revision);
        assert_eq!(category, if saved.active { "recovery" } else { "park" });
        Ok(())
    }
}
#[tokio::test]
async fn reopened_file_resumes_then_parks_without_overwriting_history() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("demo.json");
    let r = Record {
        revision: 1,
        phase: RunPhase::NeedModel,
        interrupted: None,
        attempts: 0,
        active: true,
        manual: false,
    };
    FileStore(path.clone())
        .commit_owned_step(0, &"hello".into(), &r, None, None)
        .await?;
    for expected in [true, false, false] {
        let store = FileStore(path.clone());
        let (mut r, h) = store.load_run("demo").await?.unwrap();
        assert_eq!(
            prepare_recovery(
                &store,
                &mut CommitGuard::default(),
                &mut r,
                &h,
                None,
                2,
                Record::cursor
            )
            .await?,
            expected
        );
    }
    let (r, h) = FileStore(path).load_run("demo").await?.unwrap();
    assert_eq!((r.revision, r.attempts, h.as_str()), (3, 2, "hello"));
    assert!(matches!(r.interrupted, Some(RunPhase::NeedModel)));
    assert!(matches!(r.phase, RunPhase::Parked { .. }));
    Ok(())
}
