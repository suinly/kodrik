use super::*;
use crate::remote::protocol::RemoteChatSnapshot;
use serde_json::json;

fn snapshot() -> RemoteChatSnapshot {
    serde_json::from_value(json!({
        "session_id":"server-session","revision":5,"environment_revision":1,
        "messages":[
            {"id":"server-session:0","role":"user","version":0,"versions":["server-session","branch"],"parts":[{"type":"text","text":"server question"}]},
            {"id":"server-session:1","role":"assistant","parts":[{"type":"dynamic-tool","toolCallId":"tool","toolName":"read_file","state":"output-available","input":{"path":"file"},"output":{"text":"contents"}},{"type":"text","text":"server answer"}]}
        ],"previous_cursor":null,"versions":null,"environment":null,
        "run":{"busy":true,"model":"server-test-model","phase":"NeedModel","command_audit_mode":"review","command_approvals":[],"live":{"current":{"status":"Active","text":"partial reply"}},"token_usage":{"input_tokens":40,"output_tokens":5,"cached_tokens":10,"total_tokens":45,"requests":2,"partial":false}}
    })).unwrap()
}

#[test]
fn remote_finished_history_restores_without_run_metadata() {
    let mut snapshot = snapshot();
    snapshot.run = None;
    let parts = snapshot.messages[1]["parts"].as_array_mut().unwrap();
    parts[0]["call_message"] = json!(101);
    parts[1]["message_index"] = json!(103);
    parts[1]["finished_work"] = json!({
        "first":100,"started_at":"2026-12-25T14:00:00Z","finished_at":"2026-12-25T14:01:13Z"
    });
    let mut app = App::default();
    super::remote::project(&mut app, &snapshot).unwrap();
    let [work] = app.view.completed_work.as_slice() else {
        panic!("Expected one completed run from remote history");
    };
    assert_eq!((work.finish - work.start).num_seconds(), 73);
    assert!(matches!(
        app.transcript.messages[work.first].role,
        AppMessageRole::Tool(_)
    ));
    assert_eq!(app.transcript.messages[work.last].content, "server answer");
}

#[test]
fn remote_finished_mark_survives_next_request_without_saved_metadata() {
    let mut snapshot = snapshot();
    snapshot.run = Some(json!({
        "phase":"Completed", "started_at":"2026-12-25T14:00:00Z",
        "finished_at":"2026-12-25T14:01:13Z"
    }));
    let mut app = App::default();
    super::remote::project(&mut app, &snapshot).unwrap();
    let work = app.view.completed_work[0];
    app.view.open_work.insert((work.start, None));

    snapshot.messages.push(json!({
        "id":"server-session:4","role":"user","parts":[{"type":"text","text":"next request"}]
    }));
    snapshot.run = Some(json!({"busy":true,"phase":"NeedModel"}));
    super::remote::project(&mut app, &snapshot).unwrap();
    assert!(
        app.view.completed_work == [work],
        "Finished disappeared after the next request"
    );
    assert!(app.view.open_work.contains(&(work.start, None)));

    snapshot.messages[1]["parts"][1]["text"] = json!("different answer");
    super::remote::project(&mut app, &snapshot).unwrap();
    assert!(app.view.completed_work.is_empty());
    assert!(app.view.open_work.is_empty());
}

#[test]
fn remote_live_tool_output_survives_refresh_and_is_replaced_by_final() {
    use super::remote::project;

    let mut snapshot = snapshot();
    snapshot.messages[1]["parts"][0] = json!({
        "type":"dynamic-tool", "toolCallId":"tool", "toolName":"exec_command",
        "state":"input-available", "input":{"cmd":"printf test"}
    });
    snapshot.run.as_mut().unwrap()["live"] = json!({
        "current":{"status":"Committed","text":"already saved"},
        "tool_output":{"call_id":"tool","output":{"stdout":"remote live","stderr":"remote warning"}}
    });
    let mut app = App::default();
    project(&mut app, &snapshot).unwrap();
    app.tools_expanded = true;
    project(&mut app, &snapshot).unwrap();
    let shown = app.display_messages();
    assert!(shown[1].content.contains("remote live"));
    assert!(shown[1].content.contains("remote warning"));
    assert!(app.tools_expanded);
    assert!(
        app.transcript.streaming_message.is_none(),
        "committed text was duplicated"
    );

    // Even stale preview metadata cannot overwrite an already finished tool.
    let part = &mut snapshot.messages[1]["parts"][0];
    part["state"] = json!("output-available");
    part["output"] = json!({"exit_code":0,"stdout":"remote final"});
    project(&mut app, &snapshot).unwrap();
    let shown = app.display_messages();
    assert_eq!(shown.len(), 3);
    assert!(shown[1].content.contains("remote final"));
    assert!(!shown[1].content.contains("remote live"));
    assert!(app.tools_expanded);
}

#[test]
fn remote_stop_shows_only_the_yellow_work_summary() {
    use ratatui::{Terminal, backend::TestBackend, style::Color};

    let mut view = snapshot();
    view.messages[1]["parts"].as_array_mut().unwrap().pop();
    view.run = Some(json!({
        "phase":"Cancelled", "started_at":"2026-12-25T14:00:00Z",
        "finished_at":"2026-12-25T14:00:07Z",
        "blocked_reason":"Stopped by user; queued follow-ups require new input"
    }));
    let mut app = App {
        language: crate::i18n::Language::En,
        ..Default::default()
    };
    remote::project(&mut app, &view).unwrap();
    let mut terminal = Terminal::new(TestBackend::new(100, 24)).unwrap();
    terminal.draw(|frame| ui::render(&mut app, frame)).unwrap();
    let rows: Vec<_> = terminal.backend().buffer().content.chunks(100).collect();
    let stopped: Vec<_> = rows
        .iter()
        .filter_map(|row| {
            let text: String = row.iter().map(|cell| cell.symbol()).collect();
            text.contains("Stopped").then_some(text)
        })
        .collect();
    assert_eq!(stopped.len(), 1, "{stopped:?}");
    assert!(stopped[0].contains("Stopped · 7 sec · 1 call"));
    let marker = rows
        .iter()
        .flat_map(|row| row.iter())
        .find(|cell| cell.symbol() == "▸")
        .unwrap();
    assert_eq!(marker.fg, theme::color(Color::Yellow));
}

#[test]
fn remote_stop_reasons_follow_interface_language() {
    for (reason, russian) in [
        ("Stopped by user", "Остановлено пользователем"),
        (
            "Stopped by user; queued follow-ups require new input",
            "Остановлено пользователем; для продолжения очереди отправьте новое сообщение",
        ),
        (
            "Stopped by user; queued follow-ups require new input or continue",
            "Остановлено пользователем; для продолжения очереди отправьте новое сообщение или используйте /continue",
        ),
        ("Unknown failure detail", "Unknown failure detail"),
    ] {
        for language in [crate::i18n::Language::En, crate::i18n::Language::Ru] {
            let mut app = App {
                language,
                ..Default::default()
            };
            let mut view = snapshot();
            view.messages.clear();
            view.run = Some(json!({"phase":"Cancelled", "blocked_reason":reason}));
            remote::project(&mut app, &view).unwrap();
            assert_eq!(
                app.transcript.messages.last().unwrap().content,
                language.pick(reason, russian)
            );
            assert!(matches!(app.status, Status::Stopped));
        }
    }
}

#[test]
fn remote_context_tokens_follow_server_snapshots() {
    let mut app = App::default();
    let mut view = snapshot();
    for tokens in [12_000, 24_000, 0] {
        view.run.as_mut().unwrap()["context_tokens"] = json!(tokens);
        remote::project(&mut app, &view).unwrap();
        assert_eq!(app.context_tokens, Some(tokens));
    }
    view.run.as_mut().unwrap()["context_compaction_threshold"] = json!(25_000);
    remote::project(&mut app, &view).unwrap();
    assert_eq!(app.context_compaction_threshold, Some(25_000));
    view.run.as_mut().unwrap()["context_compaction_threshold"] = serde_json::Value::Null;
    remote::project(&mut app, &view).unwrap();
    assert_eq!(app.context_compaction_threshold, None);
}

#[test]
fn stats_report_survives_same_conversation_refresh_but_not_switch() {
    let mut app = App::default();
    let mut view = snapshot();
    remote::project(&mut app, &view).unwrap();
    app.stats_report = Some("Session token report".into());
    view.revision += 1;
    remote::project(&mut app, &view).unwrap();
    let messages = app.display_messages();
    assert_eq!(
        messages
            .iter()
            .filter(|row| row.content == "Session token report")
            .count(),
        1
    );
    assert!(matches!(
        messages.last().unwrap().role,
        AppMessageRole::Kodrik
    ));

    view.session_id = SessionId::new("other-session");
    remote::project(&mut app, &view).unwrap();
    assert!(
        !app.display_messages()
            .iter()
            .any(|row| row.content == "Session token report")
    );
}

#[test]
fn remote_footer_shows_context_percentage_and_session_total_and_clears_them_without_data() {
    use ratatui::{Terminal, backend::TestBackend};

    let mut view = snapshot();
    let mut app = App::default();
    let mut terminal = Terminal::new(TestBackend::new(100, 24)).unwrap();
    let run = view.run.as_mut().unwrap();
    run["context_tokens"] = json!(12_000);
    run["context_limit"] = json!(250_000);
    run["session_cost"] = json!({"total_usd":0.026456,"partial":true,"calls":[]});
    run["run_cost"] = json!({"total_usd":0.01,"partial":false});
    remote::project(&mut app, &view).unwrap();
    terminal.draw(|frame| ui::render(&mut app, frame)).unwrap();
    let footer = |terminal: &Terminal<TestBackend>| {
        (0..100)
            .map(|x| terminal.backend().buffer()[(x, 23)].symbol())
            .collect::<String>()
    };
    let row = footer(&terminal);
    assert!(row.contains("≥$0.03"), "{row}");
    assert!(!row.contains("Cache"), "{row}");
    assert!(row.contains("5%"), "{row}");

    view.run.as_mut().unwrap()["session_cost"] = serde_json::Value::Null;
    view.run.as_mut().unwrap()["context_limit"] = serde_json::Value::Null;
    view.run.as_mut().unwrap()["token_usage"]["cached_tokens"] = serde_json::Value::Null;
    remote::project(&mut app, &view).unwrap();
    terminal.draw(|frame| ui::render(&mut app, frame)).unwrap();
    let row = footer(&terminal);
    assert!(!row.contains("12K") && !row.contains('$'), "{row}");
    assert!(!row.contains('%'), "{row}");
}

#[test]
fn remote_context_tokens_clear_when_server_value_is_unavailable() {
    for run in [
        Some(json!({"context_tokens": null})),
        Some(json!({})),
        Some(json!({"context_tokens": "12000"})),
        Some(json!({"context_tokens": -1})),
        None,
    ] {
        let mut app = App {
            context_tokens: Some(12_000),
            ..Default::default()
        };
        let mut view = snapshot();
        view.run = run;
        remote::project(&mut app, &view).unwrap();
        assert_eq!(app.context_tokens, None, "run: {:?}", view.run);
    }
}

#[test]
fn remote_accepted_input_moves_through_queued_and_committed_snapshots_once() {
    let mut app = App::default();
    let mut view = snapshot();
    view.messages.clear();
    view.run = Some(json!({"busy":true,"queued":[]}));
    remote::project(&mut app, &view).unwrap();
    for index in 0..2 {
        app.insert_input("same question");
        assert_eq!(
            app.update(crossterm::event::KeyEvent::new(
                KeyCode::Enter,
                crossterm::event::KeyModifiers::NONE,
            ))
            .as_deref(),
            Some("same question")
        );
        assert_eq!(app.transcript.messages.len(), index);
        assert_eq!(app.waiting_messages, ["same question"]);
        view.run = Some(json!({"busy":true,"queued":[{"text":"same question"}]}));
        remote::project(&mut app, &view).unwrap();
        assert_eq!(app.waiting_messages, ["same question"]);
        assert_eq!(app.transcript.messages.len(), index);
        view.messages
            .push(json!({"role":"user", "parts":[{"type":"text", "text":"same question"}]}));
        view.run = Some(json!({"busy":true,"queued":[]}));
        remote::project(&mut app, &view).unwrap();
        assert!(app.waiting_messages.is_empty());
        assert_eq!(app.transcript.messages.len(), index + 1);
        remote::project(&mut app, &view).unwrap();
        assert_eq!(
            app.transcript.messages.len(),
            index + 1,
            "reloading must be idempotent"
        );
    }
    assert_eq!(
        app.transcript.messages.len(),
        2,
        "intentional repeated prompts must survive"
    );
}

#[test]
fn restored_tool_results_do_not_treat_null_error_as_failure() {
    use crate::agent::message::{ToolCall, ToolResult};

    for (name, output, failed) in [
        (
            "spawn_agent",
            json!({"id":"companion:subagent:one","status":"running","result":null,"error":null}),
            false,
        ),
        (
            "wait_agent",
            json!({"id":"companion:subagent:one","status":"completed","result":"Done","error":null}),
            false,
        ),
        (
            "spawn_agent",
            json!({"error":"Maximum active children reached"}),
            true,
        ),
        (
            "wait_agent",
            json!({"id":"companion:subagent:one","status":"failed","result":null,"error":"Child request budget exhausted"}),
            true,
        ),
        (
            "exec_command",
            json!({"exit_code":2,"timed_out":false,"stderr":"permission denied"}),
            true,
        ),
        (
            "exec_command",
            json!({"exit_code":null,"timed_out":true}),
            true,
        ),
    ] {
        let mut session = Session::new(SessionId::new("tool-history"));
        session.push(Message::ToolCall(ToolCall {
            call_id: "tool".into(),
            name: name.into(),
            arguments: json!({}),
        }));
        session.push(Message::ToolResult(ToolResult {
            call_id: "tool".into(),
            content: output.clone().into(),
        }));
        let mut app = App::default();
        restore_history(&mut app, &session);
        let row = app
            .transcript
            .messages
            .iter()
            .find(|row| matches!(row.role, AppMessageRole::Tool(_)))
            .unwrap();
        assert_eq!(
            matches!(row.role, AppMessageRole::Tool(ToolState::Failed)),
            failed,
            "{name}: {output}: {}",
            row.content
        );
        if !failed {
            assert!(matches!(row.role, AppMessageRole::Tool(ToolState::Success)));
            assert!(!row.content.contains("Tool error"));
        }
        if let Some(error) = output["error"].as_str() {
            assert!(row.content.contains(error), "{}", row.content);
        }
    }
}

#[test]
fn remote_projection_preserves_successful_spawn_with_null_error_and_real_errors() {
    let mut view = snapshot();
    view.messages[1]["parts"] = json!([
        {"type":"dynamic-tool","toolCallId":"spawn","toolName":"spawn_agent","state":"output-available","input":{"task":"Inspect"},"output":{"id":"companion:subagent:one","status":"running","result":null,"error":null}},
        {"type":"dynamic-tool","toolCallId":"failed-spawn","toolName":"spawn_agent","state":"output-error","input":{"task":"Inspect"},"errorText":"Maximum active children reached"}
    ]);
    let mut app = App::default();
    remote::project(&mut app, &view).unwrap();
    let tools: Vec<_> = app
        .transcript
        .messages
        .iter()
        .filter(|row| matches!(row.role, AppMessageRole::Tool(_)))
        .collect();
    assert_eq!(tools.len(), 2);
    assert!(
        matches!(tools[0].role, AppMessageRole::Tool(ToolState::Success)),
        "{}",
        tools[0].content
    );
    assert!(!tools[0].content.contains("Tool error"));
    assert!(matches!(
        tools[1].role,
        AppMessageRole::Tool(ToolState::Failed)
    ));
    assert!(tools[1].content.contains("Maximum active children reached"));
}

#[test]
fn remote_projection_clears_completed_plan_after_new_user_request() {
    for status in ["pending", "in_progress", "completed"] {
        let mut view = snapshot();
        view.messages[1]["parts"] = json!([{"type":"dynamic-tool","toolCallId":"plan","toolName":"update_plan","state":"output-available","input":{"plan":[{"step":"Inspect","status":status}]},"output":"Plan updated"}]);
        let mut app = App::default();
        remote::project(&mut app, &view).unwrap();
        assert!(app.plan.is_some());
        view.run.as_mut().unwrap()["clear_completed_plan"] = json!(true);
        remote::project(&mut app, &view).unwrap();
        assert_eq!(app.plan.is_none(), status == "completed", "queued {status}");
        view.run.as_mut().unwrap()["clear_completed_plan"] = json!(false);
        view.messages.push(
            json!({"id":"next","role":"user","parts":[{"type":"text","text":"Next request"}]}),
        );
        remote::project(&mut app, &view).unwrap();
        assert_eq!(app.plan.is_none(), status == "completed", "{status}");
        remote::project(&mut app, &view).unwrap();
        assert_eq!(
            app.plan.is_none(),
            status == "completed",
            "reloaded {status}"
        );
    }
}

#[test]
fn server_projection_preserves_draft_versions_tools_and_live_status() {
    let mut app = App {
        composer: crate::commands::tui::app::ComposerState {
            input: "unsent draft".into(),
            input_cursor: 3,
            ..Default::default()
        },
        ..Default::default()
    };
    remote::project(&mut app, &snapshot()).unwrap();
    assert_eq!(app.session.unwrap().as_str(), "server-session");
    assert_eq!(app.composer.input, "unsent draft");
    assert_eq!(app.composer.input_cursor, 3);
    assert_eq!(
        app.transcript
            .messages
            .iter()
            .filter(|m| m.role == AppMessageRole::User)
            .count(),
        1
    );
    assert!(
        app.transcript
            .messages
            .iter()
            .any(|m| m.content == "server answer")
    );
    assert!(
        app.transcript
            .messages
            .iter()
            .any(|m| m.content == "partial reply")
    );
    assert!(
        app.transcript
            .messages
            .iter()
            .any(|m| matches!(m.role, AppMessageRole::Tool(ToolState::Success)))
    );
    assert_eq!(app.versions[&0].ids, ["server-session", "branch"]);
    assert!(matches!(app.status, Status::Working));
}

#[test]
fn native_controls_remain_usable_with_large_approval_and_unavailable_review() {
    let mut view = snapshot();
    let patch = format!("{}final patch marker", "exact private patch\n".repeat(3000));
    let arguments = serde_json::to_string(&json!({"patch":patch})).unwrap();
    view.run.as_mut().unwrap()["command_approvals"] = json!([{"id":"large-call","run_id":"run","call_id":"call","tool_name":"apply_patch","arguments_json":arguments,"cmd":"","workdir":null,"reason":"ask","reason_code":"ask"}]);
    let mut app = App::default();
    app.overlay = crate::commands::tui::app::Overlay::Language(1);
    remote::project(&mut app, &view).unwrap();
    assert!(
        app.overlay.language().is_none(),
        "approval must replace the language picker"
    );
    assert!(matches!(app.status, Status::Working));
    assert_eq!(app.approval.as_ref().unwrap().id, "large-call");
    assert_eq!(
        app.approval.as_ref().unwrap().arguments_json.as_deref(),
        Some(arguments.as_str())
    );
    assert!(
        app.transcript
            .messages
            .iter()
            .any(|row| row.role == AppMessageRole::Approval
                && row.content.contains("exact private patch")
                && row.content.contains("final patch marker"))
    );
    view.run.as_mut().unwrap()["command_approvals"] = json!([]);
    view.run.as_mut().unwrap()["approval_unavailable"] =
        json!({"id":"large-call","tool_name":"apply_patch"});
    remote::project(&mut app, &view).unwrap();
    assert!(matches!(app.status, Status::Working));
    assert!(app.approval.is_none());
    assert!(
        app.transcript
            .messages
            .iter()
            .any(|row| row.content.contains("/deny large-call")
                && row.content.contains("Allow is unavailable"))
    );
}

#[test]
fn environment_pause_keeps_ui_writable_and_explains_new_message() {
    let mut snapshot = snapshot();
    snapshot.run = Some(
        json!({"busy":false,"phase":{"EnvironmentPaused":{"reason":"disconnected"}},"command_approvals":[],"command_audit_mode":"review"}),
    );
    let mut app = App::default();
    remote::project(&mut app, &snapshot).unwrap();
    assert!(!matches!(
        app.status,
        Status::Working | Status::Recovering | Status::Stopping
    ));
    assert!(
        app.transcript
            .messages
            .iter()
            .any(|m| m.content.contains("new message") || m.content.contains("новое сообщение"))
    );
    app.insert_input("continue");
    assert_eq!(app.composer.input, "continue");
}

#[test]
fn remote_history_exposes_origin_without_inserting_an_assistant_notice() {
    let mut view = snapshot();
    view.messages[1]["parts"][0]["origin"] = json!({"label":"Laptop\u{1b}[31m","project_root":"/only-on-laptop/project","tool_id":"read_file","environment":{"connection_id":"connection","generation":"old"}});
    let mut app = App::default();
    remote::project(&mut app, &view).unwrap();
    let text = app
        .transcript
        .messages
        .iter()
        .map(|row| row.content.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(!text.contains("/only-on-laptop/project"));
    assert!(!text.contains("old"));
    assert!(text.contains("read_file · Laptop\\u{1b}[31m"));
    assert!(!text.contains("file remains on the disconnected device"));
    assert!(!text.contains('\u{1b}'));
}

#[test]
fn remote_tool_display_uses_short_name_and_device_without_internal_ids() {
    let mut view = snapshot();
    let part = &mut view.messages[1]["parts"][0];
    part["toolName"] = json!("local__exec__719e6926f958f45893bc00ee50e2e1ae");
    part["origin"] = json!({"label":"macbook-pro","project_root":"/Volumes/SamsungT5/Projects/Personal/kodrik","tool_id":"exec_command","environment":{"generation":"27a00aff-d9da-43ee-874d-1174f180c23c"}});
    part["output"] = json!({"exit_code":0,"stdout":"","stderr":""});
    part["input"] = json!({"cmd":"cargo test -q"});
    let mut app = App::default();
    remote::project(&mut app, &view).unwrap();
    let text = app
        .transcript
        .messages
        .iter()
        .map(|row| row.content.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        text.contains("exec_command · macbook-pro — exit 0\n$ cargo test -q"),
        "{text}"
    );
    for hidden in ["local__", "27a00aff", "/Volumes/", "[Device:"] {
        assert!(!text.contains(hidden), "{text}");
    }
}

#[test]
fn remote_background_shell_shows_device_status_and_expandable_output() {
    let mut view = snapshot();
    let part = &mut view.messages[1]["parts"][0];
    part["toolName"] = json!("local__exec__opaque");
    part["origin"] = json!({"label":"macbook-pro","project_root":"/project","tool_id":"exec_job","environment":{"generation":"27a00aff-d9da-43ee-874d-1174f180c23c"}});
    part["input"] = json!({"job_id":"abc","action":"wait"});
    part["output"] = json!({"job_id":"abc","status":"exited","exit_code":0,"stdout":"one\ntwo\nthree\nfour\nfive\nsix","stdout_truncated":true});
    let mut app = App::default();
    remote::project(&mut app, &view).unwrap();
    let row = app
        .transcript
        .messages
        .iter()
        .find(|row| matches!(row.role, AppMessageRole::Tool(_)))
        .unwrap();
    assert!(
        row.content.starts_with(
            "exec_job · macbook-pro — done\n$ wait · job_id: abc\n│ Job: exit 0\n│ one"
        )
    );
    assert!(!row.content.contains("│ six"));
    app.tools_expanded = true;
    let expanded = app.display_messages();
    let row = expanded
        .iter()
        .find(|row| matches!(row.role, AppMessageRole::Tool(_)))
        .unwrap();
    assert!(row.content.contains("│ six\n│ Output truncated"));
    assert!(!row.content.contains("\"job_id\""));
}

#[test]
fn remote_tool_projection_uses_the_same_header_and_argument_rows() {
    let mut view = snapshot();
    let part = &mut view.messages[1]["parts"][0];
    part["toolName"] = json!("local__image__opaque");
    part["origin"] = json!({"label":"macbook-pro","project_root":"/project","tool_id":"view_image","environment":{"generation":"27a00aff-d9da-43ee-874d-1174f180c23c"}});
    part["input"] = json!({"path":"screenshot.png"});
    part["output"] = json!({"width":100,"height":120});
    let mut app = App::default();
    remote::project(&mut app, &view).unwrap();
    let row = app
        .transcript
        .messages
        .iter()
        .find(|row| matches!(row.role, AppMessageRole::Tool(_)))
        .unwrap();
    assert_eq!(
        row.content,
        "view_image · macbook-pro — done\n◉ path: screenshot.png\n│ {\n│ \"height\": 120,\n│ \"width\": 100\n│ }"
    );
}

#[test]
fn stale_remote_snapshots_cannot_rewind_history_or_cross_sessions() {
    let mut state = remote::Projection::default();
    let mut app = App::default();
    let snapshot = snapshot();
    assert!(state.accept(&mut app, &snapshot).unwrap());
    let mut stale = snapshot.clone();
    stale.revision = 4;
    assert!(!state.accept(&mut app, &stale).unwrap());
    stale.revision = 5;
    stale.environment_revision = 2;
    assert!(state.accept(&mut app, &stale).unwrap());
    stale.session_id = SessionId::new("other");
    stale.revision = 100;
    assert!(!state.accept(&mut app, &stale).unwrap());
}

#[test]
fn remote_controls_do_not_become_user_messages_and_status_is_visible() {
    let mut app = App::default();
    remote::project(&mut app, &snapshot()).unwrap();
    app.composer.input = "/attach".into();
    app.composer.input_cursor = 7;
    assert_eq!(
        app.update(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE))
            .as_deref(),
        Some("/attach")
    );
    assert!(
        !app.transcript
            .messages
            .iter()
            .any(|row| row.role == AppMessageRole::User && row.content == "/attach")
    );
    let mut terminal = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 24)).unwrap();
    terminal.draw(|frame| ui::render(&mut app, frame)).unwrap();
    let text = terminal
        .backend()
        .buffer()
        .content
        .iter()
        .map(|cell| cell.symbol())
        .collect::<String>();
    assert!(text.contains("server-test-model"));
    assert!(text.contains("detached"));
}

#[test]
fn server_snapshot_does_not_overwrite_local_connection_display() {
    let mut view = snapshot();
    view.environment=Some(serde_json::from_value(json!({"session_id":"server-session","environment":null,"label":"Work laptop","project_root":"/projects/demo","state":"connected","reason":null})).unwrap());
    let mut app = App {
        remote_environment: Some("demo".into()),
        remote_connection: Some("detached"),
        ..Default::default()
    };
    remote::project(&mut app, &view).unwrap();
    let status = app.remote_environment.unwrap();
    assert_eq!(status, "demo");
    assert_eq!(app.remote_connection, Some("detached"));
}

#[test]
fn projected_user_parts_stay_one_turn_and_equal_snapshot_has_no_duplicate_live_or_approval() {
    let mut view = snapshot();
    view.messages[0]["parts"]
        .as_array_mut()
        .unwrap()
        .push(json!({"type":"text","text":"second part"}));
    view.messages[0]["parts"]
        .as_array_mut()
        .unwrap()
        .push(json!({"type":"file","filename":"image.png"}));
    view.run.as_mut().unwrap()["command_approvals"] = json!([{"id":"approval","run_id":"run","call_id":"call","cmd":"echo hi","workdir":null,"reason":"ask","reason_code":""}]);
    let mut app = App::default();
    remote::project(&mut app, &view).unwrap();
    app.approval_choice = Some(2);
    remote::project(&mut app, &view).unwrap();
    assert_eq!(app.approval_choice, Some(2));
    assert_eq!(
        app.transcript
            .messages
            .iter()
            .filter(|row| row.role == AppMessageRole::User)
            .count(),
        1
    );
    assert_eq!(
        app.transcript
            .messages
            .iter()
            .filter(|row| row.content == "partial reply")
            .count(),
        1
    );
    assert_eq!(
        app.transcript
            .messages
            .iter()
            .filter(|row| row.role == AppMessageRole::Approval)
            .count(),
        1
    );
}

#[test]
fn reconnect_accepts_fresh_snapshot_after_gateway_environment_counter_reset() {
    let mut app = App::default();
    let mut projection = remote::Projection::default();
    let mut view = snapshot();
    view.environment_revision = 100;
    projection.accept(&mut app, &view).unwrap();
    view.environment_revision = 1;
    view.environment=Some(serde_json::from_value(json!({"session_id":"server-session","environment":null,"label":"Laptop","project_root":"/tmp/project","state":"disconnected","reason":"gateway restarted"})).unwrap());
    assert!(projection.resynchronize(&mut app, &view).unwrap());
    assert_eq!(app.remote_connection, Some("detached"));
    assert!(app.remote_environment.unwrap().is_empty());
}

#[cfg(unix)]
#[tokio::test]
#[ignore = "private PTY subprocess"]
async fn terminal_remote_fixture() {
    use crate::remote::{client::Credential, config::RemoteConfig, protocol::*};
    use axum::{
        Json, Router,
        extract::{
            Path as RoutePath, State, WebSocketUpgrade,
            ws::{Message as WsMessage, WebSocket},
        },
        response::IntoResponse,
        routing::{get, post},
    };
    use std::sync::Mutex;
    let dir = std::path::PathBuf::from(std::env::var_os("KODRIK_TUI_FIXTURE").unwrap());
    let state = Arc::new(Mutex::new(snapshot()));
    if std::env::var("KODRIK_TUI_CASE").as_deref() == Ok("remote-history-error") {
        state.lock().unwrap().previous_cursor = Some("server-session:1".into());
    }
    async fn socket(mut ws: WebSocket) {
        let hello = ws.recv().await.unwrap().unwrap();
        let bytes = match hello {
            WsMessage::Binary(b) => b.to_vec(),
            WsMessage::Text(s) => s.as_bytes().to_vec(),
            _ => panic!("hello"),
        };
        let hello: ClientFrame = decode_frame(&bytes).unwrap();
        std::fs::write("last-hello", serde_json::to_vec(&hello).unwrap()).unwrap();
        if let ClientFrame::Hello { session_id, .. } = &hello {
            eprintln!("fixture-attached-{}", session_id.as_str());
        }
        let environment = EnvironmentKey {
            connection_id: uuid::Uuid::new_v4(),
            generation: uuid::Uuid::new_v4(),
        };
        ws.send(WsMessage::Binary(
            encode_frame(&ServerFrame::Welcome {
                environment: environment.clone(),
                heartbeat_seconds: 5,
                lease_seconds: 15,
            })
            .unwrap()
            .into(),
        ))
        .await
        .unwrap();
        let disconnect_case =
            std::env::var("KODRIK_TUI_CASE").as_deref() == Ok("remote-device-disconnect");
        while let Some(Ok(frame)) = ws.recv().await {
            if let WsMessage::Binary(bytes) = frame {
                match decode_frame::<ClientFrame>(&bytes).unwrap() {
                    ClientFrame::Heartbeat { .. } => {
                        if disconnect_case && std::path::Path::new("disconnect-device").exists() {
                            break;
                        }
                        if ws
                            .send(WsMessage::Binary(
                                encode_frame(&ServerFrame::HeartbeatAck {
                                    environment: environment.clone(),
                                })
                                .unwrap()
                                .into(),
                            ))
                            .await
                            .is_err()
                        {
                            break;
                        }
                    }
                    ClientFrame::Close { .. } => {
                        std::fs::write("local-detached", b"1").unwrap();
                        break;
                    }
                    _ => (),
                }
            }
        }
    }
    async fn command(
        State(state): State<Arc<Mutex<RemoteChatSnapshot>>>,
        Json(command): Json<ChatCommand>,
    ) -> axum::response::Response {
        if matches!(command, ChatCommand::New)
            && std::env::var("KODRIK_TUI_CASE").as_deref() == Ok("remote-start-offline")
            && !Path::new("online").exists()
        {
            return axum::http::StatusCode::SERVICE_UNAVAILABLE.into_response();
        }
        if matches!(&command,ChatCommand::Send{text,..} if text=="slow") {
            std::fs::write("slow-request", b"1").unwrap();
            eprintln!("fixture-slow-request");
            tokio::time::sleep(Duration::from_secs(60)).await;
        }
        let mut view = state.lock().unwrap();
        view.revision += 1;
        let value = match command {
            ChatCommand::Models => {
                let count = std::fs::read_to_string("model-lists")
                    .unwrap_or_default()
                    .parse::<usize>()
                    .unwrap_or(0)
                    + 1;
                std::fs::write("model-lists", count.to_string()).unwrap();
                eprintln!("fixture-model-list-{count}");
                json!({"models":["smart"],"default_model":"server-test-model","model_names":{"smart":"fixture-chosen-model"}})
            }
            ChatCommand::SetModel { model } => {
                assert!(model.as_deref().is_none_or(|id| id == "smart"));
                std::fs::write("selected-model", model.as_deref().unwrap_or("default")).unwrap();
                eprintln!("fixture-model-selected");
                if model.is_none() {
                    eprintln!("fixture-model-default");
                }
                view.run.as_mut().unwrap()["model"] =
                    json!(model.as_deref().unwrap_or("server-test-model"));
                view.run.as_mut().unwrap()["model_override"] = json!(model);
                serde_json::Value::Null
            }
            ChatCommand::Send {
                text,
                request_id,
                follow_up,
            } => {
                assert_eq!(follow_up, text == "queue this after the answer");
                if follow_up {
                    view.run.as_mut().unwrap()["queued"] =
                        json!([{"request_id":request_id,"text":text}]);
                    return axum::Json(json!({"status":"Queued"})).into_response();
                }
                assert_ne!(text.trim(), "/stats", "Stats must not reach generation");
                assert!(
                    !matches!(text.split_whitespace().next(), Some("/model" | "/models")),
                    "Model commands must not reach generation"
                );
                view.messages.push(json!({"id":"server-session:2","role":"assistant","parts":[{"type":"text","text":format!("remote echo: {text}")}]}));
                if text == "uncertain" {
                    use std::io::Write;
                    writeln!(
                        std::fs::OpenOptions::new()
                            .create(true)
                            .append(true)
                            .open("admitted")
                            .unwrap(),
                        "{request_id}"
                    )
                    .unwrap();
                    return axum::http::StatusCode::SERVICE_UNAVAILABLE.into_response();
                }
                json!({"queued":true})
            }
            ChatCommand::SubmissionStatus { request_id } => {
                let admitted = std::fs::read_to_string("admitted").unwrap_or_default();
                if admitted.lines().any(|line| line == request_id.to_string()) {
                    json!({"status":"Done","session_id":"server-session"})
                } else {
                    serde_json::Value::Null
                }
            }
            ChatCommand::RecallQueued { request_id } => {
                let run = view.run.as_mut().unwrap();
                assert_eq!(run["queued"][0]["request_id"], json!(request_id));
                run["queued"] = json!([]);
                std::fs::write("queue-recalled", b"1").unwrap();
                json!({"recalled":true})
            }
            ChatCommand::Stop => {
                view.run = Some(json!({"busy":false,"phase":"Cancelled"}));
                serde_json::Value::Null
            }
            ChatCommand::New => {
                assert!(
                    !std::path::Path::new("last-hello").exists()
                        || std::path::Path::new("local-detached").exists(),
                    "New dispatched before detach"
                );
                if std::env::var("KODRIK_TUI_CASE").as_deref() == Ok("remote-draft-startup") {
                    view.messages.clear();
                    view.run = None;
                }
                let subsequent = std::path::Path::new("new-requested").exists();
                std::fs::write("new-requested", b"1").unwrap();
                json!({"id": if subsequent { "next-session" } else { "new-session" }})
            }
            ChatCommand::Select { session_id } => {
                std::fs::write("selected-session", session_id.as_str()).unwrap();
                json!({"id":session_id})
            }
            ChatCommand::SelectVersion {
                session_id,
                user_turn,
            } => {
                assert_eq!(user_turn, 0);
                std::fs::write("selected-version", session_id.as_str()).unwrap();
                json!({"id":session_id})
            }
            ChatCommand::DecideApproval { approval_id, allow } => {
                assert_eq!(approval_id, "approval");
                std::fs::write(
                    "approval-decision",
                    if allow { "allowed" } else { "denied" },
                )
                .unwrap();
                eprintln!("fixture-approval-decided");
                if std::env::var("KODRIK_TUI_CASE").as_deref() == Ok("remote-approval-unavailable")
                {
                    // Exercise PTY backpressure after the parent has observed the decision.
                    eprintln!("{}", " ".repeat(128 * 1024));
                }
                view.run.as_mut().unwrap()["command_approvals"] = json!([]);
                serde_json::Value::Null
            }
            ChatCommand::TrustApproval { approval_id } => {
                assert_eq!(approval_id, "approval");
                std::fs::write("approval-decision", "trusted").unwrap();
                eprintln!("fixture-approval-decided");
                view.run.as_mut().unwrap()["command_approvals"] = json!([]);
                serde_json::Value::Null
            }
            ChatCommand::Edit { text, .. } => {
                if std::env::var("KODRIK_TUI_CASE").as_deref() == Ok("remote-edit-success") {
                    std::fs::write("edited-text", text).unwrap();
                    return Json(json!({"id":"edited-branch"})).into_response();
                }
                return (
                    axum::http::StatusCode::CONFLICT,
                    Json(json!({"error":"fixture edit denied"})),
                )
                    .into_response();
            }
            _ => serde_json::Value::Null,
        };
        Json(value).into_response()
    }
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    if std::env::var("KODRIK_TUI_CASE").is_ok_and(|case| case.starts_with("remote-approval")) {
        state.lock().unwrap().run.as_mut().unwrap()["command_approvals"] = json!([{"id":"approval","run_id":"run","call_id":"call","cmd":"echo hi","workdir":null,"reason":"ask","reason_code":""}]);
    }
    if std::env::var("KODRIK_TUI_CASE").as_deref() == Ok("remote-approval-unavailable") {
        let mut view = state.lock().unwrap();
        view.run.as_mut().unwrap()["command_approvals"] = json!([]);
        view.run.as_mut().unwrap()["approval_unavailable"] =
            json!({"id":"approval","tool_name":"apply_patch"});
    }
    let address = listener.local_addr().unwrap();
    let app = Router::new()
        .route(
            "/api/remote/chat/sessions",
            get(|axum::extract::Query(query): axum::extract::Query<std::collections::HashMap<String,String>>| async move {
                let case=std::env::var("KODRIK_TUI_CASE").unwrap_or_default();
                if case.starts_with("remote-sessions-") && query.contains_key("offset") {
                    let offset=query["offset"].parse::<usize>().unwrap();
                    let limit=query["limit"].parse::<usize>().unwrap();
                    assert_eq!(query.get("directory").map(String::as_str), std::env::current_dir().unwrap().canonicalize().unwrap().to_str());
                    assert_eq!(limit, 20);
                    if case=="remote-sessions-slow" {
                        std::fs::write("sessions-request",b"1").unwrap();
                        while !std::path::Path::new("sessions-release").exists() {
                            tokio::time::sleep(Duration::from_millis(10)).await;
                        }
                    }
                    if (case=="remote-sessions-retry" || case=="remote-sessions-pages-retry" && offset==20) && !std::path::Path::new("sessions-failed").exists() {
                        std::fs::write("sessions-failed",b"1").unwrap();
                        return axum::http::StatusCode::SERVICE_UNAVAILABLE.into_response();
                    }
                    if case.starts_with("remote-sessions-pages") {
                        std::fs::write(format!("sessions-page-{offset}"),b"1").unwrap();
                        let rows=(offset..(offset+limit).min(35)).map(|index|json!({"id":format!("session-{index}"),"title":format!("Paged conversation {index}")})).collect::<Vec<_>>();
                        return Json(json!(rows)).into_response();
                    }
                }
                Json(json!([{"id":"server-session","title":"server conversation"}])).into_response()
            }),
        )
        .route(
            "/api/remote/chat/sessions/{id}",
            get(
                |RoutePath(id): RoutePath<String>,
                 axum::extract::Query(query): axum::extract::Query<
                    std::collections::HashMap<String, String>,
                >,
                 State(state): State<Arc<Mutex<RemoteChatSnapshot>>>| async move {
                    if query.contains_key("cursor") {
                        return axum::http::StatusCode::SERVICE_UNAVAILABLE.into_response();
                    }
                    if std::env::var("KODRIK_TUI_CASE").as_deref() == Ok("remote-start-snapshot")
                        && !Path::new("online").exists()
                    {
                        return axum::http::StatusCode::SERVICE_UNAVAILABLE.into_response();
                    }
                    let mut view = state.lock().unwrap().clone();
                    view.session_id = SessionId::new(id);
                    Json(view).into_response()
                },
            ),
        )
        .route("/api/remote/chat/sessions/{id}/commands", post(command))
        .route(
            "/api/remote/chat/sessions/{id}/events",
            get(
                |RoutePath(id): RoutePath<String>, State(state): State<Arc<Mutex<RemoteChatSnapshot>>>| async move {
                    let mut metadata = serde_json::to_value(&*state.lock().unwrap()).unwrap();
                    metadata["session_id"] = json!(id);
                    let messages = metadata.as_object_mut().unwrap().remove("messages").unwrap();
                    let text = serde_json::to_string(&messages).unwrap();
                    let mut frames = crate::remote::chat_sync::frames("", &text).unwrap();
                    frames.last_mut().unwrap().metadata = Some(metadata);
                    let data = frames.into_iter().map(|frame| format!("data: {}\n\n", serde_json::to_string(&frame).unwrap())).collect::<String>();
                    (
                        [("content-type", "text/event-stream")],
                        data,
                    )
                        .into_response()
                },
            ),
        )
        .route(
            "/api/remote/environment",
            get(|ws: WebSocketUpgrade| async move {
                if std::env::var("KODRIK_TUI_CASE").as_deref() == Ok("remote-failed-attach")
                    || std::path::Path::new("disconnect-device").exists()
                {
                    return axum::http::StatusCode::SERVICE_UNAVAILABLE.into_response();
                }
                ws.on_upgrade(socket)
            }),
        )
        .with_state(state.clone());
    let server = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    std::env::set_current_dir(&dir).unwrap();
    let config = RemoteConfig {
        credential: None,
        server: format!("http://{address}/").parse().unwrap(),
        credential_file: dir.join("remote/device.json"),
        label: "fixture".into(),
        allow_shell: false,
        skills: vec![],
        config_file: None,
        mcp: Default::default(),
        optional_mcp: vec![],
    };
    Credential {
        device_id: uuid::Uuid::new_v4(),
        token: "fixture".into(),
    }
    .save(&config.credential_file)
    .unwrap();
    let environment = crate::remote::local::LocalEnvironment::open(&config, &dir)
        .await
        .unwrap();
    if std::env::var("KODRIK_TUI_CASE").as_deref() != Ok("remote-first-grant") {
        config
            .authorize_manifest(&environment.manifest().unwrap(), || Ok(true))
            .unwrap();
    }
    environment.close().await.unwrap();
    if std::env::var("KODRIK_TUI_CASE").as_deref() == Ok("remote-herdr") {
        use std::os::unix::fs::PermissionsExt;
        let binary = dir.join("herdr-test");
        std::fs::write(
            &binary,
            "#!/bin/sh\nprintf '%s\n' \"$@\" >> \"${0}.log\"\nprintf '\n' >> \"${0}.log\"\n",
        )
        .unwrap();
        std::fs::set_permissions(&binary, std::fs::Permissions::from_mode(0o700)).unwrap();
        // This environment belongs only to the private PTY subprocess.
        unsafe {
            std::env::set_var("HERDR_BIN_PATH", &binary);
            std::env::set_var("HERDR_PANE_ID", "remote-pane");
            std::env::set_var("HERDR_SOCKET_PATH", dir.join("herdr.sock"));
        }
        remote::run_with(
            &config,
            Some(&dir.join("client config.toml")),
            Some("resumed-session"),
        )
        .await
        .unwrap();
    } else {
        remote::run(&config).await.unwrap();
    }
    std::fs::write(dir.join("remote-clean-exit"), b"1").unwrap();
    println!("remote-clean-exit");
    server.abort();
}

#[cfg(unix)]
#[test]
fn remote_start_offline_retries_in_place_without_creating_a_second_session() {
    for case in ["remote-start-offline", "remote-start-snapshot"] {
        let dir = tempfile::tempdir().unwrap();
        let mut terminal = startup_tests::PrivateTerminal::start_case(dir.path(), case);
        terminal.wait_for(b"Server unavailable", 0);
        terminal.wait_for(b"Retry connection", 0);
        std::fs::write(dir.path().join("online"), b"1").unwrap();
        if case == "remote-start-offline" {
            terminal.send(b"\x1b[15~");
        } else {
            let screen = startup_tests::screen_text(&terminal.output);
            let row = screen
                .lines()
                .position(|line| line.contains("Retry connection"))
                .unwrap();
            terminal.send(format!("\x1b[<0;40;{}M", row + 1).as_bytes());
        }
        terminal.wait_for(b"server answer", 0);
        terminal.wait_for(b"fixture-attached-new-session", 0);
        terminal.send(b"\x03");
        terminal.wait_for(b"remote-clean-exit", 0);
    }
}

#[cfg(unix)]
#[test]
fn remote_start_offline_can_exit_without_a_session() {
    let dir = tempfile::tempdir().unwrap();
    let mut terminal =
        startup_tests::PrivateTerminal::start_case(dir.path(), "remote-start-offline");
    terminal.wait_for(b"Retry connection", 0);
    terminal.send(b"\x03");
    terminal.wait_for(b"remote-clean-exit", 0);
    assert!(!dir.path().join("new-requested").exists());
}

#[cfg(unix)]
#[test]
fn remote_pty_loads_server_history_sends_steers_stops_and_exits_without_provider() {
    let dir = tempfile::tempdir().unwrap();
    let mut terminal = startup_tests::PrivateTerminal::start_case(dir.path(), "remote");
    terminal.wait_for(b"server answer", 0);
    terminal.send(b"hello\r");
    terminal.wait_for(b"remote echo: hello", 0);
    terminal.send(b"steering\r");
    terminal.wait_for(b"remote echo: steering", 0);
    terminal.send(b"queue this after the answer\t");
    terminal.wait_for(b"Ctrl+U to recall", 0);
    let since = terminal.output.len();
    terminal.send(b"\x15");
    terminal.wait_for(b"Returned to draft", since);
    assert!(dir.path().join("queue-recalled").exists());
    terminal.send(b"\x03");
    terminal.send(b"\x1b");
    terminal.wait_for(b"Stopped", 0);
    terminal.send(b"\x03");
    terminal.wait_for(b"remote-clean-exit", 0);
}

#[cfg(unix)]
#[test]
fn first_remote_grant_uses_picker_before_sharing_and_is_cached() {
    let dir = tempfile::tempdir().unwrap();
    let has_grant = || {
        std::fs::read_dir(dir.path().join("remote"))
            .unwrap()
            .any(|entry| {
                entry
                    .unwrap()
                    .file_name()
                    .to_string_lossy()
                    .starts_with("device.grant-")
            })
    };
    let mut terminal = startup_tests::PrivateTerminal::start_case(dir.path(), "remote-first-grant");
    terminal.wait_for(b"Grant local environment access?", 0);
    assert!(!dir.path().join("last-hello").exists());
    assert!(!has_grant());
    terminal.send(b"\x1b[27u");
    terminal.wait_for(b"Local access declined", 0);
    terminal.send(b"not sent\r");
    terminal.wait_for(b"Reconnect device: F5", 0);
    assert!(!dir.path().join("last-hello").exists());
    let since = terminal.output.len();
    terminal.send(b"\x1b[15~");
    terminal.wait_for(b"Grant local environment access?", since);
    terminal.send(b"\x1b[A\r");
    terminal.wait_for(b"Local environment attached", 0);
    assert!(has_grant());
    assert!(dir.path().join("last-hello").exists());
    terminal.send(b"\r");
    terminal.wait_for(b"remote echo: not sent", 0);
    terminal.send(b"\x03");
    terminal.wait_for(b"remote-clean-exit", 0);
    assert!(dir.path().join("local-detached").exists());
}

#[cfg(unix)]
#[test]
fn remote_start_attaches_and_switch_transfers_binding_without_confirmation() {
    let dir = tempfile::tempdir().unwrap();
    let mut terminal = startup_tests::PrivateTerminal::start_case(dir.path(), "remote");
    terminal.wait_for(b"server answer", 0);
    terminal.wait_for(b"Local environment attached", 0);
    terminal.send(b"\x1b");
    terminal.wait_for(b"Stopped", 0);
    let since = terminal.output.len();
    terminal.send(b"/new\r");
    terminal.wait_for(b"fixture-attached-next-session", since);
    assert!(dir.path().join("local-detached").exists());
    let hello: serde_json::Value =
        serde_json::from_slice(&std::fs::read(dir.path().join("last-hello")).unwrap()).unwrap();
    assert_eq!(hello["session_id"], "next-session");
    terminal.send(b"\x03");
    terminal.wait_for(b"remote-clean-exit", 0);
}

#[cfg(unix)]
#[test]
fn failed_environment_attachment_keeps_history_visible_but_blocks_sending() {
    let dir = tempfile::tempdir().unwrap();
    let mut terminal =
        startup_tests::PrivateTerminal::start_case(dir.path(), "remote-failed-attach");
    terminal.wait_for(b"server answer", 0);
    terminal.wait_for(b"Local attachment failed", 0);
    terminal.send(b"not sent\r");
    terminal.wait_for(b"Reconnect device: F5", 0);
    terminal.send(b"\x03\x03");
    terminal.wait_for(b"remote-clean-exit", 0);
}

#[cfg(unix)]
#[test]
fn remote_device_disconnect_blocks_send_until_reconnect_without_replay() {
    let dir = tempfile::tempdir().unwrap();
    let mut terminal =
        startup_tests::PrivateTerminal::start_case(dir.path(), "remote-device-disconnect");
    terminal.wait_for(b"Local environment attached", 0);
    let disconnect = dir.path().join("disconnect-device");
    std::fs::write(&disconnect, b"1").unwrap();
    terminal.wait_for(b"Local environment disconnected", 0);
    terminal.send(b"held draft\r");
    terminal.wait_for(b"Reconnect device: F5", 0);
    std::fs::remove_file(disconnect).unwrap();
    terminal.wait_for(b"Local environment reconnected", 0);
    assert!(
        !terminal
            .output
            .windows(b"remote echo: held draft".len())
            .any(|row| row == b"remote echo: held draft")
    );
    terminal.send(b"\r");
    terminal.wait_for(b"remote echo: held draft", 0);
    terminal.send(b"\x03");
    terminal.wait_for(b"remote-clean-exit", 0);
}

#[cfg(unix)]
#[test]
fn rejected_remote_edit_preserves_editor_and_original_draft() {
    let dir = tempfile::tempdir().unwrap();
    let mut terminal = startup_tests::PrivateTerminal::start_case(dir.path(), "remote");
    terminal.wait_for(b"server answer", 0);
    terminal.send(b"\x1b");
    terminal.wait_for(b"Stopped", 0);
    terminal.send(b"original draft");
    terminal.send(b"\x1b[27u\x1b[27u");
    terminal.wait_for(b"Enter", 0);
    terminal.send(b"\r");
    terminal.send(b" edited\r");
    terminal.wait_for(b"Remote action not confirmed", 0);
    terminal.send(b"\x1b");
    terminal.wait_for(b"original draft", 0);
    terminal.send(b"\x03\x03");
    terminal.wait_for(b"remote-clean-exit", 0);
}

#[cfg(unix)]
#[test]
fn lost_send_response_checks_original_id_without_resubmitting_effect() {
    let dir = tempfile::tempdir().unwrap();
    let mut terminal = startup_tests::PrivateTerminal::start_case(dir.path(), "remote");
    terminal.wait_for(b"server answer", 0);
    terminal.send(b"uncertain\r");
    terminal.wait_for(b"Remote action not confirmed", 0);
    terminal.send(b"\x03/retry\r");
    terminal.wait_for(b"Original input confirmed", 0);
    assert_eq!(
        std::fs::read_to_string(dir.path().join("admitted"))
            .unwrap()
            .lines()
            .count(),
        1
    );
    terminal.send(b"\x03");
    terminal.wait_for(b"remote-clean-exit", 0);
}

#[cfg(unix)]
#[test]
fn unavailable_remote_approval_cannot_be_allowed_by_typing_its_id() {
    let dir = tempfile::tempdir().unwrap();
    let mut terminal =
        startup_tests::PrivateTerminal::start_case(dir.path(), "remote-approval-unavailable");
    terminal.wait_for(b"Allow is unavailable", 0);
    terminal.send(b"/approve approval\r");
    terminal.wait_for(b"Remote action not confirmed", 0);
    assert!(!dir.path().join("approval-decision").exists());
    terminal.send(b"/deny approval\r");
    terminal.wait_for(b"fixture-approval-decided", 0);
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while !dir.path().join("approval-decision").exists() {
        assert!(
            std::time::Instant::now() < deadline,
            "unreviewable approval could not be rejected"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(
        std::fs::read_to_string(dir.path().join("approval-decision")).unwrap(),
        "denied"
    );
    terminal.send(b"\x03");
    terminal.wait_for(b"remote-clean-exit", 0);
}

#[cfg(unix)]
#[test]
fn remote_approval_keyboard_sends_server_decision() {
    let dir = tempfile::tempdir().unwrap();
    let mut terminal = startup_tests::PrivateTerminal::start_case(dir.path(), "remote-approval");
    terminal.wait_for(b"echo hi", 0);
    terminal.send(b"\r");
    terminal.wait_for(b"fixture-approval-decided", 0);
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while !dir.path().join("approval-decision").exists() {
        assert!(
            std::time::Instant::now() < deadline,
            "approval decision not dispatched"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(
        std::fs::read_to_string(dir.path().join("approval-decision")).unwrap(),
        "allowed"
    );
    terminal.send(b"\x03");
    terminal.wait_for(b"remote-clean-exit", 0);
}

#[cfg(unix)]
#[test]
fn remote_session_picker_and_version_navigation_use_server_commands() {
    let dir = tempfile::tempdir().unwrap();
    let mut terminal = startup_tests::PrivateTerminal::start_case(dir.path(), "remote");
    terminal.wait_for(b"server answer", 0);
    terminal.send(b"\x1b");
    terminal.wait_for(b"Stopped", 0);
    terminal.send(b"/sessions\r");
    terminal.wait_for(b"server conversation", 0);
    let since = terminal.output.len();
    terminal.send(b"\r");
    terminal.wait_for(b"fixture-attached-server-session", since);
    assert_eq!(
        std::fs::read_to_string(dir.path().join("selected-session")).unwrap(),
        "server-session"
    );
    terminal.send(b"\x1b[27u\x1b[27u");
    terminal.wait_for(b"versions", 0);
    terminal.send(b"\x1b[C");
    terminal.wait_for(b"fixture-attached-branch", 0);
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while !dir.path().join("selected-version").exists() {
        assert!(
            std::time::Instant::now() < deadline,
            "version command not dispatched"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(
        std::fs::read_to_string(dir.path().join("selected-version")).unwrap(),
        "branch"
    );
    terminal.send(b"\x03");
    terminal.wait_for(b"remote-clean-exit", 0);
}

#[cfg(unix)]
#[test]
fn remote_sessions_loading_remains_cancellable_and_late_results_stay_closed() {
    let dir = tempfile::tempdir().unwrap();
    let mut terminal =
        startup_tests::PrivateTerminal::start_case(dir.path(), "remote-sessions-slow");
    terminal.wait_for(b"server answer", 0);
    terminal.send(b"\x1b");
    terminal.wait_for(b"Stopped", 0);
    terminal.send(b"/sessions\r");
    terminal.wait_for(b"Loading sessions", 0);
    terminal.send(b"\x1b[27u");
    terminal.send(b"hello\r");
    terminal.wait_for(b"remote echo: hello", 0);
    std::fs::write(dir.path().join("sessions-release"), b"1").unwrap();
    terminal.send(b"\x1b[27u");
    terminal.wait_for(b"Stopped", 0);
    terminal.send(b"/sessions\r");
    terminal.wait_for(b"server conversation", 0);
    terminal.send(b"\x1b[27u");
    terminal.send(b"\x03");
    terminal.wait_for(b"remote-clean-exit", 0);
    assert!(!dir.path().join("selected-session").exists());
}

#[cfg(unix)]
#[test]
fn remote_sessions_paginates_near_end_and_selects_later_page() {
    let dir = tempfile::tempdir().unwrap();
    let mut terminal =
        startup_tests::PrivateTerminal::start_case(dir.path(), "remote-sessions-pages");
    terminal.wait_for(b"server answer", 0);
    terminal.send(b"\x1b");
    terminal.wait_for(b"Stopped", 0);
    terminal.send(b"/sessions\r");
    terminal.wait_for(b"Paged conversation 0", 0);
    assert!(!dir.path().join("sessions-page-20").exists());
    for _ in 0..19 {
        terminal.send(b"\x1b[B");
    }
    terminal.wait_for("❯ Paged conversation 19".as_bytes(), 0);
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while !dir.path().join("sessions-page-20").exists() {
        assert!(
            std::time::Instant::now() < deadline,
            "next page not requested"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    std::thread::sleep(Duration::from_millis(100));
    terminal.send(b"\x1b[B");
    terminal.wait_for(b"Paged conversation 20", 0);
    assert!(dir.path().join("sessions-page-20").exists());
    for _ in 0..14 {
        terminal.send(b"\x1b[B");
    }
    terminal.wait_for(b"Paged conversation 34", 0);
    terminal.send(b"\r");
    terminal.wait_for(b"fixture-attached-session-34", 0);
    assert_eq!(
        std::fs::read_to_string(dir.path().join("selected-session")).unwrap(),
        "session-34"
    );
    assert!(!dir.path().join("sessions-page-35").exists());
    terminal.send(b"\x03");
    terminal.wait_for(b"remote-clean-exit", 0);
}

#[cfg(unix)]
#[test]
fn remote_sessions_error_is_retried_inside_the_picker() {
    let dir = tempfile::tempdir().unwrap();
    let mut terminal =
        startup_tests::PrivateTerminal::start_case(dir.path(), "remote-sessions-retry");
    terminal.wait_for(b"server answer", 0);
    terminal.send(b"\x1b");
    terminal.wait_for(b"Stopped", 0);
    terminal.send(b"/sessions\r");
    terminal.wait_for(b"Could not load sessions", 0);
    terminal.send(b"\x12");
    terminal.wait_for(b"server conversation", 0);
    terminal.send(b"\r");
    terminal.wait_for(b"fixture-attached-server-session", 0);
    terminal.send(b"\x03");
    terminal.wait_for(b"remote-clean-exit", 0);
}

#[cfg(unix)]
#[test]
fn remote_sessions_later_page_failure_keeps_rows_and_retries_same_offset() {
    let dir = tempfile::tempdir().unwrap();
    let mut terminal =
        startup_tests::PrivateTerminal::start_case(dir.path(), "remote-sessions-pages-retry");
    terminal.wait_for(b"server answer", 0);
    terminal.send(b"\x1b");
    terminal.wait_for(b"Stopped", 0);
    terminal.send(b"/sessions\r");
    terminal.wait_for(b"Paged conversation 0", 0);
    for _ in 0..19 {
        terminal.send(b"\x1b[B");
    }
    terminal.wait_for(b"Could not load sessions", 0);
    terminal.wait_for(b"Paged conversation 19", 0);
    terminal.send(b"\x12");
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while !dir.path().join("sessions-page-20").exists() {
        assert!(
            std::time::Instant::now() < deadline,
            "failed page was not retried"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    terminal.send(b"\r");
    terminal.wait_for(b"fixture-attached-session-19", 0);
    terminal.send(b"\x03");
    terminal.wait_for(b"remote-clean-exit", 0);
}

#[test]
fn remote_audit_rejects_ignored_session_or_approval_arguments() {
    assert!(remote::audit_mode("/audit trusted unrelated approval").is_err());
    assert!(remote::audit_mode("/audit allow-all unrelated approval").is_err());
    for input in ["/audit allow-all", "/audit trusted"] {
        assert_eq!(remote::audit_mode(input).unwrap().code(), "trusted");
    }
    assert_eq!(remote::audit_mode("/audit ask").unwrap().code(), "ask");
    assert_eq!(
        remote::audit_mode("/audit read-only").unwrap().code(),
        "read_only"
    );
}

#[test]
fn observer_refresh_keeps_loaded_scrollback_for_the_same_history_revision() {
    let mut current = snapshot();
    current.messages.insert(0,json!({"id":"older","role":"user","user_turn":0,"parts":[{"type":"text","text":"older question"}]}));
    current.previous_cursor = None;
    let latest = snapshot();
    let merged = remote::with_scrollback(&current, latest);
    assert_eq!(merged.messages[0]["id"], "older");
    assert_eq!(merged.messages.len(), 3);
    assert_eq!(merged.previous_cursor, None);
    let mut changed = snapshot();
    changed.revision += 1;
    let replaced = remote::with_scrollback(&current, changed);
    assert_eq!(replaced.messages.len(), 2);
}

#[cfg(unix)]
#[test]
fn remote_trust_shortcut_is_tied_to_displayed_approval_not_generic_mode_change() {
    let dir = tempfile::tempdir().unwrap();
    let mut terminal =
        startup_tests::PrivateTerminal::start_case(dir.path(), "remote-approval-trust");
    terminal.wait_for(b"echo hi", 0);
    terminal.send(b"jj\r");
    terminal.wait_for(b"fixture-approval-decided", 0);
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while !dir.path().join("approval-decision").exists() {
        assert!(
            std::time::Instant::now() < deadline,
            "guarded trust not dispatched"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(
        std::fs::read_to_string(dir.path().join("approval-decision")).unwrap(),
        "trusted"
    );
    terminal.send(b"\x03");
    terminal.wait_for(b"remote-clean-exit", 0);
}

#[cfg(unix)]
#[test]
fn history_failure_after_attach_still_closes_environment_on_exit() {
    let dir = tempfile::tempdir().unwrap();
    let mut terminal =
        startup_tests::PrivateTerminal::start_case(dir.path(), "remote-history-error");
    terminal.wait_for(b"server answer", 0);
    terminal.wait_for(b"Local environment attached", 0);
    terminal.send(b"/older\r");
    terminal.wait_for(b"Remote action not confirmed", 0);
    terminal.send(b"\x03");
    terminal.wait_for(b"remote-clean-exit", 0);
    assert!(dir.path().join("local-detached").exists());
}

#[cfg(unix)]
#[test]
fn remote_copy_uses_laptop_terminal_clipboard_without_server_command() {
    let dir = tempfile::tempdir().unwrap();
    let mut terminal = startup_tests::PrivateTerminal::start_case(dir.path(), "remote");
    terminal.wait_for(b"server answer", 0);
    terminal.send(b"draft");
    terminal.wait_for(b"draft", 0);
    terminal.send(b"\x1b[<0;4;22M\x1b[<32;8;22M\x1b[<0;8;22m");
    terminal.wait_for(b"\x1b]52;", 0);
    terminal.wait_for(b"Copy requested from terminal", 0);
    // Ctrl+C first clears the draft, just as in standalone TUI.
    terminal.send(b"\x03\x03");
    terminal.wait_for(b"remote-clean-exit", 0);
}

#[cfg(unix)]
#[test]
fn remote_unknown_slash_commands_are_sent_as_messages() {
    let dir = tempfile::tempdir().unwrap();
    let mut terminal = startup_tests::PrivateTerminal::start_case(dir.path(), "remote");
    terminal.wait_for(b"server answer", 0);
    for text in ["/nonexistent hello", "/tmp/example.txt", "/models-extra"] {
        terminal.send(format!("{text}\r").as_bytes());
        terminal.wait_for(format!("remote echo: {text}").as_bytes(), 0);
    }
    terminal.send(b"/\x1b[27u\r");
    terminal.wait_for(b"remote echo: /", 0);
    terminal.send(b"\x03");
    terminal.wait_for(b"remote-clean-exit", 0);
}

#[cfg(unix)]
#[test]
fn remote_local_controls_never_become_model_input() {
    let dir = tempfile::tempdir().unwrap();
    let mut terminal = startup_tests::PrivateTerminal::start_case(dir.path(), "remote");
    terminal.wait_for(b"server answer", 0);
    terminal.send(b"/stats\r");
    terminal.wait_for(b"Total: 45", 0);
    terminal.send(b"/audit\r");
    terminal.wait_for(b"Tool mode", 0);
    terminal.send(b"\x1b[27u");
    terminal.send(b"/audit status\r");
    terminal.wait_for(b"Current server tool mode", 0);
    terminal.send(b"/language en\r");
    terminal.wait_for(b"Interface language: English", 0);
    terminal.send(b"/attach no\r");
    terminal.wait_for(b"Unknown remote command", 0);
    terminal.send(b"\x03");
    terminal.wait_for(b"remote-clean-exit", 0);
}

#[cfg(unix)]
#[test]
fn successful_remote_edit_selects_server_branch_and_transfers_access() {
    let dir = tempfile::tempdir().unwrap();
    let mut terminal =
        startup_tests::PrivateTerminal::start_case(dir.path(), "remote-edit-success");
    terminal.wait_for(b"server answer", 0);
    terminal.send(b"\x1b");
    terminal.wait_for(b"Stopped", 0);
    terminal.send(b"\x1b[27u\x1b[27u");
    terminal.wait_for(b"versions", 0);
    terminal.send(b"\r\x05 changed\r");
    terminal.wait_for(b"fixture-attached-edited-branch", 0);
    assert_eq!(
        std::fs::read_to_string(dir.path().join("selected-session")).unwrap(),
        "edited-branch"
    );
    assert_eq!(
        std::fs::read_to_string(dir.path().join("edited-text")).unwrap(),
        "server question changed"
    );
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    loop {
        let hello: serde_json::Value =
            serde_json::from_slice(&std::fs::read(dir.path().join("last-hello")).unwrap()).unwrap();
        if hello["session_id"] == "edited-branch" {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "edited branch not attached"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    terminal.send(b"\x03");
    terminal.wait_for(b"remote-clean-exit", 0);
}

#[cfg(unix)]
#[test]
fn exit_during_unanswered_http_request_closes_local_binding_promptly() {
    let dir = tempfile::tempdir().unwrap();
    let mut terminal = startup_tests::PrivateTerminal::start_case(dir.path(), "remote");
    terminal.wait_for(b"server answer", 0);
    terminal.wait_for(b"Local environment attached", 0);
    terminal.send(b"slow\r");
    terminal.wait_for(b"fixture-slow-request", 0);
    assert!(dir.path().join("slow-request").exists());
    terminal.send(b"\x03");
    terminal.wait_for(b"remote-clean-exit", 0);
    assert!(dir.path().join("local-detached").exists());
}

#[test]
fn old_observer_cannot_reset_revision_after_same_session_selection() {
    assert!(!remote::current_observer(2, 1));
    assert!(remote::current_observer(2, 2));
}

#[test]
fn remote_compaction_only_runs_while_preparing_and_unfinished() {
    let mut app = App::default();
    let mut view = snapshot();
    for (status, finished, active) in [
        ("preparing", false, true),
        ("preparing", true, false),
        ("ready", false, false),
        ("applied", true, false),
        ("failed", false, false),
        ("cancelled", false, false),
        ("stale", false, false),
    ] {
        view.run.as_mut().unwrap()["compaction"] = json!({
            "status":status,"progress":{"finished_at":if finished {json!("2026-11-07T10:00:00Z")} else {json!(null)}}
        });
        remote::project(&mut app, &view).unwrap();
        assert_eq!(app.compacting, active, "{status}, finished={finished}");
    }
    view.run.as_mut().unwrap()["compaction"] = json!(null);
    remote::project(&mut app, &view).unwrap();
    assert!(!app.compacting);
}

#[cfg(unix)]
#[test]
fn remote_start_requests_a_new_draft_instead_of_resuming_the_last_session() {
    let dir = tempfile::tempdir().unwrap();
    let mut terminal =
        startup_tests::PrivateTerminal::start_case(dir.path(), "remote-draft-startup");
    terminal.wait_for(b"fixture-attached-new-session", 0);
    assert!(!startup_tests::screen_text(&terminal.output).contains("server answer"));
    assert!(dir.path().join("new-requested").exists());
    let hello: serde_json::Value =
        serde_json::from_slice(&std::fs::read(dir.path().join("last-hello")).unwrap()).unwrap();
    assert_eq!(hello["session_id"], "new-session");
    terminal.send(b"\x03");
    terminal.wait_for(b"remote-clean-exit", 0);
}

#[cfg(unix)]
#[test]
fn remote_herdr_reports_and_resumes_without_creating_a_new_session() {
    let dir = tempfile::tempdir().unwrap();
    let mut terminal = startup_tests::PrivateTerminal::start_case(dir.path(), "remote-herdr");
    terminal.wait_for(b"server answer", 0);
    terminal.wait_for(b"fixture-attached-resumed-session", 0);
    terminal.send(b"hello\r");
    terminal.wait_for(b"remote echo: hello", 0);
    terminal.send(b"\x03");
    terminal.wait_for(b"remote-clean-exit", 0);
    assert!(!dir.path().join("new-requested").exists());
    let log = std::fs::read_to_string(dir.path().join("herdr-test.log")).unwrap();
    assert!(log.contains("report-agent\nremote-pane\n"), "{log}");
    assert!(
        log.contains("--agent-session-id\nresumed-session\n"),
        "{log}"
    );
    assert!(
        log.contains("--\nkodrik\n--remote\n--remote-session\nresumed-session\n--remote-config\n"),
        "{log}"
    );
    assert!(log.contains("client config.toml\n"), "{log}");
    assert!(log.contains("release-agent\nremote-pane\n"), "{log}");
}

#[test]
fn remote_model_override_tracks_server_and_clears_on_default() {
    let mut app = App::default();
    let mut view = snapshot();
    view.run.as_mut().unwrap()["model_override"] = json!("selected-model");
    remote::project(&mut app, &view).unwrap();
    assert_eq!(app.model_override.as_deref(), Some("selected-model"));
    view.run.as_mut().unwrap()["model_override"] = serde_json::Value::Null;
    remote::project(&mut app, &view).unwrap();
    assert_eq!(app.model_override, None);
}

#[cfg(unix)]
#[test]
fn remote_models_picker_selects_and_resets_without_sending_model_input() {
    let dir = tempfile::tempdir().unwrap();
    let mut terminal = startup_tests::PrivateTerminal::start_case(dir.path(), "remote");
    terminal.wait_for(b"server answer", 0);
    terminal.send(b"\x1b");
    terminal.wait_for(b"Stopped", 0);
    terminal.send(b"/language ru\r");
    terminal.wait_for("Язык интерфейса: русский".as_bytes(), 0);
    terminal.send(b"/models\r");
    terminal.wait_for(b"fixture-model-list-1", 0);
    terminal.wait_for("Умная · fixture-chosen-model".as_bytes(), 0);
    terminal.send(b"\x1b[B\r");
    terminal.wait_for(b"fixture-model-selected", 0);
    assert_eq!(
        std::fs::read_to_string(dir.path().join("selected-model")).unwrap(),
        "smart"
    );
    terminal.send(b"/models\r");
    terminal.wait_for(b"fixture-model-list-2", 0);
    terminal.send(b"\x1b[A\r");
    terminal.wait_for(b"fixture-model-default", 0);
    assert_eq!(
        std::fs::read_to_string(dir.path().join("selected-model")).unwrap(),
        "default"
    );
    terminal.send(b"\x03");
    terminal.wait_for(b"remote-clean-exit", 0);
}

#[test]
fn remote_transcript_rebuilds_full_tool_data_without_stale_indices() {
    let mut app = App::default();
    let mut view = snapshot();
    remote::project(&mut app, &view).unwrap();
    assert!(
        app.transcript
            .full_tools
            .values()
            .any(|text| text.contains("contents"))
    );
    assert!(
        app.transcript
            .messages
            .iter()
            .any(|message| message.content.ends_with("│ contents"))
    );
    view.messages[1]["parts"][0]["output"] =
        json!({"error":"first line\nsecond line\nthird line\nfourth line\nfifth line\nsixth line"});
    remote::project(&mut app, &view).unwrap();
    let compact = app.display_messages();
    let tool = compact
        .iter()
        .find(|message| message.content.starts_with("read_file"))
        .unwrap();
    assert!(tool.content.ends_with(
        "│ first line\n│ second line\n│ third line\n│ fourth line\n+ 2 lines (Ctrl+T to expand)"
    ));
    assert!(matches!(
        tool.role,
        AppMessageRole::Tool(super::ToolState::Failed)
    ));
    app.tools_expanded = true;
    let expanded = app.display_messages();
    let tool = expanded
        .iter()
        .find(|message| message.content.starts_with("read_file"))
        .unwrap();
    assert!(tool.content.ends_with("│ fifth line\n│ sixth line"));
    assert!(!tool.content.contains("Ctrl+T"));
    assert!(
        !app.transcript
            .full_tools
            .values()
            .any(|text| text.contains("contents"))
    );
}
