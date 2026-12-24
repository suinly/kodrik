use super::{config::RemoteConfig, local::LocalEnvironment, protocol::*};
use crate::agent::session::SessionId;
use serde_json::json;
use std::{collections::HashMap, time::Duration};
use uuid::Uuid;

fn config(dir: &std::path::Path, shell: bool) -> RemoteConfig {
    RemoteConfig {
        credential: None,
        server: reqwest::Url::parse("https://example.invalid/kodrik/").unwrap(),
        credential_file: dir.join("device"),
        label: "Test laptop".into(),
        allow_shell: shell,
        skills: vec![],
        config_file: None,
        mcp: HashMap::new(),
        optional_mcp: vec![],
    }
}
fn invocation(tool: &str, args: serde_json::Value) -> Invocation {
    Invocation {
        environment: EnvironmentKey {
            connection_id: Uuid::new_v4(),
            generation: Uuid::new_v4(),
        },
        session_id: SessionId::new(Uuid::new_v4().to_string()),
        run_id: Uuid::new_v4().to_string(),
        call_id: "call".into(),
        tool_id: tool.into(),
        arguments: args,
        deadline: chrono::Utc::now() + chrono::Duration::seconds(60),
    }
}

#[tokio::test]
async fn project_inspection_works_with_shell_disabled() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join("src")).unwrap();
    for (path, text) in [
        ("src/sample.txt", "before\r\nneedle α\r\nneedle β\n"),
        ("src/.env.local", "needle secret"),
        ("outside.txt", "needle outside filter"),
    ] {
        std::fs::write(dir.path().join(path), text).unwrap();
    }
    #[cfg(unix)]
    let _outside = {
        let outside = tempfile::tempdir().unwrap();
        std::fs::write(outside.path().join("secret.txt"), "needle symlink target").unwrap();
        std::os::unix::fs::symlink(outside.path(), dir.path().join("src/link")).unwrap();
        std::os::unix::fs::symlink(
            outside.path().join("secret.txt"),
            dir.path().join("src/link.txt"),
        )
        .unwrap();
        outside
    };
    let env = LocalEnvironment::open(&config(dir.path(), false), dir.path())
        .await
        .unwrap();
    let mut call = invocation(
        "read_file",
        json!({"path":"src/sample.txt", "start_line":2,"end_line":2}),
    );
    env.attach(
        Uuid::new_v4(),
        call.environment.clone(),
        call.session_id.clone(),
    )
    .await
    .unwrap();
    let receipt = env.execute(call.clone()).await.unwrap();
    assert_eq!(receipt.result.unwrap().output["text"], "needle α\r\n");
    call.tool_id = "search_files".into();
    call.call_id = "content".into();
    call.arguments = json!({"query":"needle","path":"src","limit":1});
    let output = env
        .execute(call.clone())
        .await
        .unwrap()
        .result
        .unwrap()
        .output;
    assert_eq!(
        output["matches"],
        json!([{"path":"src/sample.txt","line":2,"snippet":"needle α"}])
    );
    assert_eq!(output["truncated"], true);
    call.call_id = "all-content".into();
    call.arguments = json!({"query":"needle","path":"src"});
    let output = env
        .execute(call.clone())
        .await
        .unwrap()
        .result
        .unwrap()
        .output;
    assert_eq!(
        output["matches"],
        json!([
            {"path":"src/sample.txt","line":2,"snippet":"needle α"},
            {"path":"src/sample.txt","line":3,"snippet":"needle β"}
        ])
    );
    assert_eq!(output["truncated"], false);
    call.call_id = "name".into();
    call.arguments = json!({"query":"sample","mode":"name"});
    assert_eq!(
        env.execute(call.clone())
            .await
            .unwrap()
            .result
            .unwrap()
            .output["matches"],
        json!([{"path":"src/sample.txt"}])
    );
    call.call_id = "scope".into();
    call.arguments = json!({"query":"needle","path":".."});
    assert!(env.execute(call.clone()).await.is_err());
    call.call_id = "shell".into();
    call.tool_id = "exec_command".into();
    call.arguments = json!({"cmd":"pwd"});
    assert!(env.execute(call).await.is_err());
    env.close().await.unwrap();
}

#[tokio::test]
async fn shell_external_workdir_and_missing_directory_return_receipts() {
    let dir = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    let env = LocalEnvironment::open(&config(dir.path(), true), dir.path())
        .await
        .unwrap();
    let mut call = invocation(
        "exec_command",
        json!({"cmd":"pwd", "workdir":outside.path()}),
    );
    env.attach(
        Uuid::new_v4(),
        call.environment.clone(),
        call.session_id.clone(),
    )
    .await
    .unwrap();
    let receipt = env.execute(call.clone()).await.unwrap();
    assert_eq!(receipt.state, OperationState::Completed);
    let output = receipt.result.unwrap().output;
    assert_eq!(output["exit_code"], 0);
    assert_eq!(
        output["stdout"].as_str().unwrap().trim(),
        outside.path().canonicalize().unwrap().to_str().unwrap()
    );
    call.call_id = "missing-directory".into();
    call.arguments["workdir"] = json!(outside.path().join("missing"));
    let receipt = env.execute(call.clone()).await.unwrap();
    assert_eq!(receipt.state, OperationState::Completed);
    assert!(receipt.result.unwrap().output["error"].is_string());
    call.call_id = "after-missing-directory".into();
    call.arguments["workdir"] = serde_json::Value::Null;
    assert_eq!(
        env.execute(call).await.unwrap().result.unwrap().output["exit_code"],
        0
    );
    env.close().await.unwrap();
}

#[cfg(unix)]
#[tokio::test]
async fn background_job_receipt_is_not_replayed_and_lease_close_stops_group() {
    let dir = tempfile::tempdir().unwrap();
    let env = LocalEnvironment::open(&config(dir.path(), true), dir.path())
        .await
        .unwrap();
    let mut call = invocation(
        "exec_command",
        json!({
            "cmd":"echo $$ > group; printf x >> launches; sleep 60", "background":true, "timeout_ms":60_000,
        }),
    );
    env.attach(
        Uuid::new_v4(),
        call.environment.clone(),
        call.session_id.clone(),
    )
    .await
    .unwrap();
    let first = env.execute(call.clone()).await.unwrap();
    let id = first.result.unwrap().output["job_id"].clone();
    assert!(id.is_string());
    assert_eq!(env.background_jobs(&call.session_id).active, 1);
    assert_eq!(env.background_jobs(&SessionId::new("other")).active, 0);
    let duplicate = env.execute(call.clone()).await.unwrap();
    assert_eq!(duplicate.result.unwrap().output["job_id"], id);
    assert_eq!(env.background_jobs(&call.session_id).active, 1);
    tokio::time::timeout(Duration::from_secs(3), async {
        while !dir.path().join("launches").exists() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    call.call_id = "status".into();
    call.tool_id = "exec_job".into();
    call.arguments = json!({"job_id":id,"action":"status"});
    assert_eq!(
        env.execute(call.clone())
            .await
            .unwrap()
            .result
            .unwrap()
            .output["status"],
        "running"
    );
    env.close().await.unwrap();
    assert_eq!(env.background_jobs(&call.session_id).active, 0);
    assert_eq!(
        std::fs::read_to_string(dir.path().join("launches")).unwrap(),
        "x"
    );
    let pid: i32 = std::fs::read_to_string(dir.path().join("group"))
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    assert_eq!(unsafe { libc::kill(-pid, 0) }, -1);
    assert_eq!(
        std::io::Error::last_os_error().raw_os_error(),
        Some(libc::ESRCH)
    );
    assert!(env.execute(call).await.is_err());
}

#[cfg(unix)]
#[tokio::test]
async fn background_job_can_be_stopped_from_its_own_device_dialogue() {
    let dir = tempfile::tempdir().unwrap();
    let env = LocalEnvironment::open(&config(dir.path(), true), dir.path())
        .await
        .unwrap();
    let call = invocation("exec_command", json!({"cmd":"sleep 30", "background":true}));
    env.attach(
        Uuid::new_v4(),
        call.environment.clone(),
        call.session_id.clone(),
    )
    .await
    .unwrap();
    let output = env
        .execute(call.clone())
        .await
        .unwrap()
        .result
        .unwrap()
        .output;
    let id = serde_json::from_value(output["job_id"].clone()).unwrap();
    assert!(!env.stop_background_job(&SessionId::new("other"), id));
    assert!(env.stop_background_job(&call.session_id, id));
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let jobs = env.background_jobs(&call.session_id);
            if jobs.active == 0 {
                assert_eq!(jobs.updates[&id]["status"], "stopped");
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    assert!(!env.stop_background_job(&call.session_id, id));
    env.close().await.unwrap();
}

#[tokio::test]
async fn selected_text_artifact_requires_scoped_invocation_and_current_generation() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("report.txt"), "selected output").unwrap();
    let env = LocalEnvironment::open(&config(dir.path(), false), dir.path())
        .await
        .unwrap();
    let call = invocation(
        "read_file",
        json!({"path":"report.txt","save_attachment":true}),
    );
    env.attach(
        Uuid::new_v4(),
        call.environment.clone(),
        call.session_id.clone(),
    )
    .await
    .unwrap();
    let result = env.execute(call.clone()).await.unwrap().result.unwrap();
    assert_eq!(result.output["text"], "selected output");
    assert_eq!(result.output["attachment_requested"], true);
    let mut stale = call.clone();
    stale.call_id = "stale".into();
    stale.environment.generation = Uuid::new_v4();
    assert!(env.execute(stale).await.is_err());
    let mut unknown = call;
    unknown.call_id = "unknown".into();
    unknown.arguments["server_path"] = json!("/etc/passwd");
    assert!(env.execute(unknown).await.is_err());
    env.close().await.unwrap();
}

#[tokio::test]
async fn only_selected_skills_and_their_own_resources_are_exposed() {
    let data = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let local = data.path().join("skills");
    let shared = data.path().join("home");
    for (root, name, description) in [
        (&local, "review", "personal"),
        (&shared, "review", "shared"),
        (&shared, "other", "not selected"),
    ] {
        let skill = root.join(name);
        std::fs::create_dir_all(&skill).unwrap();
        std::fs::write(
            skill.join("SKILL.md"),
            format!("---\nname: {name}\ndescription: {description}\n---\n"),
        )
        .unwrap();
        std::fs::write(skill.join("notes.txt"), description).unwrap();
    }
    let mut cfg = config(data.path(), false);
    let env = LocalEnvironment::open_with_skills(&cfg, project.path(), &local, Some(&shared))
        .await
        .unwrap();
    assert!(env.manifest().unwrap().skills.is_empty());
    env.close().await.unwrap();
    cfg.skills = vec!["review".into(), "self-update".into()];
    let env = LocalEnvironment::open_with_skills(&cfg, project.path(), &local, Some(&shared))
        .await
        .unwrap();
    let manifest = env.manifest().unwrap();
    assert_eq!(
        manifest
            .skills
            .iter()
            .map(|skill| skill.name.as_str())
            .collect::<Vec<_>>(),
        ["review", "self-update"]
    );
    assert_eq!(manifest.skills[0].description, "personal");
    let mut call = invocation(
        "read_file",
        json!({"path": local.canonicalize().unwrap().join("review/notes.txt")}),
    );
    env.attach(
        Uuid::new_v4(),
        call.environment.clone(),
        call.session_id.clone(),
    )
    .await
    .unwrap();
    let result = env.execute(call.clone()).await.unwrap().result.unwrap();
    assert_eq!(result.output["text"], "personal");
    call.call_id = "other".into();
    call.arguments["path"] = json!(shared.canonicalize().unwrap().join("other/notes.txt"));
    let result = env.execute(call).await.unwrap().result.unwrap();
    assert_eq!(result.output["error"], "Path outside selected roots");
    env.close().await.unwrap();
}

#[tokio::test]
async fn remote_image_reads_outside_project_without_expanding_text_reads() {
    let project = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    let path = outside.path().join("screenshot.png");
    let bytes = crate::agent::image::tests::sample(image::ImageFormat::Png);
    std::fs::write(&path, &bytes).unwrap();
    let env = LocalEnvironment::open(&config(project.path(), false), project.path())
        .await
        .unwrap();
    let mut call = invocation("view_image", json!({"path":path}));
    env.attach(
        Uuid::new_v4(),
        call.environment.clone(),
        call.session_id.clone(),
    )
    .await
    .unwrap();
    let result = env.execute(call.clone()).await.unwrap().result.unwrap();
    assert_eq!(result.output, json!({"path":path,"width":2,"height":3}));
    assert_eq!(result.images.len(), 1);
    assert_eq!(
        result.images[0].data_url,
        crate::agent::Image::from_bytes(&bytes).unwrap().data_url
    );

    let mut text = call.clone();
    text.call_id = "text".into();
    text.tool_id = "read_file".into();
    let result = env.execute(text).await.unwrap().result.unwrap();
    assert_eq!(result.output["error"], "Path outside selected roots");

    std::fs::OpenOptions::new()
        .write(true)
        .open(&path)
        .unwrap()
        .set_len((super::local::LOCAL_IMAGE_BYTES + 1) as u64)
        .unwrap();
    call.call_id = "oversized".into();
    let result = env.execute(call).await.unwrap().result.unwrap();
    assert_eq!(result.output["error"], "Image exceeds 10 MiB");
    assert!(result.images.is_empty());
    env.close().await.unwrap();
}

#[tokio::test]
async fn skills_are_read_on_laptop_and_changed_catalog_requires_explicit_refresh() {
    let dir = tempfile::tempdir().unwrap();
    let skills = dir.path().join("skills");
    let skill = skills.join("review");
    std::fs::create_dir_all(&skill).unwrap();
    std::fs::write(
        skill.join("SKILL.md"),
        "---\nname: review\ndescription: local review\n---\nRead resource.txt",
    )
    .unwrap();
    std::fs::write(dir.path().join("resource.txt"), "laptop resource").unwrap();
    let mut cfg = config(dir.path(), true);
    cfg.skills = vec!["review".into()];
    let env = LocalEnvironment::open_with_skills(&cfg, dir.path(), &skills, None)
        .await
        .unwrap();
    let call = invocation("read_file", json!({"path":"resource.txt"}));
    env.attach(
        Uuid::new_v4(),
        call.environment.clone(),
        call.session_id.clone(),
    )
    .await
    .unwrap();
    assert_eq!(
        env.execute(call.clone())
            .await
            .unwrap()
            .result
            .unwrap()
            .output["text"],
        "laptop resource"
    );
    std::fs::write(skill.join("SKILL.md"), "changed catalog").unwrap();
    let saved = env.execute(call.clone()).await;
    let mut changed = call;
    changed.call_id = "changed-skill".into();
    changed.arguments = json!({"path":skill.join("SKILL.md")});
    let result = env.execute(changed).await;
    env.close().await.unwrap();
    assert_eq!(
        saved.unwrap().result.unwrap().output["text"],
        "laptop resource"
    );
    assert!(
        result.is_err(),
        "changed skill was silently served under the previous manifest"
    );
    std::fs::write(
        skill.join("SKILL.md"),
        "---\nname: review\ndescription: updated local review\n---\nUpdated instructions",
    )
    .unwrap();
    std::fs::write(dir.path().join("AGENTS.md"), "New laptop instructions").unwrap();
    let refreshed = LocalEnvironment::open_with_skills(&cfg, dir.path(), &skills, None)
        .await
        .unwrap();
    assert_ne!(
        env.manifest().unwrap().skills[0].content_hash,
        refreshed.manifest().unwrap().skills[0].content_hash
    );
    let fresh_call = invocation("read_file", json!({"path":"AGENTS.md"}));
    refreshed
        .attach(
            Uuid::new_v4(),
            fresh_call.environment.clone(),
            fresh_call.session_id.clone(),
        )
        .await
        .unwrap();
    assert_eq!(
        refreshed
            .execute(fresh_call)
            .await
            .unwrap()
            .result
            .unwrap()
            .output["text"],
        "New laptop instructions"
    );
    refreshed.close().await.unwrap();
}

#[tokio::test]
async fn optional_mcp_failure_is_visible_without_credentials() {
    let dir = tempfile::tempdir().unwrap();
    let mut cfg = config(dir.path(), false);
    cfg.mcp.insert(
        "notes".into(),
        crate::config::McpServerConfig::Http {
            oauth: None,
            url: "http://127.0.0.1:1/secret-url".into(),
            headers: HashMap::from([("Authorization".into(), "secret-header".into())]),
        },
    );
    cfg.optional_mcp = vec!["notes".into()];
    let env = LocalEnvironment::open(&cfg, dir.path()).await.unwrap();
    let manifest = serde_json::to_string(&env.manifest().unwrap()).unwrap();
    env.close().await.unwrap();
    assert!(manifest.contains("notes"));
    assert!(manifest.contains("unavailable"));
    assert!(!manifest.contains("secret-url"));
    assert!(!manifest.contains("secret-header"));
}

#[tokio::test]
async fn local_effect_is_once_across_retry_restart_and_changed_arguments() {
    let dir = tempfile::tempdir().unwrap();
    let cfg = config(dir.path(), true);
    let env = LocalEnvironment::open(&cfg, dir.path()).await.unwrap();
    let call = invocation("exec_command", json!({"cmd":"echo effect >> count; pwd"}));
    env.attach(
        Uuid::new_v4(),
        call.environment.clone(),
        call.session_id.clone(),
    )
    .await
    .unwrap();
    let done = env.execute(call.clone()).await.unwrap();
    assert_eq!(done.state, OperationState::Completed);
    assert_eq!(done.result.unwrap().output["exit_code"], 0);
    env.execute(call.clone()).await.unwrap();
    let mut changed = call.clone();
    changed.arguments = json!({"cmd":"echo different >> count"});
    assert!(env.execute(changed).await.is_err());
    assert_eq!(
        std::fs::read_to_string(dir.path().join("count")).unwrap(),
        "effect\n"
    );
    env.acknowledge(call.clone()).await.unwrap();
    env.close().await.unwrap();
    assert!(
        env.execute(invocation("exec_command", json!({"cmd":"true"})))
            .await
            .is_err()
    );
    drop(env);
    let env = LocalEnvironment::open(&cfg, dir.path()).await.unwrap();
    env.attach(
        Uuid::new_v4(),
        call.environment.clone(),
        call.session_id.clone(),
    )
    .await
    .unwrap();
    // A different credential cannot recover the old call's authority.
    assert!(env.execute(call).await.is_err());
    env.close().await.unwrap();
}
#[cfg(unix)]
#[tokio::test]
async fn read_and_patch_cannot_choose_a_new_root_or_follow_symlinks() {
    let dir = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("input"), "local").unwrap();
    std::fs::write(outside.path().join("secret"), "private").unwrap();
    std::os::unix::fs::symlink(outside.path(), dir.path().join("link")).unwrap();
    let env = LocalEnvironment::open(&config(dir.path(), true), dir.path())
        .await
        .unwrap();
    let mut call = invocation("read_file", json!({"path":"input"}));
    env.attach(
        Uuid::new_v4(),
        call.environment.clone(),
        call.session_id.clone(),
    )
    .await
    .unwrap();
    assert_eq!(
        env.execute(call.clone())
            .await
            .unwrap()
            .result
            .unwrap()
            .output["text"],
        "local"
    );
    for path in [
        "../secret".to_owned(),
        "link/secret".into(),
        outside.path().join("secret").to_str().unwrap().into(),
    ] {
        call.call_id = Uuid::new_v4().to_string();
        call.arguments = json!({"path":path});
        let result = env.execute(call.clone()).await;
        assert!(
            result.is_err()
                || result
                    .unwrap()
                    .result
                    .unwrap()
                    .output
                    .get("error")
                    .is_some()
        );
    }
    call.call_id = Uuid::new_v4().to_string();
    call.tool_id = "apply_patch".into();
    call.arguments = json!({"patch":"*** Begin Patch\n*** Add File: owned\n+yes\n*** End Patch","workdir":outside.path()});
    let refused = env.execute(call.clone()).await.unwrap();
    assert_eq!(refused.state, OperationState::Completed);
    assert!(refused.result.unwrap().output["error"].is_string());
    assert!(!outside.path().join("owned").exists());
    call.call_id = Uuid::new_v4().to_string();
    call.arguments["workdir"] = serde_json::Value::Null;
    env.execute(call).await.unwrap();
    assert_eq!(
        std::fs::read_to_string(dir.path().join("owned")).unwrap(),
        "yes\n"
    );
    env.close().await.unwrap();
}

#[tokio::test]
async fn directory_patch_cannot_write_to_credential_storage_inside_project() {
    let dir = tempfile::tempdir().unwrap();
    let mut cfg = config(dir.path(), false);
    cfg.credential_file = dir.path().join("private/device");
    let env = LocalEnvironment::open(&cfg, dir.path()).await.unwrap();
    let call = invocation(
        "apply_patch",
        json!({"patch":"*** Begin Patch\n*** Add File: innocent\n+yes\n*** Add File: private/device.directory-grants/forged\n+forged\n*** End Patch"}),
    );
    env.attach(
        Uuid::new_v4(),
        call.environment.clone(),
        call.session_id.clone(),
    )
    .await
    .unwrap();
    let result = env.execute(call).await.unwrap().result.unwrap().output;
    assert!(result["error"].is_string(), "{result}");
    assert!(!dir.path().join("innocent").exists());
    assert!(
        !dir.path()
            .join("private/device.directory-grants/forged")
            .exists()
    );
    env.close().await.unwrap();
}

#[tokio::test]
async fn external_patch_approval_is_per_call_or_persistent_and_cancellable() {
    use super::local::DirectoryDecision;
    let dir = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    let target = outside.path().canonicalize().unwrap();
    let mut cfg = config(dir.path(), false);
    cfg.credential_file = dir.path().join("private/device");
    let env = LocalEnvironment::open(&cfg, dir.path()).await.unwrap();
    let (requests, mut pending) = tokio::sync::mpsc::channel(4);
    env.set_directory_requests(requests);
    let mut call = invocation("apply_patch", json!({"workdir": target}));
    let device = Uuid::new_v4();
    env.attach(device, call.environment.clone(), call.session_id.clone())
        .await
        .unwrap();
    for (file, decision) in [
        ("denied", Some(DirectoryDecision::Deny)),
        ("once", Some(DirectoryDecision::Once)),
        ("cancelled", None),
        ("always", Some(DirectoryDecision::Always)),
    ] {
        call.call_id = file.into();
        call.arguments["patch"] = json!(format!(
            "*** Begin Patch\n*** Add File: {file}\n+yes\n*** End Patch"
        ));
        let mut operation = tokio::spawn({
            let (env, call) = (env.clone(), call.clone());
            async move { env.execute(call).await.unwrap() }
        });
        let request = tokio::select! {
            request = pending.recv() => request.unwrap(),
            result = &mut operation => panic!("{file} returned before prompting: {:?}", result.unwrap().result.map(|r| r.output)),
            _ = tokio::time::sleep(Duration::from_secs(3)) => panic!("No request for {file}"),
        };
        assert_eq!(request.path, target);
        assert!(!target.join(file).exists());
        if let Some(decision) = decision {
            request.reply.send(decision).unwrap();
        } else {
            env.cancel(&call.run_id, &call.call_id).await.unwrap();
        }
        let result = tokio::time::timeout(Duration::from_secs(3), operation)
            .await
            .unwrap()
            .unwrap();
        let allowed = matches!(
            decision,
            Some(DirectoryDecision::Once | DirectoryDecision::Always)
        );
        assert_eq!(result.state, OperationState::Completed);
        assert_eq!(target.join(file).exists(), allowed);
        assert_eq!(
            result.result.unwrap().output.get("error").is_some(),
            !allowed
        );
    }
    env.close().await.unwrap();
    drop(env);
    let reopened = LocalEnvironment::open(&cfg, dir.path()).await.unwrap();
    call.environment.generation = Uuid::new_v4();
    reopened
        .attach(device, call.environment.clone(), call.session_id.clone())
        .await
        .unwrap();
    call.call_id = "after-reconnect".into();
    call.arguments["patch"] =
        json!("*** Begin Patch\n*** Add File: persisted\n+yes\n*** End Patch");
    let result = reopened.execute(call).await.unwrap();
    assert_eq!(result.state, OperationState::Completed);
    assert_eq!(
        std::fs::read_to_string(target.join("persisted")).unwrap(),
        "yes\n"
    );
    reopened.close().await.unwrap();
}

#[tokio::test]
async fn shell_disabled_and_stale_generation_never_start_an_effect() {
    let dir = tempfile::tempdir().unwrap();
    let env = LocalEnvironment::open(&config(dir.path(), false), dir.path())
        .await
        .unwrap();
    assert!(
        !env.manifest()
            .unwrap()
            .tools
            .iter()
            .any(|t| t.kind == ToolKind::Exec)
    );
    let call = invocation("exec_command", json!({"cmd":"echo no > effect"}));
    env.attach(
        Uuid::new_v4(),
        call.environment.clone(),
        call.session_id.clone(),
    )
    .await
    .unwrap();
    assert!(env.execute(call.clone()).await.is_err());
    let mut stale = call;
    stale.environment.generation = Uuid::new_v4();
    assert!(env.execute(stale).await.is_err());
    assert!(!dir.path().join("effect").exists());
    env.close().await.unwrap();
}

#[tokio::test]
async fn cancel_and_close_do_not_wait_forever_for_descendant_stdout() {
    let dir = tempfile::tempdir().unwrap();
    let env = std::sync::Arc::new(
        LocalEnvironment::open(&config(dir.path(), true), dir.path())
            .await
            .unwrap(),
    );
    let call = invocation(
        "exec_command",
        json!({"cmd":"echo ready > started; sleep 30; echo no > effect"}),
    );
    env.attach(
        Uuid::new_v4(),
        call.environment.clone(),
        call.session_id.clone(),
    )
    .await
    .unwrap();
    let task = tokio::spawn({
        let env = env.clone();
        let call = call.clone();
        async move { env.execute(call).await }
    });
    tokio::time::timeout(Duration::from_secs(5), async {
        while !dir.path().join("started").exists() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    env.cancel(&call.run_id, &call.call_id).await.unwrap();
    let receipt = tokio::time::timeout(Duration::from_secs(5), task)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert!(matches!(
        receipt.state,
        OperationState::Stopped | OperationState::Unknown
    ));
    if receipt.state == OperationState::Unknown {
        assert!(
            receipt.result.is_none(),
            "Unknown is evidence, not a completed tool result"
        );
    }
    tokio::time::timeout(Duration::from_secs(5), env.close())
        .await
        .unwrap()
        .unwrap();
    assert!(!dir.path().join("effect").exists());
}

#[tokio::test]
async fn aborted_execution_cannot_leave_close_waiting_on_an_active_slot() {
    let dir = tempfile::tempdir().unwrap();
    let env = std::sync::Arc::new(
        LocalEnvironment::open(&config(dir.path(), true), dir.path())
            .await
            .unwrap(),
    );
    let call = invocation(
        "exec_command",
        json!({"cmd":"echo yes > started; sleep 30"}),
    );
    env.attach(
        Uuid::new_v4(),
        call.environment.clone(),
        call.session_id.clone(),
    )
    .await
    .unwrap();
    let task = tokio::spawn({
        let env = env.clone();
        async move { env.execute(call).await }
    });
    tokio::time::timeout(Duration::from_secs(5), async {
        while !dir.path().join("started").exists() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    task.abort();
    let _ = task.await;
    tokio::time::timeout(Duration::from_secs(5), env.close())
        .await
        .unwrap()
        .unwrap();
}

#[tokio::test]
async fn receipt_quota_is_shared_across_open_environments_and_fails_before_effect() {
    let dir = tempfile::tempdir().unwrap();
    let env = LocalEnvironment::open(&config(dir.path(), true), dir.path())
        .await
        .unwrap();
    let db = rusqlite::Connection::open(dir.path().join("receipts/receipts.sqlite3")).unwrap();
    // Reservations count without allocating a huge test file.
    db.execute(
        "INSERT INTO receipts VALUES('other','device','run','call',X'7b7d',268435456,NULL)",
        [],
    )
    .unwrap();
    let call = invocation("exec_command", json!({"cmd":"echo no > effect"}));
    env.attach(
        Uuid::new_v4(),
        call.environment.clone(),
        call.session_id.clone(),
    )
    .await
    .unwrap();
    assert!(env.execute(call).await.is_err());
    assert!(!dir.path().join("effect").exists());
    env.close().await.unwrap();
}

#[tokio::test]
async fn deleted_journal_fails_closed_before_another_effect() {
    let dir = tempfile::tempdir().unwrap();
    let cfg = config(dir.path(), true);
    let env = LocalEnvironment::open(&cfg, dir.path()).await.unwrap();
    let call = invocation("exec_command", json!({"cmd":"echo first >> effect"}));
    let device = Uuid::new_v4();
    env.attach(device, call.environment.clone(), call.session_id.clone())
        .await
        .unwrap();
    env.execute(call.clone()).await.unwrap();
    std::fs::remove_file(dir.path().join("receipts/receipts.sqlite3")).unwrap();
    let mut next = call.clone();
    next.call_id = "next".into();
    assert!(env.execute(next).await.is_err());
    env.close().await.unwrap();
    drop(env);
    assert!(
        LocalEnvironment::open(&cfg, dir.path()).await.is_err(),
        "lost journal must require explicit reconciliation, not reset"
    );
    assert_eq!(
        std::fs::read_to_string(dir.path().join("effect")).unwrap(),
        "first\n"
    );
}

#[tokio::test]
async fn changed_ack_cannot_make_unacknowledged_evidence_evictable() {
    let dir = tempfile::tempdir().unwrap();
    let env = LocalEnvironment::open(&config(dir.path(), true), dir.path())
        .await
        .unwrap();
    let call = invocation("exec_command", json!({"cmd":"true"}));
    env.attach(
        Uuid::new_v4(),
        call.environment.clone(),
        call.session_id.clone(),
    )
    .await
    .unwrap();
    env.execute(call.clone()).await.unwrap();
    let mut changed = call;
    changed.arguments = json!({"cmd":"false"});
    assert!(env.acknowledge(changed).await.is_err());
    let db = rusqlite::Connection::open(dir.path().join("receipts/receipts.sqlite3")).unwrap();
    let ack: Option<i64> = db
        .query_row("SELECT acknowledged FROM receipts", [], |r| r.get(0))
        .unwrap();
    assert_eq!(ack, None);
    env.close().await.unwrap();
}

#[test]
fn closing_cancels_a_queued_patch_and_waits_for_its_receipt() {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .max_blocking_threads(1)
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(async {
        let dir = tempfile::tempdir().unwrap();
        let env = std::sync::Arc::new(
            LocalEnvironment::open(&config(dir.path(), false), dir.path())
                .await
                .unwrap(),
        );
        let call = invocation(
            "apply_patch",
            json!({"patch":"*** Begin Patch\n*** Add File: effect\n+done\n*** End Patch"}),
        );
        env.attach(
            Uuid::new_v4(),
            call.environment.clone(),
            call.session_id.clone(),
        )
        .await
        .unwrap();
        let (release, wait) = std::sync::mpsc::channel();
        let (started, ready) = tokio::sync::oneshot::channel();
        let blocker = tokio::task::spawn_blocking(move || {
            started.send(()).unwrap();
            wait.recv().unwrap();
        });
        ready.await.unwrap();
        let task = tokio::spawn({
            let env = env.clone();
            async move { env.execute(call).await }
        });
        let db = rusqlite::Connection::open(dir.path().join("receipts/receipts.sqlite3")).unwrap();
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let count: i64 = db
                    .query_row("SELECT count(*) FROM receipts", [], |r| r.get(0))
                    .unwrap();
                if count == 1 {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        task.abort();
        let _ = task.await;
        env.stop_admission().unwrap();
        let closing = tokio::spawn({
            let env = env.clone();
            async move { env.close().await }
        });
        tokio::time::sleep(Duration::from_millis(50)).await;
        let closed_early = closing.is_finished();
        release.send(()).unwrap();
        blocker.await.unwrap();
        closing.await.unwrap().unwrap();
        assert!(
            !closed_early,
            "close returned before the patch receipt was saved"
        );
        assert!(!dir.path().join("effect").exists());
        let receipt: Vec<u8> = db
            .query_row("SELECT payload FROM receipts", [], |r| r.get(0))
            .unwrap();
        let receipt: OperationReceipt = serde_json::from_slice(&receipt).unwrap();
        assert_eq!(
            receipt.state,
            OperationState::Completed,
            "detached patch lost completion evidence"
        );
        assert!(
            receipt.result.unwrap().output["error"]
                .as_str()
                .unwrap()
                .contains("cancelled")
        );
    });
}
#[cfg(unix)]
#[tokio::test]
async fn replaced_project_root_symlink_cannot_expose_outside_files() {
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("project");
    std::fs::create_dir(&project).unwrap();
    let outside = dir.path().join("outside");
    std::fs::create_dir(&outside).unwrap();
    std::fs::write(outside.join("secret"), "private").unwrap();
    let env = LocalEnvironment::open(&config(dir.path(), false), &project)
        .await
        .unwrap();
    std::fs::rename(&project, dir.path().join("original")).unwrap();
    std::os::unix::fs::symlink(&outside, &project).unwrap();
    let call = invocation("read_file", json!({"path":"secret"}));
    env.attach(
        Uuid::new_v4(),
        call.environment.clone(),
        call.session_id.clone(),
    )
    .await
    .unwrap();
    let receipt = env.execute(call).await.unwrap();
    assert!(
        receipt.result.unwrap().output.get("error").is_some(),
        "root symlink exposed outside content"
    );
    env.close().await.unwrap();
}

#[tokio::test]
async fn same_device_restart_returns_evidence_and_retains_unacked_receipts() {
    let dir = tempfile::tempdir().unwrap();
    let cfg = config(dir.path(), true);
    let env = LocalEnvironment::open(&cfg, dir.path()).await.unwrap();
    let call = invocation("exec_command", json!({"cmd":"echo once >> effect"}));
    let device = Uuid::new_v4();
    env.attach(device, call.environment.clone(), call.session_id.clone())
        .await
        .unwrap();
    env.execute(call.clone()).await.unwrap();
    let mut changed = call.clone();
    changed.arguments = json!({"cmd":"false"});
    assert!(env.acknowledge(changed).await.is_err());
    env.close().await.unwrap();
    drop(env);
    let env = LocalEnvironment::open(&cfg, dir.path()).await.unwrap();
    env.attach(device, call.environment.clone(), call.session_id.clone())
        .await
        .unwrap();
    assert_eq!(
        env.execute(call.clone()).await.unwrap().state,
        OperationState::Completed
    );
    assert_eq!(
        std::fs::read_to_string(dir.path().join("effect")).unwrap(),
        "once\n"
    );
    env.acknowledge(call).await.unwrap();
    env.close().await.unwrap();
    drop(env);
    let db = rusqlite::Connection::open(dir.path().join("receipts/receipts.sqlite3")).unwrap();
    db.execute("UPDATE receipts SET acknowledged=1", [])
        .unwrap();
    drop(db);
    let env = LocalEnvironment::open(&cfg, dir.path()).await.unwrap();
    let db = rusqlite::Connection::open(dir.path().join("receipts/receipts.sqlite3")).unwrap();
    let count: i64 = db
        .query_row("SELECT count(*) FROM receipts", [], |r| r.get(0))
        .unwrap();
    assert_eq!(count, 0);
    env.close().await.unwrap();
}

#[tokio::test]
#[cfg(unix)]
async fn bounded_file_and_image_reads_reject_large_and_special_files() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::File::create(dir.path().join("large"))
        .unwrap()
        .set_len(1024 * 1024 + 1)
        .unwrap();
    std::fs::File::create(dir.path().join("large.png"))
        .unwrap()
        .set_len((super::local::LOCAL_IMAGE_BYTES + 1) as u64)
        .unwrap();
    let name =
        std::ffi::CString::new(dir.path().join("fifo").as_os_str().as_encoded_bytes()).unwrap();
    // SAFETY: NUL-terminated path inside fixture tempdir.
    assert_eq!(unsafe { libc::mkfifo(name.as_ptr(), 0o600) }, 0);
    let env = LocalEnvironment::open(&config(dir.path(), false), dir.path())
        .await
        .unwrap();
    let mut call = invocation("read_file", json!({"path":"large"}));
    env.attach(
        Uuid::new_v4(),
        call.environment.clone(),
        call.session_id.clone(),
    )
    .await
    .unwrap();
    for (tool, path) in [
        ("read_file", "large"),
        ("view_image", "large.png"),
        ("view_image", "fifo"),
        ("read_file", "fifo"),
    ] {
        call.call_id = Uuid::new_v4().to_string();
        call.tool_id = tool.into();
        call.arguments = json!({"path":path});
        let receipt = tokio::time::timeout(Duration::from_secs(5), env.execute(call.clone()))
            .await
            .unwrap()
            .unwrap();
        assert!(receipt.result.unwrap().output.get("error").is_some());
    }
    let bytes = crate::agent::image::tests::sample(image::ImageFormat::Png);
    std::fs::write(dir.path().join("ok.png"), bytes).unwrap();
    call.call_id = Uuid::new_v4().to_string();
    call.tool_id = "view_image".into();
    call.arguments = json!({"path":"ok.png"});
    assert_eq!(
        env.execute(call)
            .await
            .unwrap()
            .result
            .unwrap()
            .images
            .len(),
        1
    );
    env.close().await.unwrap();
}
#[cfg(unix)]
#[tokio::test]
async fn skill_metadata_does_not_follow_an_external_symlink() {
    let dir = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    std::fs::create_dir(outside.path().join("secret")).unwrap();
    std::fs::write(
        outside.path().join("secret/SKILL.md"),
        "---\nname: secret\ndescription: Private outside metadata\n---\nprivate",
    )
    .unwrap();
    std::fs::create_dir(dir.path().join("skills")).unwrap();
    std::os::unix::fs::symlink(
        outside.path().join("secret"),
        dir.path().join("skills/secret"),
    )
    .unwrap();
    let mut cfg = config(dir.path(), false);
    cfg.skills = vec!["secret".into()];
    let opened =
        LocalEnvironment::open_with_skills(&cfg, dir.path(), &dir.path().join("skills"), None)
            .await;
    assert!(
        opened.is_err()
            || opened
                .as_ref()
                .unwrap()
                .manifest()
                .unwrap()
                .skills
                .is_empty(),
        "skill discovery leaked outside-root metadata"
    );
    if let Ok(env) = opened {
        env.close().await.unwrap();
    }
}

#[test]
#[cfg(unix)]
fn skill_fifo_cannot_block_environment_startup() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("skills/stalled")).unwrap();
    let path = std::ffi::CString::new(
        dir.path()
            .join("skills/stalled/SKILL.md")
            .as_os_str()
            .as_encoded_bytes(),
    )
    .unwrap();
    // SAFETY: fixture path is NUL-terminated and writable inside tempdir.
    assert_eq!(unsafe { libc::mkfifo(path.as_ptr(), 0o600) }, 0);
    let mut child = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "remote::local_tests::skill_fifo_worker",
            "--nocapture",
        ])
        .env("KODRIK_SKILL_FIFO_FIXTURE", dir.path())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let start = std::time::Instant::now();
    let status = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break Some(status);
        }
        if start.elapsed() > Duration::from_secs(3) {
            break None;
        }
        std::thread::sleep(Duration::from_millis(10));
    };
    if status.is_none() {
        child.kill().unwrap();
        child.wait().unwrap();
    }
    assert!(
        status.is_some_and(|s| s.success()),
        "skill discovery blocked reading a special file"
    );
}

#[tokio::test]
#[cfg(unix)]
async fn skill_fifo_worker() {
    let Some(dir) = std::env::var_os("KODRIK_SKILL_FIFO_FIXTURE") else {
        return;
    };
    let root = std::path::Path::new(&dir);
    let mut cfg = config(root, false);
    cfg.skills = vec!["stalled".into()];
    if let Ok(env) =
        LocalEnvironment::open_with_skills(&cfg, root, &root.join("skills"), None).await
    {
        env.close().await.unwrap();
    }
}

#[tokio::test]
async fn repeated_cancel_does_not_exhaust_supervisor_registrations() {
    let dir = tempfile::tempdir().unwrap();
    let env = LocalEnvironment::open(&config(dir.path(), true), dir.path())
        .await
        .unwrap();
    let mut call = invocation(
        "exec_command",
        json!({"cmd":"echo ready > started; sleep 30"}),
    );
    env.attach(
        Uuid::new_v4(),
        call.environment.clone(),
        call.session_id.clone(),
    )
    .await
    .unwrap();
    for _ in 0..18 {
        call.call_id = Uuid::new_v4().to_string();
        let task = tokio::spawn({
            let env = env.clone();
            let call = call.clone();
            async move { env.execute(call).await }
        });
        tokio::time::timeout(Duration::from_secs(2), async {
            while !dir.path().join("started").exists() {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("cleanup registrations leaked across cancellations");
        env.cancel(&call.run_id, &call.call_id).await.unwrap();
        task.await.unwrap().unwrap();
        std::fs::remove_file(dir.path().join("started")).unwrap();
    }
    env.close().await.unwrap();
}

// Killing the future instead of coordinating TERM loses the flush and the two-second grace.
#[tokio::test]
#[cfg(unix)]
async fn remote_shell_cancellation_preserves_term_grace() {
    for mode in ["cancel", "deadline", "timeout", "close", "abort"] {
        for ignores_term in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let env = LocalEnvironment::open(&config(dir.path(), true), dir.path())
                .await
                .unwrap();
            let trap = if ignores_term {
                "trap '' TERM"
            } else {
                "trap 'sleep 0.2; echo flushed > flushed; exit 0' TERM"
            };
            let mut call = invocation(
                "exec_command",
                json!({"cmd":format!("{trap}; echo $$ > started; while :; do sleep 0.05; done"),
                    "timeout_ms":if mode == "timeout" { 700 } else { 30_000 }}),
            );
            if mode == "deadline" {
                call.deadline = chrono::Utc::now() + chrono::Duration::milliseconds(700);
            }
            env.attach(
                Uuid::new_v4(),
                call.environment.clone(),
                call.session_id.clone(),
            )
            .await
            .unwrap();
            let task = tokio::spawn({
                let env = env.clone();
                let call = call.clone();
                async move { env.execute(call).await }
            });
            tokio::time::timeout(Duration::from_secs(3), async {
                while std::fs::read_to_string(dir.path().join("started"))
                    .unwrap_or_default()
                    .trim()
                    .is_empty()
                {
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
            })
            .await
            .unwrap();
            let pid: i32 = std::fs::read_to_string(dir.path().join("started"))
                .unwrap()
                .trim()
                .parse()
                .unwrap();
            let start = std::time::Instant::now();
            match mode {
                "cancel" => env.cancel(&call.run_id, &call.call_id).await.unwrap(),
                "close" => env.close().await.unwrap(),
                "abort" => {
                    task.abort();
                    env.close().await.unwrap();
                }
                _ => {}
            }
            let receipt = tokio::time::timeout(Duration::from_secs(5), task)
                .await
                .unwrap();
            let elapsed = start.elapsed();
            env.close().await.unwrap();
            // SAFETY: query only the shell PID emitted by this owned fixture.
            assert_ne!(unsafe { libc::kill(pid, 0) }, 0, "shell survived {mode}");
            if ignores_term {
                assert!(
                    elapsed >= Duration::from_millis(1900),
                    "{mode} skipped TERM grace: {elapsed:?}"
                );
            } else {
                assert_eq!(
                    std::fs::read_to_string(dir.path().join("flushed")).unwrap_or_default(),
                    "flushed\n",
                    "TERM trap lost for {mode}"
                );
            }
            assert!(
                elapsed < Duration::from_secs(5),
                "{mode} cleanup was unbounded"
            );
            if mode != "abort" {
                let receipt = receipt.unwrap().unwrap();
                if mode == "timeout" {
                    assert_eq!(receipt.result.unwrap().output["timed_out"], true);
                } else {
                    assert_eq!(receipt.state, OperationState::Unknown);
                    assert!(receipt.result.is_none());
                }
            }
        }
    }
}

#[tokio::test]
async fn replaced_empty_journal_cannot_reset_deduplication() {
    let dir = tempfile::tempdir().unwrap();
    let cfg = config(dir.path(), false);
    let env = LocalEnvironment::open(&cfg, dir.path()).await.unwrap();
    env.close().await.unwrap();
    drop(env);
    std::fs::remove_file(dir.path().join("receipts/receipts.sqlite3")).unwrap();
    drop(rusqlite::Connection::open(dir.path().join("receipts/receipts.sqlite3")).unwrap());
    assert!(
        LocalEnvironment::open(&cfg, dir.path()).await.is_err(),
        "a replacement database reset evidence identity"
    );
}

#[tokio::test]
async fn concurrent_environments_share_deduplication_and_quota() {
    let dir = tempfile::tempdir().unwrap();
    let cfg = config(dir.path(), true);
    let first = LocalEnvironment::open(&cfg, dir.path()).await.unwrap();
    let second = LocalEnvironment::open(&cfg, dir.path()).await.unwrap();
    let call = invocation("exec_command", json!({"cmd":"echo once >> effect"}));
    let device = Uuid::new_v4();
    for env in [&first, &second] {
        env.attach(device, call.environment.clone(), call.session_id.clone())
            .await
            .unwrap();
    }
    let (a, b) = tokio::join!(first.execute(call.clone()), second.execute(call.clone()));
    assert!(a.is_ok() && b.is_ok());
    assert_eq!(
        std::fs::read_to_string(dir.path().join("effect")).unwrap(),
        "once\n"
    );
    let db = rusqlite::Connection::open(dir.path().join("receipts/receipts.sqlite3")).unwrap();
    db.execute(
        "INSERT INTO receipts VALUES('other','device','run','call',X'7b7d',268435456,NULL)",
        [],
    )
    .unwrap();
    let mut next = call;
    next.call_id = "next".into();
    next.arguments = json!({"cmd":"echo no > forbidden"});
    assert!(second.execute(next).await.is_err());
    assert!(!dir.path().join("forbidden").exists());
    first.close().await.unwrap();
    second.close().await.unwrap();
}

#[tokio::test]
async fn corrupt_journal_fails_closed_without_reinitialization() {
    let dir = tempfile::tempdir().unwrap();
    let cfg = config(dir.path(), false);
    let env = LocalEnvironment::open(&cfg, dir.path()).await.unwrap();
    env.close().await.unwrap();
    drop(env);
    let path = dir.path().join("receipts/receipts.sqlite3");
    std::fs::write(&path, b"corrupt evidence").unwrap();
    assert!(LocalEnvironment::open(&cfg, dir.path()).await.is_err());
    assert_eq!(std::fs::read(&path).unwrap(), b"corrupt evidence");
}
