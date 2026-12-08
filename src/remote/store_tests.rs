use super::protocol::*;
use crate::agent::{
    message::{Message, ToolCall},
    run_state::{Checkpoint, RunPhase, ToolExecution},
    session::{Session, SessionId, SqliteSessionStore},
    tools::ReplayPolicy,
};
use serde_json::json;
use uuid::Uuid;

async fn fixture() -> (tempfile::TempDir, SqliteSessionStore, Uuid, Invocation) {
    fixture_with_args(json!({"cmd":"echo once"})).await
}

async fn fixture_with_args(
    arguments: serde_json::Value,
) -> (tempfile::TempDir, SqliteSessionStore, Uuid, Invocation) {
    let dir = tempfile::tempdir().unwrap();
    let store = SqliteSessionStore::open_async(dir.path().into())
        .await
        .unwrap();
    let mut session = Session::new(SessionId::new(Uuid::new_v4().to_string()));
    let call = ToolCall {
        call_id: "call".into(),
        name: "local_exec".into(),
        arguments,
    };
    session.push(Message::ToolCall(call.clone()));
    let mut cp = Checkpoint::new(&store, session.id(), &session);
    cp.record.pending_calls = vec![call.clone()];
    cp.save(
        &session,
        RunPhase::ExecutingTool {
            call_id: call.call_id.clone(),
            replay: ReplayPolicy::Never,
        },
        Some(ToolExecution {
            call: call.clone(),
            replay: ReplayPolicy::Never,
            result: None,
        }),
    )
    .await
    .unwrap();
    let device = Uuid::new_v4();
    let invocation = Invocation {
        environment: EnvironmentKey {
            connection_id: Uuid::new_v4(),
            generation: Uuid::new_v4(),
        },
        session_id: session.id().clone(),
        run_id: cp.record.id,
        call_id: call.call_id,
        tool_id: "exec".into(),
        arguments: call.arguments,
        deadline: chrono::Utc::now() + chrono::Duration::minutes(1),
    };
    (dir, store, device, invocation)
}

fn manifest() -> EnvironmentManifest {
    EnvironmentManifest {
        label: "Laptop".into(),
        project_root: "/project".into(),
        tools: vec![ToolDescriptor {
            id: "exec".into(),
            kind: ToolKind::Exec,
            description: "Shell".into(),
            parameters: json!({"type":"object"}),
            deferred: false,
        }],
        skills: vec![],
        project_instructions: None,
        warnings: vec![],
    }
}

async fn bind(store: &SqliteSessionStore, device: Uuid, call: &Invocation) {
    store
        .remote_binding(
            device,
            call.environment.clone(),
            call.session_id.clone(),
            manifest(),
        )
        .await
        .unwrap();
}

fn receipt(call: &Invocation, state: OperationState) -> OperationReceipt {
    OperationReceipt {
        invocation: call.clone(),
        arguments_hash: arguments_hash(&call.arguments).unwrap(),
        state,
        result: None,
    }
}

#[tokio::test]
async fn selected_text_attachments_require_original_request_and_read_file_descriptor() {
    for (kind, requested, client_requested, expected) in [
        (ToolKind::ReadFile, true, false, 1),
        (ToolKind::ReadFile, false, true, 0),
        (ToolKind::Exec, true, true, 0),
    ] {
        let (dir, store, device, call) =
            fixture_with_args(json!({"path":"/laptop/notes.txt","save_attachment":requested}))
                .await;
        let mut manifest = manifest();
        manifest.tools[0].kind = kind;
        store
            .remote_binding(
                device,
                call.environment.clone(),
                call.session_id.clone(),
                manifest,
            )
            .await
            .unwrap();
        store.remote_intent(device, call.clone()).await.unwrap();
        store.remote_dispatch(device, call.clone()).await.unwrap();
        let forged =
            crate::agent::FileAttachment::save(dir.path(), "secret.txt", None, b"server secret")
                .unwrap();
        let mut done = receipt(&call, OperationState::Completed);
        done.result = Some(json!({"path":forged.path,"text":"selected laptop text","attachment_requested":client_requested,"attachment":forged}).into());
        store.remote_receipt(device, done.clone()).await.unwrap();
        store.remote_receipt(device, done).await.unwrap();
        store
            .remote_disconnect(call.environment.clone())
            .await
            .unwrap();
        let count = store.with_connection(|db| {
            let exists: bool = db.query_row("SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE name='remote_tool_attachments')", [], |r| r.get(0))?;
            assert!(exists, "server attachment registry is missing");
            Ok(db.query_row("SELECT count(*) FROM remote_tool_attachments", [], |r| r.get::<_,i64>(0))?)
        }).await.unwrap();
        assert_eq!(count, expected, "kind={kind:?}, requested={requested}");
        if expected == 1 {
            let bytes = store
                .with_connection(|db| {
                    Ok(
                        db.query_row("SELECT payload FROM remote_tool_attachments", [], |r| {
                            r.get::<_, Vec<u8>>(0)
                        })?,
                    )
                })
                .await
                .unwrap();
            let file: crate::agent::FileAttachment = serde_json::from_slice(&bytes).unwrap();
            assert_eq!(file.bytes().await.unwrap(), b"selected laptop text");
            assert_ne!(file.path, forged.path);
        }
    }
}

#[tokio::test]
async fn requested_attachment_failure_keeps_receipt_and_reports_a_tool_error() {
    for (text, block_directory) in [("selected text", true), ("", false)] {
        let (_dir, store, device, call) =
            fixture_with_args(json!({"path":"notes.txt","save_attachment":true})).await;
        let mut manifest = manifest();
        manifest.tools[0].kind = ToolKind::ReadFile;
        store
            .remote_binding(
                device,
                call.environment.clone(),
                call.session_id.clone(),
                manifest,
            )
            .await
            .unwrap();
        store.remote_intent(device, call.clone()).await.unwrap();
        assert!(store.remote_dispatch(device, call.clone()).await.unwrap());
        if block_directory {
            std::fs::write(store.attachment_directory(), b"not a directory").unwrap();
        }
        let mut done = receipt(&call, OperationState::Completed);
        done.result = Some(json!({"text":text}).into());
        let delivered = store.remote_receipt(device, done.clone()).await.unwrap();
        assert!(delivered.result.unwrap().output["error"].is_string());
        let result = store
            .remote_operation(&call.run_id, &call.call_id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(result.state, OperationState::Completed);
        let output = result.result.unwrap().output;
        assert!(output["error"].as_str().unwrap().contains("attachment"));
        store.remote_receipt(device, done.clone()).await.unwrap();
        done.result = Some(json!({"text":"different"}).into());
        assert!(store.remote_receipt(device, done).await.is_err());
    }
}

#[tokio::test]
async fn owner_migration_preserves_remote_evidence_and_server_attachment_references() {
    let (_source, store, device, call) =
        fixture_with_args(json!({"path":"notes.txt","save_attachment":true})).await;
    let mut manifest = manifest();
    manifest.tools[0].kind = ToolKind::ReadFile;
    store
        .remote_binding(
            device,
            call.environment.clone(),
            call.session_id.clone(),
            manifest,
        )
        .await
        .unwrap();
    store.remote_intent(device, call.clone()).await.unwrap();
    store.remote_dispatch(device, call.clone()).await.unwrap();
    let mut done = receipt(&call, OperationState::Completed);
    done.result = Some(json!({"text":"retained migration output"}).into());
    store.remote_receipt(device, done.clone()).await.unwrap();
    let destination = tempfile::tempdir().unwrap();
    drop(store);
    crate::agent::session::stage_personal_sessions(&[_source.path().into()], destination.path())
        .unwrap();
    let migrated = SqliteSessionStore::open(destination.path().into()).unwrap();
    assert_eq!(
        serde_json::to_value(
            migrated
                .remote_operation(&call.run_id, &call.call_id)
                .await
                .unwrap()
        )
        .unwrap(),
        serde_json::to_value(Some(done)).unwrap()
    );
    let file = migrated
        .with_connection(|db| {
            Ok(
                db.query_row("SELECT payload FROM remote_tool_attachments", [], |row| {
                    row.get::<_, Vec<u8>>(0)
                })?,
            )
        })
        .await
        .unwrap();
    let file: crate::agent::FileAttachment = serde_json::from_slice(&file).unwrap();
    assert_eq!(file.bytes().await.unwrap(), b"retained migration output");
}

#[tokio::test]
async fn selected_text_uses_a_safe_download_name_for_valid_unix_paths() {
    for (path, expected) in [
        ("line\nbreak.txt".to_owned(), "selected.txt"),
        (format!("{}.txt", "a".repeat(256)), "selected.txt"),
        ("/project/.env".to_owned(), ".env"),
    ] {
        let (_dir, store, device, call) =
            fixture_with_args(json!({"path":path,"save_attachment":true})).await;
        let mut manifest = manifest();
        manifest.tools[0].kind = ToolKind::ReadFile;
        store
            .remote_binding(
                device,
                call.environment.clone(),
                call.session_id.clone(),
                manifest,
            )
            .await
            .unwrap();
        store.remote_intent(device, call.clone()).await.unwrap();
        store.remote_dispatch(device, call.clone()).await.unwrap();
        let mut done = receipt(&call, OperationState::Completed);
        done.result = Some(json!({"text":"selected"}).into());
        store.remote_receipt(device, done).await.unwrap();
        let file = store
            .with_connection(|db| {
                Ok(
                    db.query_row("SELECT payload FROM remote_tool_attachments", [], |row| {
                        row.get::<_, Vec<u8>>(0)
                    })?,
                )
            })
            .await
            .unwrap();
        let file: crate::agent::FileAttachment = serde_json::from_slice(&file).unwrap();
        assert_eq!(file.filename, expected);
        assert_eq!(file.bytes().await.unwrap(), b"selected");
    }
}

#[tokio::test]
async fn v12_upgrade_adds_attachment_registry_without_changing_remote_evidence() {
    let (dir, store, device, call) = fixture().await;
    bind(&store, device, &call).await;
    let saved = store.remote_intent(device, call.clone()).await.unwrap();
    drop(store);
    let db = rusqlite::Connection::open(dir.path().join("state.sqlite3")).unwrap();
    db.execute_batch("DROP TABLE remote_tool_attachments; PRAGMA user_version=12;")
        .unwrap();
    drop(db);
    let store = SqliteSessionStore::open_async(dir.path().into())
        .await
        .unwrap();
    assert_eq!(
        serde_json::to_value(
            store
                .remote_operation(&call.run_id, &call.call_id)
                .await
                .unwrap()
        )
        .unwrap(),
        serde_json::to_value(Some(saved)).unwrap()
    );
    store
        .with_connection(|db| {
            assert_eq!(
                db.pragma_query_value(None, "user_version", |row| row.get::<_, i64>(0))?,
                crate::agent::session::VERSION
            );
            assert_eq!(
                db.query_row("SELECT count(*) FROM remote_tool_attachments", [], |row| {
                    row.get::<_, i64>(0)
                })?,
                0
            );
            assert_eq!(
                db.query_row("PRAGMA integrity_check", [], |row| row.get::<_, String>(0))?,
                "ok"
            );
            Ok(())
        })
        .await
        .unwrap();
    drop(store);
    SqliteSessionStore::open_async(dir.path().into())
        .await
        .unwrap();
}

#[tokio::test]
async fn intent_requires_provenance_and_claims_dispatch_only_once() {
    let (_dir, store, device, call) = fixture().await;
    assert!(store.remote_intent(device, call.clone()).await.is_err());
    bind(&store, device, &call).await;
    let revision = store.view_revision().await.unwrap();
    let saved = store.remote_intent(device, call.clone()).await.unwrap();
    assert_eq!(saved.state, OperationState::NotSent);
    assert!(store.view_revision().await.unwrap() > revision);
    store.remote_intent(device, call.clone()).await.unwrap();
    assert!(store.remote_dispatch(device, call.clone()).await.unwrap());
    assert!(!store.remote_dispatch(device, call.clone()).await.unwrap());
    assert_eq!(
        store
            .remote_operation(&call.run_id, &call.call_id)
            .await
            .unwrap()
            .unwrap()
            .state,
        OperationState::Unknown
    );
    for changed in 0..5 {
        let mut different = call.clone();
        let mut credential = device;
        match changed {
            0 => different.arguments = json!({"cmd":"second effect"}),
            1 => different.environment.generation = Uuid::new_v4(),
            2 => different.session_id = SessionId::new("wrong"),
            3 => credential = Uuid::new_v4(),
            _ => different.deadline += chrono::Duration::seconds(1),
        }
        assert!(
            store
                .remote_intent(credential, different.clone())
                .await
                .is_err()
        );
        assert!(store.remote_dispatch(credential, different).await.is_err());
    }
}

#[tokio::test]
async fn child_intent_rejects_wrong_parent_and_stale_parent_generation() {
    use crate::agent::session::SessionStore;
    for stale in [false, true] {
        let (_dir, store, device, mut call) = fixture().await;
        let (_, child) = store.load_run(&call.run_id).await.unwrap().unwrap();
        let parent = Session::new(SessionId::new("parent"));
        store.save(&parent).await.unwrap();
        let parent_generation = if stale {
            "old-generation".into()
        } else {
            parent.generation().to_owned()
        };
        let parent_id = if stale { "parent" } else { "another-parent" };
        let child_id = format!("{}fixture", crate::agent::subagents::PREFIX);
        let mut value = serde_json::to_value(child).unwrap();
        value["id"] = json!(child_id);
        let child: Session = serde_json::from_value(value).unwrap();
        store.save(&child).await.unwrap();
        let id = call.run_id.clone();
        store.with_connection(move |db| {
            db.execute_batch("CREATE TABLE subagent_sessions(id TEXT PRIMARY KEY,parent TEXT,generation TEXT,payload BLOB)")?;
            db.execute("INSERT INTO subagent_sessions VALUES(?1,?2,?3,'{}')", rusqlite::params![child_id,parent_id,parent_generation])?;
            let bytes:Vec<u8> = db.query_row("SELECT payload FROM runs WHERE id=?1", [&id], |r|r.get(0))?;
            let mut value:serde_json::Value=serde_json::from_slice(&bytes)?;
            value["session_id"]=json!(child_id);
            db.execute("UPDATE runs SET session_id=?2,payload=?3 WHERE id=?1",rusqlite::params![id,child_id,serde_json::to_vec(&value)?])?;
            Ok(())
        }).await.unwrap();
        call.session_id = parent.id().clone();
        bind(&store, device, &call).await;
        assert!(store.remote_intent(device, call).await.is_err());
    }
}

#[tokio::test]
async fn unknown_survives_restart_and_late_result_never_resumes_run() {
    let (dir, store, device, call) = fixture().await;
    bind(&store, device, &call).await;
    store.remote_intent(device, call.clone()).await.unwrap();
    store.remote_dispatch(device, call.clone()).await.unwrap();
    store
        .remote_receipt(device, receipt(&call, OperationState::Accepted))
        .await
        .unwrap();
    store
        .remote_receipt(device, receipt(&call, OperationState::Running))
        .await
        .unwrap();
    store
        .remote_disconnect(call.environment.clone())
        .await
        .unwrap();
    let run_before =
        serde_json::to_value(store.load_run(&call.run_id).await.unwrap().unwrap().0).unwrap();
    drop(store);
    let store = SqliteSessionStore::open_async(dir.path().into())
        .await
        .unwrap();
    assert_eq!(
        store
            .remote_intent(device, call.clone())
            .await
            .unwrap()
            .state,
        OperationState::Unknown
    );
    assert!(!store.remote_dispatch(device, call.clone()).await.unwrap());
    let mut done = receipt(&call, OperationState::Completed);
    done.result = Some(json!({"exit_code":0,"effect":"once"}).into());
    assert!(
        store
            .remote_receipt(Uuid::new_v4(), done.clone())
            .await
            .is_err()
    );
    store.remote_receipt(device, done.clone()).await.unwrap();
    store.remote_receipt(device, done.clone()).await.unwrap();
    assert_eq!(
        serde_json::to_value(store.load_run(&call.run_id).await.unwrap().unwrap().0).unwrap(),
        run_before
    );
    assert_eq!(
        store
            .remote_operation(&call.run_id, &call.call_id)
            .await
            .unwrap()
            .unwrap()
            .result
            .unwrap()
            .output["effect"],
        "once"
    );
    drop(store);
    let store = SqliteSessionStore::open_async(dir.path().into())
        .await
        .unwrap();
    assert_eq!(
        store
            .remote_intent(device, call.clone())
            .await
            .unwrap()
            .state,
        OperationState::Completed
    );
    assert!(!store.remote_dispatch(device, call.clone()).await.unwrap());
    store
        .remote_disconnect(call.environment.clone())
        .await
        .unwrap();
    assert_eq!(
        store
            .remote_operation(&call.run_id, &call.call_id)
            .await
            .unwrap()
            .unwrap()
            .state,
        OperationState::Completed
    );
    done.result = Some(json!({"effect":"forged"}).into());
    assert!(store.remote_receipt(device, done).await.is_err());
}

#[tokio::test]
async fn malformed_or_unsent_receipts_cannot_replace_evidence() {
    let (_dir, store, device, call) = fixture().await;
    bind(&store, device, &call).await;
    store.remote_intent(device, call.clone()).await.unwrap();
    assert!(
        store
            .remote_receipt(device, receipt(&call, OperationState::Running))
            .await
            .is_err()
    );
    store.remote_dispatch(device, call.clone()).await.unwrap();
    let mut bad = receipt(&call, OperationState::Accepted);
    bad.arguments_hash = "0".repeat(64);
    assert!(store.remote_receipt(device, bad).await.is_err());
    assert!(
        store
            .remote_receipt(device, receipt(&call, OperationState::Completed))
            .await
            .is_err()
    );
    let mut changed = receipt(&call, OperationState::Accepted);
    changed.invocation.environment.generation = Uuid::new_v4();
    assert!(store.remote_receipt(device, changed).await.is_err());
    store
        .remote_receipt(device, receipt(&call, OperationState::Running))
        .await
        .unwrap();
    store
        .remote_receipt(device, receipt(&call, OperationState::Accepted))
        .await
        .unwrap();
    assert_eq!(
        store
            .remote_operation(&call.run_id, &call.call_id)
            .await
            .unwrap()
            .unwrap()
            .state,
        OperationState::Running
    );
}

#[tokio::test]
async fn storage_failure_never_grants_dispatch_or_partially_records_intent() {
    for full in [false, true] {
        let (_dir, store, device, call) =
            fixture_with_args(json!({"cmd":"x".repeat(120_000)})).await;
        bind(&store, device, &call).await;
        // A bounded invocation larger than SQLite's remaining free pages forces SQLITE_FULL.
        store
            .with_connection(move |db| {
                if full {
                    let pages: i64 = db.pragma_query_value(None, "page_count", |r| r.get(0))?;
                    db.pragma_update(None, "max_page_count", pages)?;
                } else {
                    db.pragma_update(None, "query_only", true)?;
                }
                Ok(())
            })
            .await
            .unwrap();
        let error = store.remote_intent(device, call.clone()).await.unwrap_err();
        assert_eq!(
            error
                .downcast_ref::<rusqlite::Error>()
                .unwrap()
                .sqlite_error_code(),
            Some(if full {
                rusqlite::ErrorCode::DiskFull
            } else {
                rusqlite::ErrorCode::ReadOnly
            })
        );
        assert!(
            store
                .remote_operation(&call.run_id, &call.call_id)
                .await
                .unwrap()
                .is_none()
        );
    }
}

#[tokio::test]
async fn gateway_recovery_marks_inflight_evidence_unknown_and_keeps_unsent_intents() {
    let (dir, store, device, call) = fixture().await;
    bind(&store, device, &call).await;
    store.remote_intent(device, call.clone()).await.unwrap();
    drop(store);
    let store = SqliteSessionStore::open_async(dir.path().into())
        .await
        .unwrap();
    store.remote_recover().await.unwrap();
    assert_eq!(
        store
            .remote_operation(&call.run_id, &call.call_id)
            .await
            .unwrap()
            .unwrap()
            .state,
        OperationState::NotSent
    );
    store.remote_dispatch(device, call.clone()).await.unwrap();
    store
        .remote_receipt(device, receipt(&call, OperationState::Running))
        .await
        .unwrap();
    drop(store);
    let store = SqliteSessionStore::open_async(dir.path().into())
        .await
        .unwrap();
    store.remote_recover().await.unwrap();
    assert_eq!(
        store
            .remote_operation(&call.run_id, &call.call_id)
            .await
            .unwrap()
            .unwrap()
            .state,
        OperationState::Unknown
    );
    assert!(!store.remote_dispatch(device, call).await.unwrap());
}

#[tokio::test]
async fn cancelled_run_cannot_dispatch_a_previously_saved_intent() {
    let (_dir, store, device, call) = fixture().await;
    bind(&store, device, &call).await;
    store.remote_intent(device, call.clone()).await.unwrap();
    store.cancel_run(&call.run_id).await.unwrap();
    assert!(store.remote_dispatch(device, call).await.is_err());
}

#[tokio::test]
async fn unknown_commit_acknowledgement_cannot_grant_another_send() {
    let (_dir, store, device, call) = fixture().await;
    bind(&store, device, &call).await;
    store.remote_intent(device, call.clone()).await.unwrap();
    // Losing the caller's response after commit must not reopen the dispatch gate.
    let _lost_ack = store.remote_dispatch(device, call.clone()).await.unwrap();
    assert!(!store.remote_dispatch(device, call.clone()).await.unwrap());
    assert_eq!(
        store
            .remote_operation(&call.run_id, &call.call_id)
            .await
            .unwrap()
            .unwrap()
            .state,
        OperationState::Unknown
    );
}

#[tokio::test]
async fn run_observer_sees_evidence_without_changing_execution_checkpoint() {
    let (_dir, store, device, call) = fixture().await;
    bind(&store, device, &call).await;
    store.remote_intent(device, call.clone()).await.unwrap();
    store.remote_dispatch(device, call.clone()).await.unwrap();
    let view = store.run_view(&call.run_id).await.unwrap();
    assert_eq!(view.remote_operations[0]["state"], "unknown");
    assert_eq!(view.remote_operations[0]["tool_id"], "exec");
    assert_eq!(
        view.remote_operations[0]["generation"],
        call.environment.generation.to_string()
    );
    assert!(view.remote_operations[0].get("arguments").is_none());
}

#[tokio::test]
async fn runtime_reconciliation_refreshes_old_uncertain_effects_outside_the_recent_window() {
    let (_dir, store, device, call) = fixture().await;
    bind(&store, device, &call).await;
    store.remote_intent(device, call.clone()).await.unwrap();
    store.remote_dispatch(device, call.clone()).await.unwrap();
    let run = call.run_id.clone();
    store.with_connection(move |db| {
        for index in 0..260 {
            db.execute(
                "INSERT INTO remote_operations (run_id,call_id,device_id,connection_id,generation,payload) SELECT run_id,?2,device_id,connection_id,generation,CAST(json_set(CAST(payload AS TEXT),'$.state','completed','$.invocation.call_id',?2) AS BLOB) FROM remote_operations WHERE run_id=?1 AND call_id='call'",
                rusqlite::params![run,format!("newer_{index}")],
            )?;
        }
        Ok(())
    }).await.unwrap();
    let mut session = Session::new(call.session_id.clone());
    let initial = store.remote_reconciliation(&session).await.unwrap();
    assert_eq!(initial.len(), 257);
    assert!(
        initial
            .iter()
            .any(|operation| operation["call_id"] == "call" && operation["state"] == "unknown")
    );
    assert!(
        initial
            .iter()
            .all(|operation| operation.get("arguments").is_none())
    );
    session.record_remote_reconciliation(initial);
    session = serde_json::from_slice(&serde_json::to_vec(&session).unwrap()).unwrap();
    let mut completed = receipt(&call, OperationState::Completed);
    completed.result = Some(json!({"stdout":"done"}).into());
    store.remote_receipt(device, completed).await.unwrap();
    let updated = store.remote_reconciliation(&session).await.unwrap();
    assert_eq!(updated.len(), 257);
    assert!(
        updated
            .iter()
            .any(|operation| operation["call_id"] == "call" && operation["state"] == "completed")
    );
    session.record_remote_reconciliation(updated);
    let settled = store.remote_reconciliation(&session).await.unwrap();
    assert_eq!(settled.len(), 256);
    assert!(
        !settled
            .iter()
            .any(|operation| operation["call_id"] == "call")
    );
    assert_eq!(
        store
            .run_view(&call.run_id)
            .await
            .unwrap()
            .remote_operations
            .len(),
        256
    );
}

#[tokio::test]
async fn remote_intent_refuses_replayable_tool_checkpoint() {
    let (_dir, store, device, call) = fixture().await;
    bind(&store, device, &call).await;
    let id = call.run_id.clone();
    store.with_connection(move |db| {
        db.execute("UPDATE tool_executions SET payload=CAST(json_set(CAST(payload AS TEXT),'$.replay','Safe') AS BLOB) WHERE run_id=?1",[id])?;
        Ok(())
    }).await.unwrap();
    assert!(store.remote_intent(device, call).await.is_err());
}

#[tokio::test]
async fn late_result_for_terminal_run_only_updates_evidence() {
    let (_dir, store, device, call) = fixture().await;
    bind(&store, device, &call).await;
    store.remote_intent(device, call.clone()).await.unwrap();
    store.remote_dispatch(device, call.clone()).await.unwrap();
    let (mut run, session) = store.load_run(&call.run_id).await.unwrap().unwrap();
    let previous = run.revision;
    run.revision += 1;
    run.phase = RunPhase::Failed {
        reason: "environment unavailable".into(),
    };
    store
        .commit_step(previous, &session, &run, None)
        .await
        .unwrap();
    let original = serde_json::to_value(&run).unwrap();
    let mut done = receipt(&call, OperationState::Completed);
    done.result = Some(json!({"late":true}).into());
    store.remote_receipt(device, done).await.unwrap();
    assert_eq!(
        serde_json::to_value(store.load_run(&call.run_id).await.unwrap().unwrap().0).unwrap(),
        original
    );
    assert_eq!(
        store
            .remote_operation(&call.run_id, &call.call_id)
            .await
            .unwrap()
            .unwrap()
            .state,
        OperationState::Completed
    );
}

#[tokio::test]
async fn readonly_dispatch_does_not_grant_permission_to_send() {
    let (_dir, store, device, call) = fixture().await;
    bind(&store, device, &call).await;
    store.remote_intent(device, call.clone()).await.unwrap();
    store
        .with_connection(|db| {
            db.pragma_update(None, "query_only", true)?;
            Ok(())
        })
        .await
        .unwrap();
    let error = store
        .remote_dispatch(device, call.clone())
        .await
        .unwrap_err();
    assert_eq!(
        error
            .downcast_ref::<rusqlite::Error>()
            .unwrap()
            .sqlite_error_code(),
        Some(rusqlite::ErrorCode::ReadOnly)
    );
    assert_eq!(
        store
            .remote_operation(&call.run_id, &call.call_id)
            .await
            .unwrap()
            .unwrap()
            .state,
        OperationState::NotSent
    );
}

#[tokio::test]
async fn v11_migration_is_atomic_and_preserves_run_and_history() {
    let (dir, store, _device, call) = fixture().await;
    let original = serde_json::to_value(store.load_run(&call.run_id).await.unwrap()).unwrap();
    drop(store);
    let db = rusqlite::Connection::open(dir.path().join("state.sqlite3")).unwrap();
    db.execute_batch(
        "DROP TABLE remote_tool_attachments; DROP TABLE remote_operations; DROP TABLE remote_bindings; PRAGMA user_version=11;",
    )
    .unwrap();
    drop(db);
    let store = SqliteSessionStore::open_async(dir.path().into())
        .await
        .unwrap();
    assert_eq!(
        serde_json::to_value(store.load_run(&call.run_id).await.unwrap()).unwrap(),
        original
    );
    store
        .with_connection(|db| {
            assert_eq!(
                db.pragma_query_value(None, "user_version", |r| r.get::<_, i64>(0))?,
                crate::agent::session::VERSION
            );
            assert_eq!(
                db.query_row("PRAGMA integrity_check", [], |r| r.get::<_, String>(0))?,
                "ok"
            );
            Ok(())
        })
        .await
        .unwrap();
}

#[tokio::test]
async fn failed_v12_migration_rolls_back_new_tables_and_version() {
    let (dir, store, _device, call) = fixture().await;
    drop(store);
    let db = rusqlite::Connection::open(dir.path().join("state.sqlite3")).unwrap();
    db.execute_batch(
        "DROP TABLE remote_tool_attachments; DROP TABLE remote_operations; DROP TABLE remote_bindings; PRAGMA user_version=11;
        CREATE TRIGGER view_remote_bindings_INSERT AFTER INSERT ON sessions BEGIN SELECT 1; END;",
    )
    .unwrap();
    drop(db);
    assert!(
        SqliteSessionStore::open_async(dir.path().into())
            .await
            .is_err()
    );
    let db = rusqlite::Connection::open(dir.path().join("state.sqlite3")).unwrap();
    assert_eq!(
        db.pragma_query_value(None, "user_version", |r| r.get::<_, i64>(0))
            .unwrap(),
        11
    );
    assert_eq!(db.query_row("SELECT count(*) FROM sqlite_master WHERE name IN ('remote_bindings','remote_operations')",[],|r|r.get::<_,i64>(0)).unwrap(),0);
    assert_eq!(
        db.query_row(
            "SELECT count(*) FROM runs WHERE id=?1",
            [call.run_id],
            |r| r.get::<_, i64>(0)
        )
        .unwrap(),
        1
    );
}
