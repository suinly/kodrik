mod app;
mod approvals;
mod clipboard;
mod composer;
mod directory_prompt;
mod file_search;
mod footer;
mod herdr;
mod images;
mod instance;
mod markdown;
mod models;
mod navigation;
mod question_picker;
pub(crate) mod remote;
#[cfg(test)]
mod remote_tests;
mod session_picker;
mod skill_picker;
#[cfg(all(test, unix))]
mod startup_tests;
mod stats;
mod terminal;
mod theme;
mod transcript;
mod ui;
mod update;
mod view;
mod wrap;

use crate::agent::message::{MessageVisibility, WakeupInput};
use std::{
    collections::HashMap,
    io::{self, IsTerminal, Write},
    num::NonZeroU64,
    path::Path,
    sync::{Arc, Mutex},
    time::Duration,
};

use crossterm::event::{
    self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseEventKind,
};
use tokio::{
    sync::{mpsc, oneshot},
    task::JoinSet,
};

#[cfg(test)]
use crate::gateway::InterfaceId;
use crate::{
    agent::{
        AgentEvent,
        message::Message,
        session::{Session, SessionId, SessionStore},
    },
    bootstrap::build_app,
    config::Config,
    gateway::IncomingMessage,
    i18n::Language,
};
use app::{App, AppMessageRole, Status, ToolState};
use terminal::Tui;

type LiveToolImages = Arc<Mutex<HashMap<String, Vec<crate::agent::Image>>>>;

fn is_stop_job(input: &str) -> bool {
    input.split_whitespace().next() == Some("/stop-job")
}

fn stop_job_id(input: &str) -> Option<uuid::Uuid> {
    let mut args = input.split_whitespace().skip(1);
    let id = uuid::Uuid::parse_str(args.next()?).ok()?;
    args.next().is_none().then_some(id)
}

fn job_stop_notice(app: &mut App, result: anyhow::Result<Option<bool>>) {
    let message = match result {
        Ok(Some(true)) => app.language.pick(
            "Background stop requested",
            "Запрошена остановка фоновой задачи",
        ),
        Ok(Some(false)) => app.language.pick(
            "No active background job with that ID",
            "Нет активной фоновой задачи с таким ID",
        ),
        Ok(None) => app
            .language
            .pick("Usage: /stop-job JOB_ID", "Использование: /stop-job JOB_ID"),
        Err(error) => {
            app.set_copy_notice(format!(
                "{}: {error:#}",
                app.language.pick(
                    "Could not confirm stop request",
                    "Не удалось подтвердить запрос на остановку"
                )
            ));
            return;
        }
    };
    app.set_copy_notice(message.into());
}

pub async fn run(config: &Config, slot: Option<NonZeroU64>) -> anyhow::Result<()> {
    let language_path = crate::config::data_dir()?.join("tui-language");
    let language = load_language(&language_path, Language::from_environment())?;
    anyhow::ensure!(
        std::io::stdin().is_terminal() && std::io::stderr().is_terminal(),
        language.pick(
            "TUI requires an interactive terminal; use kodrik ask <prompt> for one-shot requests",
            "Для TUI нужен интерактивный терминал; для разового запроса используйте kodrik ask <prompt>"
        )
    );
    let context = build_app(config).await?;
    let instance = instance::Instance::claim(&context.agent_runner, slot).await?;
    let model = context.agent_runner.model_identity();
    run_session(
        context.agent_runner,
        instance.conversation.clone(),
        instance.slot,
        model,
        language,
        &language_path,
        context.wakeups,
    )
    .await
}

async fn run_session(
    runner: Arc<crate::agent::AgentRunner>,
    session_id: SessionId,
    slot: u64,
    model: String,
    language: Language,
    language_path: &Path,
    wakeups: crate::agent::reminders::ReminderStore,
) -> anyhow::Result<()> {
    runner.prepare_session(&session_id).await?;
    let mut reporter = herdr::Reporter::start(slot);
    let result = run_session_inner(
        runner.clone(),
        session_id,
        model,
        language,
        language_path,
        &mut reporter,
        &wakeups,
    )
    .await;
    reporter.finish().await;
    if result.is_ok() {
        runner.finish_learning().await;
    }
    result
}

async fn run_session_inner(
    runner: Arc<crate::agent::AgentRunner>,
    session_id: SessionId,
    model: String,
    language: Language,
    language_path: &Path,
    reporter: &mut herdr::Reporter,
    wakeups: &crate::agent::reminders::ReminderStore,
) -> anyhow::Result<()> {
    let recovery = runner.recover(crate::agent::recovery::RecoveryTarget::Conversation(
        session_id.clone(),
    ));
    tokio::pin!(recovery);
    let mut recovering = true;

    let session = runner.load_session(session_id.clone()).await?;
    let mut app = App {
        language,
        status: Status::Recovering,
        context_compaction_threshold: runner.context_compaction_threshold(),
        ..Default::default()
    };
    app.model = model;
    restore_history(&mut app, &session);
    models::refresh(&mut app, &runner, &session)?;
    refresh_session_cost(&mut app, &runner, &session).await;
    refresh_versions(&mut app, &runner, &session).await?;
    approvals::refresh(&mut app, &runner, &session_id).await?;
    refresh_waiting(&mut app, &runner, &session_id).await;

    let mut tui = Tui::enter()?;
    let update = update::check();
    tokio::pin!(update);
    let mut checking_update = true;
    let mut tick = tokio::time::interval(Duration::from_millis(100));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut history_tick = tokio::time::interval(Duration::from_secs(1));
    history_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut history_revision = None;
    let mut title_session = None;
    let mut approval_tick = tokio::time::interval(Duration::from_secs(1));
    approval_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let (progress_tx, mut progress_rx) = mpsc::channel(32);
    let live_tool_images = LiveToolImages::default();
    let mut requests = JoinSet::new();
    let mut copies = clipboard::Copies::default();
    let (input_tx, input_rx) = mpsc::unbounded_channel::<IncomingMessage>();
    let mut idle_inputs = Some(input_rx);
    let mut cancel_request: Option<oneshot::Sender<()>> = None;
    let mut redraw = true;
    let mut drawn_size = None;
    let directory = std::env::current_dir()?.canonicalize()?;
    app.composer.file_search = file_search::FileSearch::new(directory.clone());
    let directory = directory
        .to_str()
        .ok_or_else(|| anyhow::anyhow!("Non-UTF8 working directory"))?;
    let mut pages = session_picker::Pages::default();

    let shutdown = super::shutdown_signal();
    tokio::pin!(shutdown);
    while !app.should_quit {
        if let Some(inputs) = idle_inputs.as_mut()
            && let Ok(mut input) = inputs.try_recv()
        {
            if runner
                .submission_finished(&session_id, &input.request_id)
                .await?
            {
                redraw |= refresh_waiting(&mut app, &runner, &session_id).await;
                continue;
            }
            if let Some(next) = runner.next_input(&session_id).await?
                && next.request_id != input.request_id
            {
                input_tx.send(input)?;
                input = next;
            }

            let inputs = idle_inputs.take().unwrap();
            let runner = runner.clone();
            let session_id = session_id.clone();
            let progress = progress_tx.clone();
            let images = live_tool_images.clone();
            let (cancel, cancelled) = oneshot::channel();
            cancel_request = Some(cancel);
            app.compacting = false;
            app.compaction_progress = None;
            app.status = Status::Working;
            app.task_started_at = Some(chrono::Utc::now());
            app.task_finished_at = None;
            app.task_first_row = Some(app.messages.len());
            redraw = true;
            requests.spawn(async move {
                let message = input;
                let result = AgentEvent::with_tool_images(
                    images,
                    runner.run_with_cancel(
                        session_id,
                        message,
                        Some(progress),
                        Some(cancelled),
                        None,
                    ),
                )
                .await;
                (result, inputs)
            });
        }
        pages.refresh(&mut app, |query, limit, offset| {
            let store = runner.sqlite_store();
            let scope = crate::agent::session::picker::Scope::Local(directory.to_owned());
            let empty = language.pick("Empty session", "Пустой сеанс");
            async move {
                let store =
                    store.ok_or_else(|| anyhow::anyhow!("Session picker requires SQLite"))?;
                Ok(store
                    .picker_page(scope, query, limit, offset)
                    .await?
                    .into_iter()
                    .map(|row| {
                        (
                            row.id,
                            session_picker::Entry::new(
                                row.title.unwrap_or_else(|| empty.into()),
                                row.updated_at.as_deref(),
                                row.pinned,
                            ),
                        )
                    })
                    .collect())
            }
        });
        if reporter.reports_app_title() && title_session != app.session {
            title_session = app.session.clone();
            refresh_session_title(&mut app, &runner).await;
            if app.session_title.is_none()
                && let Some(id) = &app.session
            {
                runner.schedule_conversation_title(id.clone());
            }
        }
        reporter.update(&app);
        redraw |= app.refresh_file_search().await;
        if redraw {
            drawn_size = Some(crossterm::terminal::size()?);
            tui.draw(&mut app)?;
            redraw = false;
        }
        tokio::select! {
            version = &mut update, if checking_update => {
                checking_update = false;
                if let Some(version) = version {
                    update::notify(&mut app, &version);
                    redraw = true;
                }
            },
            result = pages.next() => {
                pages.receive(&mut app, result);
                redraw = true;
            },
            report = &mut recovery, if recovering => {
                recovering = false;
                let mut report = report?;
                let stopped = matches!(app.status, Status::Stopping);
                if stopped {
                    report.blocked.retain(|(_, reason)| !reason.starts_with("Stopped by user"));
                }
                let session = runner.load_session(session_id.clone()).await?;
                app.messages.clear();
                app.history_images.clear();
                app.full_tools.clear();
                app.job_rows.clear();
                app.live_tools.clear();
                app.shown_approvals.clear();
                app.pending_tools.clear();
                app.streaming_message = None;
                restore_history(&mut app, &session);
                models::refresh(&mut app, &runner, &session)?;
                refresh_session_cost(&mut app, &runner, &session).await;
                refresh_versions(&mut app, &runner, &session).await?;
                approvals::refresh(&mut app, &runner, &session_id).await?;
                app.status = if !report.blocked.is_empty() {
                    Status::Error
                } else if stopped || !report.cancelled.is_empty() {
                    Status::Stopped
                } else {
                    Status::Ready
                };
                for (id, reason) in report.blocked {
                    app.push_kodrik_message(format!("{} {id}: {reason}", app.language.pick("Recovery blocked for", "Восстановление заблокировано для")));
                }
                redraw = true;
            },
            _ = &mut shutdown => { app.should_quit = true; runner.suspend(); },
            event = next_terminal_event() => {
                if let Ok(ref event) = event
                    && let Some(action) = app.question_event(event)
                {
                    use question_picker::Action;
                    let result = match action {
                        Action::Submit(question_id, answer) if app.pending_question.is_none() => async {
                            let message = runner.answer_async_question(&session_id,app.session.as_ref().ok_or_else(||anyhow::anyhow!("Missing question session"))?,question_id,"local_tui",answer).await?.ok_or_else(||anyhow::anyhow!("Question no longer pending"))?;
                            input_tx.send(message)?;
                            refresh_waiting(&mut app, &runner, &session_id).await;
                            Ok(())
                        }.await,
                        Action::Close => Ok(()),
                        Action::Submit(question_id, answer) if !recovering && idle_inputs.is_some() => async {
                            let store = runner.sqlite_store().ok_or_else(|| anyhow::anyhow!("Missing session store"))?;
                            let run = store.unfinished_runs().await?.into_iter().find(|r| r.conversation_id == session_id.as_str()).ok_or_else(|| anyhow::anyhow!("Question no longer pending"))?;
                            anyhow::ensure!(store.answer_question(&run.id, &SessionId::new(&run.session_id), question_id, "local_tui", answer).await?, "Question no longer pending");
                            app.set_pending_question(None);
                            if let Ok(session) = runner.load_session(session_id.clone()).await {
                                refresh_history(&mut app, &session);
                            }
                            let inputs = idle_inputs.take().unwrap();
                            let runner = runner.clone();
                            let id = session_id.clone();
                            app.status = Status::Working;
                            app.task_started_at = Some(chrono::Utc::now());
                            app.task_finished_at = None;
                            app.task_first_row = Some(app.messages.len());
                            requests.spawn(async move {
                                let result = async {
                                    let report = runner.recover(crate::agent::recovery::RecoveryTarget::Conversation(id)).await?;
                                    if let Some((_, reason)) = report.blocked.into_iter().next() { anyhow::bail!("{reason}"); }
                                    if let Some((_, answer)) = report.completed.into_iter().next() { Ok(answer) }
                                    else { Err(crate::agent::tools::ask_user::Waiting.into()) }
                                }.await;
                                (result, inputs)
                            });
                            Ok(())
                        }.await,
                        Action::Cancel if !recovering => runner.cancel_conversation(&session_id).await.map(|()| {
                            app.set_pending_question(None);
                            app.status = Status::Stopped;
                        }),
                        Action::Exit => { app.should_quit = true; runner.suspend(); Ok(()) },
                        Action::Submit(..) | Action::Cancel => Err(anyhow::anyhow!(app.language.pick("Please wait a moment", "Подождите немного"))),
                        Action::Handled => Ok(()),
                    };
                    if let Err(error) = result { app.question_picker.error = error.to_string(); }
                    redraw = true;
                    continue;
                }
                match event {
                    Ok(Event::Key(key)) if matches!(key.kind, KeyEventKind::Press | KeyEventKind::Repeat) => {
                        if matches!(key.code, KeyCode::Enter | KeyCode::Esc) && key.kind != KeyEventKind::Press {
                            continue;
                        }
                        if let Some(picker) = app.skill_picker.as_mut() {
                            use skill_picker::Decision;
                            if matches!(key.code, KeyCode::Char('c' | 'C' | 'с' | 'С')) && key.modifiers.contains(KeyModifiers::CONTROL) {
                                app.should_quit = true;
                            } else {
                                match picker.key(key) {
                                    Decision::KeepOpen => {},
                                    Decision::Cancel => app.skill_picker = None,
                                    decision => {
                                        let names = match &decision { Decision::Save(names) => Some(names.as_slice()), _ => None };
                                        let result = picker.save_ordinary(&crate::config::data_dir()?.join("config.toml"), names);
                                        app.skill_picker = None;
                                        let message = match result {
                                            Ok(()) => app.language.pick("Skill selection saved for new sessions.", "Выбор скиллов сохранён для новых сеансов.").into(),
                                            Err(error) => format!("{}: {error}", app.language.pick("Could not save skills", "Не удалось сохранить скиллы")),
                                        };
                                        app.push_kodrik_message(message);
                                    }
                                }
                            }
                            redraw = true;
                            continue;
                        }
                        if app.tool_details_key(key) { redraw = true; continue; }
                        if app.recall_queue_key(key) {
                            if let Some(id) = app.queued_draft_to_recall() {
                                match runner.recall_tui_follow_up(&session_id, &id.to_string()).await {
                                    Ok(recalled) => {
                                        app.finish_queue_recall(recalled);
                                        refresh_waiting(&mut app, &runner, &session_id).await;
                                    }
                                    Err(error) => app.set_copy_notice(format!("{}: {error}", app.language.pick("Could not recall message", "Не удалось вернуть сообщение"))),
                                }
                            }
                            redraw = true;
                            continue;
                        }
                        if images::key(key) { images::clipboard(&mut app).await; redraw = true; continue; }
                        match selection_command(&mut app, key) {
                            Some(SelectionCommand::Clear) => { app.navigation.escape = None; redraw = true; continue; }
                            Some(SelectionCommand::Copy(text)) => {
                                copies.request(app.view.selection_id(), text);
                                continue;
                            }
                            None => {}
                        }
                        if app.model_picker.is_some() {
                            if let Some(input) = app.update(key) { models::handle_command(&mut app, &runner, &session_id, &input).await; }
                            redraw = true;
                            continue;
                        }
                        if app.approval.is_some() || app.audit_picker.is_some() {
                            if let Some(input) = app.update(key) {
                                approvals::handle_command(&mut app, &runner, &session_id, &input).await;
                            }
                            redraw = true;
                            continue;
                        }
                        if app.navigation.selected.is_some() || (app.navigation.editing.is_some() && key.code == KeyCode::Esc) {
                            let user_turn = app.selected_user_turn();
                            app.update(key);
                            if let Some(id) = app.navigation.pending_version.take() {
                                if let Some(turn) = user_turn {
                                    if let Err(error) = select_message_version(&mut app, &runner, &session_id, &SessionId::new(id), turn).await {
                                        app.push_kodrik_message(format!("{}: {error:#}", app.language.pick("Could not switch message version", "Не удалось переключить версию сообщения")));
                                    }
                                }
                            }
                            redraw = true;
                            continue;
                        }
                        if key.code == KeyCode::Esc && app.sessions.is_none() && recovering && !app.has_composer_suggestions() && app.language_choice.is_none() {
                            // Recovery is paused here, so queued work cannot start during cancellation.
                            while let Some(input) = runner.next_input(&session_id).await? {
                                runner.cancel_queued_input(&session_id, &input.request_id).await?;
                            }
                            runner.cancel_conversation(&session_id).await?;
                            app.status = Status::Stopping;
                            redraw = true;
                            continue;
                        }
                        if key.code == KeyCode::Enter && key.kind == KeyEventKind::Press && app.sessions.is_some() {
                            if let Some((id, _)) = app.sessions.as_ref().and_then(|sessions| sessions.get(app.session_index)) {
                                match runner.select_session(&session_id, id).await {
                                    Ok(session) => {
                                        reset_session(&mut app);
                                        restore_history(&mut app, &session);
                                        models::refresh(&mut app, &runner, &session)?;
                                        refresh_session_cost(&mut app, &runner, &session).await;
                                        refresh_versions(&mut app, &runner, &session).await?;
                                        approvals::refresh(&mut app, &runner, &session_id).await?;
                                        tui.clear()?;
                                    }
                                    Err(error) => {
                                        app.sessions = None;
                                        app.push_kodrik_message(format!("{}: {error:#}", app.language.pick("Could not open session", "Не удалось открыть сеанс")));
                                        app.status = Status::Error;
                                    }
                                }
                            }
                            redraw = true;
                            continue;
                        }
                        if key.code == KeyCode::Esc && app.sessions.is_none() && !app.has_composer_suggestions() && app.language_choice.is_none() && matches!(app.status, Status::Working) {
                            if let Some(cancel) = cancel_request.take() {
                                let _ = cancel.send(());
                                app.status = Status::Stopping;
                            }
                            redraw = true;
                            continue;
                        }
                        if key.code == KeyCode::Esc && app.sessions.is_none() && !app.has_composer_suggestions() && app.language_choice.is_none()
                            && !matches!(app.status, Status::Working | Status::Recovering | Status::Stopping)
                        {
                            match runner.load_session(session_id.clone()).await {
                                Ok(session) => { refresh_history(&mut app, &session); models::refresh(&mut app, &runner, &session)?; refresh_versions(&mut app, &runner, &session).await?; }
                                Err(error) => {
                                    app.navigation.escape = None;
                                    app.push_kodrik_message(format!("{}: {error:#}", app.language.pick("Could not load saved messages", "Не удалось загрузить сохранённые сообщения")));
                                    redraw = true;
                                    continue;
                                }
                            }
                        }
                        if let Some((input, mode)) = app.update_with_mode(key) {
                            if app.navigation.editing.is_some() {
                                match submit_edit(&mut app, &runner, &session_id, input).await {
                                    Ok(message) => { input_tx.send(message)?; }
                                    Err(error) => {
                                        let message = format!("{}: {error:#}", app.language.pick("Could not edit the message", "Не удалось изменить сообщение"));
                                        app.set_copy_notice(app.language.pick("Could not edit the message", "Не удалось изменить сообщение").into());
                                        app.push_kodrik_message(message);
                                        app.status = Status::Error;
                                    }
                                }
                                redraw = true;
                                continue;
                            }
                            if input == "/skills" {
                                let path = crate::config::data_dir()?.join("config.toml");
                                match tokio::task::spawn_blocking(move || skill_picker::SkillPicker::open_ordinary(&path)).await? {
                                    Ok(picker) => app.skill_picker = Some(picker),
                                    Err(error) => app.push_kodrik_message(format!("{}: {error}", app.language.pick("Could not load skills", "Не удалось загрузить скиллы"))),
                                }
                                redraw = true;
                                continue;
                            }
                            if models::handle_command(&mut app, &runner, &session_id, &input).await {
                                redraw = true;
                                continue;
                            }
                            if is_stop_job(&input) {
                                let result = stop_job_id(&input).map(|id| {
                                    app.session.as_ref().is_some_and(|session| crate::agent::tools::exec_jobs::HOST_JOBS.request_stop(session.as_str(), Some(&app.session_generation), id))
                                });
                                job_stop_notice(&mut app, Ok(result));
                                redraw = true;
                                continue;
                            }
                            if approvals::handle_command(&mut app, &runner, &session_id, &input).await {
                                redraw = true;
                                continue;
                            }
                            if handle_language_command(&mut app, &input, language_path) {
                                redraw = true;
                                continue;
                            }
                            if input == "/sessions" {
                                app.start_session_picker();
                                redraw = true;
                                continue;
                            }
                            if input == "/stats" {
                                let load = async {
                                    let session = runner.load_session(session_id.clone()).await?;
                                    let usage = match runner.sqlite_store() {
                                        Some(store) => crate::billing::dialogue_token_usage(&store, &session).await?,
                                        None => session.token_usage(),
                                    };
                                    Ok::<_, anyhow::Error>(stats::report(
                                        app.language,
                                        Some(&usage),
                                        session.input_tokens,
                                        runner.context_window_tokens(&session).map(u64::from),
                                        runner.context_compaction_threshold(),
                                    ))
                                };
                                let report = match load.await {
                                    Ok(report) => report,
                                    Err(error) => format!("{}: {error:#}", app.language.pick("Could not load token usage", "Не удалось загрузить статистику токенов")),
                                };
                                app.stats_report = Some(report);
                                app.scroll = 0;
                                redraw = true;
                                continue;
                            }
                            if input == "/new" {
                                match runner.prepare_session(&session_id).await {
                                    Ok(session) => {
                                        reset_session(&mut app);
                                        restore_history(&mut app, &session);
                                        models::refresh(&mut app, &runner, &session)?;
                                        refresh_session_cost(&mut app, &runner, &session).await;
                                        app.push_kodrik_message(app.language.pick("New session created.", "Создан новый сеанс.").into());
                                        approvals::refresh(&mut app, &runner, &session_id).await?;
                                        tui.clear()?;
                                    }
                                    Err(error) => {
                                        app.push_kodrik_message(format!("{}: {error:#}", app.language.pick("Could not create session", "Не удалось создать сеанс")));
                                        app.status = Status::Error;
                                    }
                                }
                                redraw = true;
                                continue;
                            }
                            let mut message=images::message(&app, session_id.as_str(), input);
                            message.tui_directory = Some(directory.to_owned());
                            match runner.submit(crate::agent::inbox::SubmissionRequest::new(&session_id,message.clone(),mode)).await {
                                Ok(record)=>{
                                    if mode == crate::agent::inbox::BusyMode::FollowUp
                                        && record.status == crate::agent::inbox::SubmissionStatus::Queued
                                        && let Ok(id) = uuid::Uuid::parse_str(&message.request_id)
                                    {
                                        app.remember_queued_draft(id, message.text.clone());
                                    } else {
                                        app.composer.clear_input_images();
                                    }
                                    input_tx.send(message)?;
                                },
                                Err(error)=>{app.discard_pending_input(&message.text, message.images.len());app.composer.input = message.text.clone(); app.composer.input_cursor = app.composer.input.len();app.push_kodrik_message(format!("{}: {error:#}", app.language.pick("Input was not confirmed", "Ввод не подтверждён")));app.status=Status::Error;}
                            }
                        }
                        redraw = true;
                    }
                    Ok(Event::Paste(text)) => {
                        app.view.clear_selection();
                        if app.sessions.is_some() {
                            app.append_session_query(&text);
                        } else {
                            images::paste(&mut app, &text).await;
                        }
                        redraw = true;
                    }
                    Ok(Event::Mouse(mouse)) => {
                        if let Some(text) = app.mouse(mouse) {
                            copies.request(app.view.selection_id(), text);
                        }
                        redraw = true;
                    }
                    Ok(Event::Resize(_, _)) | Ok(Event::FocusLost) => {
                        app.view.clear_selection();
                        app.view.clear_pointer();
                        redraw = true;
                    }
                    Err(error) => return Err(error.into()),
                    _ => {}
                }
            }
            Some(event) = progress_rx.recv() => {
                show_local_progress(&mut app, &runner, &session_id, &live_tool_images, event).await?;
                redraw = true;
            }
            Some((selection_id,result)) = copies.finish() => {
                complete_copy(&mut app, selection_id, result, |sequence| tui.copy_to_terminal(sequence));
                redraw = true;
            }
            Some(result) = requests.join_next(), if !requests.is_empty() => {
                cancel_request = None;
                let result = result.map(|(result, mut inputs)| {
                    if matches!(app.status, Status::Stopping) {
                        while inputs.try_recv().is_ok() {}
                    }
                    idle_inputs = Some(inputs);
                    result
                });
                while let Ok(event) = progress_rx.try_recv() {
                    show_local_progress(&mut app, &runner, &session_id, &live_tool_images, event).await?;
                }
                let mut restored = false;
                if runner.sqlite_store().is_some() {
                    match runner.load_session(session_id.clone()).await {
                        Ok(session) => {
                            // Live events are best effort; reconcile the complete durable transcript.
                            refresh_history(&mut app, &session);
                            app.streaming_message = None;
                            restored = true;
                            refresh_session_cost(&mut app, &runner, &session).await;
                        }
                        Err(error) => log::warn!("Could not reload TUI session cost: {error:#}"),
                    }
                }
                refresh_waiting(&mut app, &runner, &session_id).await;
                app.task_finished_at = (!restored).then(chrono::Utc::now);
                app.live_tools.clear();
                app.compacting = false;
                if app.compaction_progress.as_ref().is_some_and(|progress| progress.finished_at.is_none()) {
                    app.compaction_progress = None;
                }
                if matches!(app.status, Status::Stopping)
                    && let Ok(Err(error)) = &result
                    && error.to_string() == "Stopped by user"
                {
                    for index in app.pending_tools.values() {
                        app.messages[*index].role = AppMessageRole::Tool(ToolState::Failed);
                        app.messages[*index].content.push_str(app.language.pick(" — interrupted", " — прервано"));
                    }
                    app.pending_tools.clear();
                    app.streaming_message = None;
                    app.task_finished_at.get_or_insert_with(chrono::Utc::now);
                    app.status = Status::Stopped;
                    app.remember_completed_work();
                    redraw = true;
                    continue;
                }
                match result {
                    Ok(Ok(message)) => {
                        if !restored {
                            app.finish_stream(message.content);
                        }
                        if reporter.reports_app_title() && app.session_title.is_none()
                            && let Some(id) = &app.session
                        {
                            runner.schedule_conversation_title(id.clone());
                        }
                        app.status = Status::Done;
                    }
                    Ok(Err(error)) if error.is::<crate::agent::tools::ask_user::Waiting>() => {
                        app.status = Status::Ready;
                    }
                    Ok(Err(error)) => {
                        app.streaming_message = None;
                        app.push_kodrik_message(format!("{}: {error:#}", app.language.pick("Error", "Ошибка")));
                        app.status = Status::Error;
                    }
                    Err(error) => {
                        app.streaming_message = None;
                        app.push_kodrik_message(format!("{}: {error}", app.language.pick("Error", "Ошибка")));
                        app.status = Status::Error;
                    }
                }
                if matches!(app.status, Status::Done | Status::Error) {
                    reporter.update_app_status(&app, false);
                }
                redraw = true;
            }
            _ = history_tick.tick(), if !recovering && idle_inputs.is_some() && app.sessions.is_none()
                && matches!(app.status, Status::Ready | Status::Done) => {
                if let Some(store) = runner.sqlite_store() {
                    let revision = store.view_revision().await?;
                    if history_revision != Some(revision) {
                        let session = runner.load_session(session_id.clone()).await?;
                        redraw |= refresh_history(&mut app, &session);
                        if reporter.reports_app_title() {
                            refresh_session_title(&mut app, &runner).await;
                        }
                        redraw |= models::refresh(&mut app, &runner, &session)?;
                        redraw |= refresh_session_cost(&mut app, &runner, &session).await;
                        redraw |= refresh_versions(&mut app, &runner, &session).await?;
                        redraw |= approvals::refresh(&mut app, &runner, &session_id).await?;
                        history_revision = Some(revision);
                    }
                }
            }
            _ = approval_tick.tick() => {
                if let Some(session) = &app.session {
                    match wakeups.next_wakeup(session.as_str().to_owned()).await {
                        Ok(next) => redraw |= app.update_wakeup(next, chrono::Utc::now()),
                        Err(error) => {
                            log::debug!("Could not refresh wakeup countdown: {error:#}");
                            redraw |= app.update_wakeup(None, chrono::Utc::now());
                        }
                    }
                }
                redraw |= refresh_waiting(&mut app, &runner, &session_id).await;
                match approvals::refresh(&mut app, &runner, &session_id).await {
                    Ok(changed) => redraw |= changed,
                    Err(error) => log::warn!("Could not refresh command approvals: {error:#}"),
                }
            }
            _ = tick.tick() => {
                let jobs = app.session.as_ref().map_or_else(Default::default, |session| {
                    crate::agent::tools::exec_jobs::HOST_JOBS.snapshot(session.as_str(), Some(&app.session_generation))
                });
                redraw |= std::mem::replace(&mut app.background_jobs, jobs.active) != jobs.active;
                redraw |= app.merge_job_updates(jobs.updates);
                redraw |= app.view.tick(&mut app.scroll);
                redraw |= app.expire_copy_notice(std::time::Instant::now());
                if app.sessions_loading || matches!(app.status, Status::Recovering | Status::Working | Status::Stopping) {
                    app.animation_frame = app.animation_frame.wrapping_add(1);
                    redraw = true;
                }
                if drawn_size != Some(crossterm::terminal::size()?) {
                    redraw = true;
                }
            }
        }
    }
    runner.suspend();
    if recovering {
        let _ = recovery.await;
    }
    drop(copies);
    while !requests.is_empty() {
        tokio::select! {_=requests.join_next()=>{},_=progress_rx.recv()=>{}}
    }
    tui.exit()?;
    Ok(())
}

#[derive(Debug, PartialEq, Eq)]
enum SelectionCommand {
    Clear,
    Copy(String),
}

fn complete_copy(
    app: &mut App,
    selection_id: Option<u64>,
    result: io::Result<clipboard::CopyOutcome>,
    terminal_copy: impl FnOnce(&str) -> io::Result<()>,
) {
    let outcome = result.and_then(|outcome| match outcome {
        clipboard::CopyOutcome::Confirmed => Ok(true),
        clipboard::CopyOutcome::Terminal(sequence) => terminal_copy(&sequence).map(|()| false),
    });
    match outcome {
        Ok(confirmed) => {
            app.view.clear_copied_selection(selection_id);
            app.set_copy_notice(if confirmed {
                app.language
                    .pick("Copied to clipboard", "Скопировано в буфер обмена")
                    .into()
            } else {
                app.language
                    .pick(
                        "Copy requested from terminal",
                        "Запрос копирования отправлен терминалу",
                    )
                    .into()
            });
        }
        Err(error) => app.set_copy_notice(format!(
            "{}: {error}",
            app.language.pick("Copy failed", "Не удалось скопировать")
        )),
    }
}

fn selection_command(app: &mut App, key: KeyEvent) -> Option<SelectionCommand> {
    if key.code == KeyCode::Esc
        && key.kind == KeyEventKind::Press
        && key.modifiers.is_empty()
        && (app.scroll > 0 || app.stats_report.is_some())
        && app.remote_grant.is_none()
        && app.sessions.is_none()
        && app.model_picker.is_none()
        && app.audit_picker.is_none()
        && app.language_choice.is_none()
        && app.approval.is_none()
        && app.navigation.selected.is_none()
        && app.navigation.editing.is_none()
        && !app.has_composer_suggestions()
    {
        if app.scroll == 0 && app.view.selection_id().is_none() {
            app.stats_report = None;
        }
        app.view.clear_selection();
        app.scroll = 0;
        app.navigation.escape = None;
        return Some(SelectionCommand::Clear);
    }
    if key.code == KeyCode::Esc && app.view.clear_selection() {
        return Some(SelectionCommand::Clear);
    }
    if matches!(key.code, KeyCode::Char('c' | 'C' | 'с' | 'С'))
        && key.modifiers.contains(KeyModifiers::CONTROL)
        && let Some(text) = app.view.selected_text()
    {
        return Some(SelectionCommand::Copy(text));
    }
    app.view.clear_selection();
    None
}

fn load_language(path: &Path, fallback: Language) -> anyhow::Result<Language> {
    match std::fs::read_to_string(path) {
        Ok(value) => Ok(value.trim().parse().unwrap_or(fallback)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(fallback),
        Err(error) => Err(anyhow::anyhow!(
            "{}: {error}",
            fallback.pick(
                "Could not read interface language",
                "Не удалось прочитать язык интерфейса"
            )
        )),
    }
}

fn save_language(path: &Path, language: Language) -> std::io::Result<()> {
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    std::fs::create_dir_all(parent)?;
    let mut temporary = tempfile::NamedTempFile::new_in(parent)?;
    temporary.write_all(language.code().as_bytes())?;
    temporary.persist(path).map_err(|error| error.error)?;
    Ok(())
}

fn handle_language_command(app: &mut App, input: &str, path: &Path) -> bool {
    let mut parts = input.split_whitespace();
    if parts.next() != Some("/language") {
        return false;
    }
    let language = parts
        .next()
        .and_then(|value| value.parse::<Language>().ok());
    if let Some(language) = language.filter(|_| parts.next().is_none()) {
        match save_language(path, language) {
            Ok(()) => {
                app.language = language;
                app.push_kodrik_message(
                    language
                        .pick("Interface language: English.", "Язык интерфейса: русский.")
                        .into(),
                );
            }
            Err(error) => app.push_kodrik_message(format!(
                "{}: {error}",
                app.language.pick(
                    "Could not save interface language",
                    "Не удалось сохранить язык интерфейса"
                )
            )),
        }
    } else {
        app.push_kodrik_message(
            app.language
                .pick("Usage: /language en|ru", "Использование: /language en|ru")
                .into(),
        );
    }
    true
}

#[test]
fn session_reset_keeps_project_search_but_not_editor_or_queue_state() {
    let mut app = App::default();
    app.enable_file_search_from(vec!["Src/Draft.rs".into()]);
    app.remember_queued_draft(uuid::Uuid::new_v4(), "queued".into());
    app.insert_input("unfinished");
    app.composer.next_image_id = 4;
    app.composer.commands_dismissed = true;
    reset_session(&mut app);
    assert!(app.composer.input.is_empty());
    assert_eq!(app.composer.input_cursor, 0);
    assert_eq!(app.composer.next_image_id, 0);
    assert!(app.queued_draft_to_recall().is_none());
    app.insert_input("@draft");
    let (Some(paths), 0) = app.file_suggestions().unwrap() else {
        panic!("missing suggestions")
    };
    assert_eq!(paths.path(0), "Src/Draft.rs");
}

fn reset_session(app: &mut App) {
    *app = App {
        language: app.language,
        model: std::mem::take(&mut app.model),
        composer: crate::commands::tui::app::ComposerState {
            file_search: std::mem::take(&mut app.composer.file_search),
            ..Default::default()
        },
        context_compaction_threshold: app.context_compaction_threshold,
        ..Default::default()
    };
}

fn inline_image_count(text: &str) -> usize {
    text.split("[Image ")
        .skip(1)
        .filter(|part| {
            part.split_once(']')
                .is_some_and(|(id, _)| id.parse::<usize>().is_ok_and(|id| id > 0))
        })
        .count()
}

fn waiting_summary(text: &str, images: usize) -> String {
    if inline_image_count(text) >= images {
        return text.to_owned();
    }
    let fallback = format!("[Images: {images}]");
    if text.lines().any(|line| line == fallback) {
        return text.to_owned();
    }
    format!("{text}\n{fallback}")
}

fn reconcile_waiting(app: &mut App, queued: &[serde_json::Value]) -> bool {
    let waiting: Vec<_> = queued
        .iter()
        .map(|row| {
            let mut text = waiting_summary(
                row["text"].as_str().unwrap_or(""),
                row["photos"].as_u64().unwrap_or(0) as usize,
            );
            for file in row["files"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|file| file.as_str())
            {
                if !text.is_empty() {
                    text.push('\n');
                }
                text.push_str(&format!("[Attachment: {file}]"));
            }
            text
        })
        .collect();
    if app.waiting_messages == waiting {
        return false;
    }
    app.waiting_messages = waiting;
    true
}

async fn refresh_waiting(
    app: &mut App,
    runner: &crate::agent::AgentRunner,
    conversation: &SessionId,
) -> bool {
    let Some(store) = runner.sqlite_store() else {
        return false;
    };
    let result = async {
        let id = store.active_id(conversation).await?;
        store.conversation_view(id.as_str()).await
    }
    .await;
    match result {
        Ok(view) => {
            // Routing can notify the UI before the new active selection is committed.
            if app.session.as_ref() != Some(view.session.id()) {
                return false;
            }
            // Queue consumption and its saved user messages must be projected together.
            let shown = app
                .messages
                .iter()
                .filter(|m| m.role == AppMessageRole::User)
                .count();
            let mut shown_replies = app.shown_async_answers;
            let mut changed = false;
            for user in view
                .session
                .messages()
                .iter()
                .filter_map(Message::visible_user)
                .filter(|user| {
                    crate::agent::tools::ask_user::async_answer_quote(&user.content).is_none()
                })
                .skip(shown)
            {
                app.push_user_with_images(&user.content, user.images.clone());
                changed = true;
            }
            for quote in view
                .session
                .messages()
                .iter()
                .filter_map(Message::visible_user)
                .filter_map(|user| crate::agent::tools::ask_user::async_answer_quote(&user.content))
                .skip(shown_replies)
            {
                app.messages.push(app::AppMessage {
                    role: AppMessageRole::QuestionReply,
                    content: quote,
                });
                shown_replies += 1;
                changed = true;
            }
            app.shown_async_answers = shown_replies;
            let question = view
                .run
                .as_ref()
                .filter(|r| r.run.conversation_id == conversation.as_str())
                .and_then(|r| crate::agent::tools::ask_user::visible_question(&r.run, "local_tui"));
            changed |= app.set_pending_question(question);
            changed |= app.set_async_questions(view.local_questions);
            reconcile_waiting(app, &view.queued) | changed
        }
        Err(error) => {
            log::warn!("Could not refresh waiting messages: {error:#}");
            false
        }
    }
}

#[test]
fn local_accepted_input_moves_from_queue_to_history_without_duplicates() {
    let mut session = Session::new(SessionId::new("local-queue-cycle"));
    let mut app = App::default();
    restore_history(&mut app, &session);

    for _ in 0..2 {
        app.insert_input("same question");
        assert_eq!(
            app.update(crossterm::event::KeyEvent::new(
                KeyCode::Enter,
                crossterm::event::KeyModifiers::NONE,
            ))
            .as_deref(),
            Some("same question")
        );
        assert_eq!(app.messages.len(), session.messages().len());
        assert_eq!(app.waiting_messages, ["same question"]);
        reconcile_waiting(&mut app, &[serde_json::json!({"text":"same question"})]);
        assert_eq!(app.waiting_messages, ["same question"]);
        session.push(Message::User(crate::agent::UserMessage {
            browser_client_id: None,
            browser_context: None,
            content: "same question".into(),
            images: vec![],
            files: vec![],
        }));
        refresh_history(&mut app, &session);
        reconcile_waiting(&mut app, &[]);
        assert!(app.waiting_messages.is_empty());
        assert_eq!(app.messages.len(), session.messages().len());
        assert!(
            app.messages
                .iter()
                .all(|row| row.content == "same question")
        );
    }
    assert_eq!(
        app.messages.len(),
        2,
        "intentional repeated prompts must survive"
    );
}

#[tokio::test]
async fn first_input_stays_visible_while_local_model_has_not_replied() {
    use crate::agent::{
        Agent, AgentRunner, ContextBuilder, session::SqliteSessionStore, tools::ToolRegistry,
    };
    struct Waiting(tokio::sync::Notify);
    #[async_trait::async_trait]
    impl crate::agent::llm::LlmProvider<crate::agent::llm::Kodrik> for Waiting {
        async fn generate(
            &self,
            _: &crate::agent::LlmContext<'_>,
            _: &[&dyn crate::agent::tools::Tool],
            _: Option<&mpsc::Sender<AgentEvent>>,
        ) -> anyhow::Result<(Vec<Message>, Option<u64>)> {
            self.0.notify_one();
            std::future::pending().await
        }
    }
    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(SqliteSessionStore::open(dir.path().join("sessions")).unwrap());
    let model = Arc::new(Waiting(tokio::sync::Notify::new()));
    let runner = Arc::new(AgentRunner::new(
        Arc::new(Agent::new(
            model.clone(),
            ToolRegistry::default(),
            ContextBuilder::new("test"),
        )),
        store.clone(),
    ));
    let conversation = SessionId::new("cli:main");
    runner.prepare_session(&conversation).await.unwrap();
    let mut app = App::default();
    restore_history(
        &mut app,
        &runner.load_session(conversation.clone()).await.unwrap(),
    );
    assert!(store.list().await.unwrap().is_empty());
    let image = crate::agent::Image::from_bytes(&crate::agent::image::tests::sample(
        image::ImageFormat::Png,
    ))
    .unwrap();
    app.composer.input_images.push(image.clone());
    app.insert_input("first question");
    app.update(crossterm::event::KeyEvent::new(
        KeyCode::Enter,
        crossterm::event::KeyModifiers::NONE,
    ));
    let message = images::message(&app, conversation.as_str(), "first question".into());
    app.composer.clear_input_images();
    runner
        .submit(crate::agent::inbox::SubmissionRequest::new(
            &conversation,
            message.clone(),
            crate::agent::inbox::BusyMode::Steer,
        ))
        .await
        .unwrap();
    refresh_waiting(&mut app, &runner, &conversation).await;
    assert_eq!(app.waiting_messages, ["first question\n[Images: 1]"]);
    assert!(app.history_images.is_empty());
    let (cancel, cancelled) = oneshot::channel();
    let task = tokio::spawn({
        let runner = runner.clone();
        let conversation = conversation.clone();
        async move {
            runner
                .run_with_cancel(conversation, message, None, Some(cancelled), None)
                .await
        }
    });
    tokio::time::timeout(Duration::from_secs(5), model.0.notified())
        .await
        .unwrap();
    refresh_waiting(&mut app, &runner, &conversation).await;
    assert!(app.waiting_messages.is_empty());
    assert_eq!(
        app.messages
            .iter()
            .filter(|m| m.role == AppMessageRole::User)
            .map(|m| m.content.as_str())
            .collect::<Vec<_>>(),
        ["first question\n[Images: 1]"]
    );
    assert_eq!(app.history_images[&0][0].data_url, image.data_url);
    assert!(matches!(app.status, Status::Working));
    show_progress(&mut app, AgentEvent::TextDelta("partial answer".into()));
    refresh_waiting(&mut app, &runner, &conversation).await;
    assert_eq!(app.messages.len(), 2);
    assert_eq!(app.messages[1].content, "partial answer");
    assert!(!refresh_waiting(&mut app, &runner, &conversation).await);
    assert_eq!(app.streaming_message, Some(1));
    show_progress(&mut app, AgentEvent::TextDelta(" continues".into()));
    assert_eq!(app.messages[1].content, "partial answer continues");
    app.session = Some(SessionId::new("routing-target"));
    app.messages.clear();
    app.history_images.clear();
    app.waiting_messages.push("new topic".into());
    assert!(!refresh_waiting(&mut app, &runner, &conversation).await);
    assert!(
        app.messages.is_empty(),
        "old source history must not leak into the target"
    );
    assert_eq!(app.waiting_messages, ["new topic"]);
    cancel.send(()).unwrap();
    assert!(task.await.unwrap().is_err());
}

#[test]
fn waiting_queue_reconciles_consumed_inputs_and_keeps_attachment_only_inputs() {
    let mut app = App::default();
    app.waiting_messages = vec!["accepted locally".into()];
    reconcile_waiting(
        &mut app,
        &[
            serde_json::json!({"text":"next", "photos":2}),
            serde_json::json!({"text":"", "files":["notes.txt"]}),
        ],
    );
    assert_eq!(
        app.waiting_messages,
        ["next\n[Images: 2]", "[Attachment: notes.txt]"]
    );
    reconcile_waiting(&mut app, &[serde_json::json!({"text":"still queued"})]);
    assert_eq!(app.waiting_messages, ["still queued"]);
    reconcile_waiting(&mut app, &[]);
    assert!(app.waiting_messages.is_empty());
    app.waiting_messages.push("old session".into());
    reset_session(&mut app);
    assert!(app.waiting_messages.is_empty());
}

async fn submit_edit(
    app: &mut App,
    runner: &crate::agent::AgentRunner,
    conversation: &SessionId,
    input: String,
) -> anyhow::Result<IncomingMessage> {
    use anyhow::Context;
    let result = async {
        let edit = app
            .navigation
            .editing
            .as_ref()
            .context("No message is being edited")?;
        let source = edit
            .source
            .as_ref()
            .context("The original session is unavailable")?;
        runner
            .edit_message(conversation, source, edit.user_turn, input.clone())
            .await
    }
    .await;
    let (branch, message) = match result {
        Ok(result) => result,
        Err(error) => {
            app.composer.input = input;
            app.composer.input_cursor = app.composer.input.len();
            return Err(error);
        }
    };
    reset_session(app);
    restore_history(app, &branch);
    app.push_user_with_images(&message.text, message.images.clone());
    app.status = Status::Working;
    if let Err(error) = refresh_versions(app, runner, &branch).await {
        log::warn!("Could not refresh message versions after editing: {error:#}");
    }
    if let Err(error) = approvals::refresh(app, runner, conversation).await {
        log::warn!("Could not refresh command approvals after editing: {error:#}");
    }
    Ok(message)
}

async fn refresh_versions(
    app: &mut App,
    runner: &crate::agent::AgentRunner,
    session: &Session,
) -> anyhow::Result<bool> {
    let Some(store) = runner.sqlite_store() else {
        return Ok(false);
    };
    let versions = store.message_versions(session).await?;
    if app.versions == versions {
        return Ok(false);
    }
    app.versions = versions;
    Ok(true)
}

async fn select_message_version(
    app: &mut App,
    runner: &crate::agent::AgentRunner,
    conversation: &SessionId,
    id: &SessionId,
    user_turn: usize,
) -> anyhow::Result<()> {
    use anyhow::Context;
    let target = runner
        .sqlite_store()
        .context("Message versions require SQLite")?
        .load(id)
        .await?
        .context("Message version not found")?;
    anyhow::ensure!(
        target
            .messages()
            .iter()
            .filter_map(Message::visible_user)
            .nth(user_turn)
            .is_some(),
        "This version has no saved user message"
    );
    let session = runner.select_session(conversation, id).await?;
    app.cancel_message_navigation();
    let navigation = std::mem::take(&mut app.navigation);
    let composer = std::mem::take(&mut app.composer);
    reset_session(app);
    restore_history(app, &session);
    app.navigation = navigation;
    app.composer = composer;
    app.clear_queue_drafts();
    app.select_user_turn(user_turn);
    refresh_versions(app, runner, &session).await?;
    approvals::refresh(app, runner, conversation).await?;
    Ok(())
}

#[cfg(test)]
#[test]
fn saved_question_answer_appears_as_a_quoted_reply_without_adding_a_user_turn() {
    use crate::agent::message::{ToolCall, ToolResult};
    let mut session = Session::new(SessionId::new("question"));
    session.push(Message::ToolCall(ToolCall {
        call_id: "q".into(), name: "ask_user".into(),
        arguments: serde_json::json!({"question":"Which way?\nPick one.","options":["North","South"]}),
    }));
    session.push(Message::ToolResult(ToolResult {
        call_id: "q".into(),
        content: serde_json::json!({"kind":"choice","index":1,"text":"South"}).into(),
    }));
    let mut app = App::default();
    restore_history(&mut app, &session);
    assert_eq!(app.messages.len(), 1);
    assert_eq!(
        app.messages[0].content,
        "> Which way?\n> Pick one.\n\nSouth"
    );
    assert!(app.messages[0].role != AppMessageRole::User);
}

#[cfg(test)]
#[test]
fn nonblocking_question_call_is_named_in_live_and_restored_history() {
    use crate::agent::message::{ToolCall, ToolResult};
    let mut session = Session::new(SessionId::new("question"));
    let call = ToolCall {
        call_id: "q".into(),
        name: "ask_user".into(),
        arguments: serde_json::json!({"question":"Which way?","options":["North","South"],"blocking":false}),
    };
    let output = serde_json::json!({"status":"pending","question_id":uuid::Uuid::new_v4()});
    let mut live = App::default();
    show_progress(
        &mut live,
        AgentEvent::ToolStarted {
            call_id: call.call_id.clone(),
            name: call.name.clone(),
            arguments: call.arguments.clone(),
        },
    );
    show_progress(
        &mut live,
        AgentEvent::ToolFinished {
            call_id: call.call_id.clone(),
            failed: false,
            output: output.clone(),
        },
    );
    session.push(Message::ToolCall(call));
    session.push(Message::ToolResult(ToolResult {
        call_id: "q".into(),
        content: output.into(),
    }));
    let mut restored = App::default();
    restore_history(&mut restored, &session);
    for app in [live, restored] {
        assert_eq!(app.messages.len(), 1);
        assert!(
            app.messages[0].content.starts_with("ask_user — "),
            "{}",
            app.messages[0].content
        );
        assert!(!app.messages[0].content.contains("question_id"));
    }
}

fn restore_history(app: &mut App, session: &Session) {
    if app.session.as_ref() != Some(session.id()) || app.session_generation != session.generation()
    {
        app.background_jobs = 0;
        app.job_updates.clear();
        app.view.open_work.clear();
    }
    app.session = Some(session.id().clone());
    app.session_generation = session.generation().to_owned();
    app.plan = None;
    app.plan_completed = false;
    app.shown_async_answers = 0;
    app.view.completed_work.clear();
    let mut questions = HashMap::new();
    let mut rows = Vec::with_capacity(session.messages().len());
    for (index, message) in session.messages().iter().enumerate() {
        rows.push(app.messages.len());
        match message {
            Message::User(message) if !message.is_wakeup_event() => {
                if let Some(content) =
                    crate::agent::tools::ask_user::async_answer_quote(&message.content)
                {
                    app.messages.push(app::AppMessage {
                        role: AppMessageRole::QuestionReply,
                        content,
                    });
                    app.shown_async_answers += 1;
                } else {
                    app.push_user_with_images(&message.content, message.images.clone());
                }
            }
            Message::User(_) => {}
            Message::Reasoning { .. } => app.note_reasoning(),
            Message::Assistant(message) => {
                app.push_kodrik_message(message.content.clone());
                if let Some(work) = session.finished_work(index)
                    && let Some(&first) = rows.get(work.first)
                {
                    app.view.completed_work.push(transcript::CompletedWork {
                        start: work.started_at,
                        stopped: false,
                        finish: work.finished_at,
                        first,
                        last: app.messages.len() - 1,
                    });
                }
            }
            Message::ToolCall(call)
                if call.name == "ask_user" && call.arguments["question"].is_string() =>
            {
                questions.insert(&call.call_id, call);
            }
            Message::ToolCall(call) => {
                show_progress(
                    app,
                    AgentEvent::ToolStarted {
                        call_id: call.call_id.clone(),
                        name: call.name.clone(),
                        arguments: call.arguments.clone(),
                    },
                );
            }
            Message::ToolResult(result) => {
                if let Some(call) = questions.remove(&result.call_id) {
                    let output = &result.content.output;
                    if matches!(output["kind"].as_str(), Some("choice" | "text"))
                        && let Some(text) = output["text"].as_str()
                    {
                        app.messages.push(app::AppMessage {
                            role: AppMessageRole::QuestionReply,
                            content: crate::agent::tools::ask_user::reply_quote(
                                call.arguments["question"].as_str().unwrap(),
                                text,
                            ),
                        });
                        continue;
                    }
                    show_progress(
                        app,
                        AgentEvent::ToolStarted {
                            call_id: call.call_id.clone(),
                            name: call.name.clone(),
                            arguments: call.arguments.clone(),
                        },
                    );
                }
                project_progress(
                    app,
                    AgentEvent::ToolFinished {
                        call_id: result.call_id.clone(),
                        failed: result
                            .content
                            .output
                            .get("error")
                            .is_some_and(|error| !error.is_null()),
                        output: result.content.output.clone(),
                    },
                    false,
                    result.content.images.clone(),
                );
            }
        }
    }
    if let Some(plan) = crate::agent::tools::TaskPlan::from_history(session.messages()) {
        app.update_plan(plan);
    }
}

async fn refresh_session_title(app: &mut App, runner: &crate::agent::AgentRunner) {
    app.session_title = match (app.session.as_ref(), runner.sqlite_store()) {
        (Some(id), Some(store)) => store.stored_session_title(id).await,
        _ => None,
    };
}

async fn refresh_session_cost(
    app: &mut App,
    runner: &crate::agent::AgentRunner,
    session: &Session,
) -> bool {
    let cost = if let Some(store) = runner.sqlite_store() {
        match crate::billing::dialogue_usage_and_cost(&store, session).await {
            Ok((_, cost)) => Some((cost.total_usd, cost.partial)),
            Err(error) => {
                log::warn!("Could not refresh TUI session usage and cost: {error:#}");
                None
            }
        }
    } else {
        None
    };
    let changed = app.session_cost != cost || app.context_tokens != session.input_tokens;
    app.session_cost = cost;
    app.context_tokens = session.input_tokens;
    changed
}

fn refresh_history(app: &mut App, session: &Session) -> bool {
    let mut saved = App {
        language: app.language,
        ..Default::default()
    };
    restore_history(&mut saved, session);
    let source_changed = app.session != saved.session;
    if !source_changed {
        // Stopped runs and older remote snapshots may not have work metadata in history.
        let unchanged = app
            .messages
            .iter()
            .zip(&saved.messages)
            .take_while(|(old, new)| old.role == new.role && old.content == new.content)
            .count();
        for work in &app.view.completed_work {
            if (work.stopped || app.remote_environment.is_some())
                && work.last < unchanged
                && !saved
                    .view
                    .completed_work
                    .iter()
                    .any(|saved| saved.first <= work.last && work.first <= saved.last)
            {
                saved.view.completed_work.push(*work);
            }
        }
        saved
            .view
            .completed_work
            .sort_unstable_by_key(|work| work.last);
    }
    app.session_generation = saved.session_generation;
    app.shown_async_answers = saved.shown_async_answers;
    if source_changed {
        app.set_pending_question(None);
        app.set_async_questions(vec![]);
        app.job_updates.clear();
    }
    let jobs_changed = app.merge_job_updates(saved.job_updates);
    if !source_changed
        && app.view.completed_work == saved.view.completed_work
        && app.full_tools == saved.full_tools
        && app.job_rows == saved.job_rows
        && app.pending_tools == saved.pending_tools
        && app.live_tools.is_empty()
        && transcript::same_images(&app.history_images, &saved.history_images)
        && app.plan == saved.plan
        && app.plan_details == saved.plan_details
        && app.plan_completed == saved.plan_completed
        && app.messages.len() == saved.messages.len()
        && app
            .messages
            .iter()
            .zip(&saved.messages)
            .all(|(a, b)| a.role == b.role && a.content == b.content)
    {
        return jobs_changed;
    }
    let selected_turn = app
        .navigation
        .selected
        .and_then(|index| app.messages.get(..index))
        .map(|messages| {
            messages
                .iter()
                .filter(|message| message.role == AppMessageRole::User)
                .count()
        });
    if source_changed && app.navigation.selected.is_some() {
        app.cancel_message_navigation();
    }
    if source_changed {
        app.background_jobs = 0;
        app.waiting_messages.clear();
        app.clear_queue_drafts();
        app.stats_report = None;
        app.compacting = false;
        app.compaction_progress = None;
    }
    let same_call = |&index: &usize, _: &mut ()| {
        !source_changed
            && app
                .messages
                .get(index)
                .zip(saved.messages.get(index))
                .is_some_and(|(old, new)| {
                    old.content == new.content
                        || (old.role == AppMessageRole::Tool(ToolState::Running)
                            && tool_call_name(&old.content) == tool_call_name(&new.content)
                            && old.content.lines().nth(1) == new.content.lines().nth(1))
                })
    };
    app.view.tool_overrides.retain(same_call);
    app.view.tool_groups.retain(same_call);
    app.messages = saved.messages;
    if let Some(start) = app.task_started_at
        && !app
            .view
            .completed_work
            .iter()
            .any(|work| work.start == start)
        && let Some(work) = saved.view.completed_work.last()
        && !app.view.completed_work.contains(work)
    {
        app.view.open_work = app
            .view
            .open_work
            .drain()
            .map(|(time, segment)| (if time == start { work.start } else { time }, segment))
            .collect();
    }
    app.view.completed_work = saved.view.completed_work;
    app.view.open_work.retain(|(start, _)| {
        Some(*start) == app.task_started_at
            || app
                .view
                .completed_work
                .iter()
                .any(|work| work.start == *start)
    });
    app.history_images = saved.history_images;
    app.full_tools = saved.full_tools;
    app.job_rows = saved.job_rows;
    app.live_tools.clear();
    if source_changed {
        app.tools_expanded = false;
        app.view.open_work.clear();
    }
    app.plan = saved.plan;
    app.plan_details = saved.plan_details;
    if source_changed {
        app.view.plan_expanded = false;
    }
    app.plan_completed = saved.plan_completed;
    app.session = saved.session;
    if let Some(turn) = selected_turn.filter(|_| !source_changed) {
        app.navigation.selected = app
            .messages
            .iter()
            .enumerate()
            .filter(|(_, message)| message.role == AppMessageRole::User)
            .nth(turn)
            .map(|(index, _)| index);
        app.navigation.focus = app.navigation.selected;
        if app.navigation.selected.is_none() {
            app.cancel_message_navigation();
        }
    }
    app.shown_approvals.clear();
    app.pending_tools = saved.pending_tools;
    app.streaming_message = None;
    app.view.clear_selection();
    true
}

#[test]
fn message_navigation_survives_reloaded_history_and_session_identity_changes() {
    let mut session = Session::new(SessionId::new("source"));
    for content in ["first", "second"] {
        session.push(Message::User(crate::agent::UserMessage {
            browser_client_id: None,
            browser_context: None,
            content: content.into(),
            files: vec![],
            images: vec![],
        }));
    }
    for selecting in [false, true] {
        let mut app = App {
            composer: crate::commands::tui::app::ComposerState {
                input_width: 80,
                ..Default::default()
            },
            ..Default::default()
        };
        restore_history(&mut app, &session);

        app.messages.insert(
            0,
            app::AppMessage {
                role: AppMessageRole::Kodrik,
                content: "local command output".into(),
            },
        );
        if selecting {
            for _ in 0..2 {
                app.update(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
            }
        } else {
            app.update(KeyEvent::new(KeyCode::Up, KeyModifiers::NONE));
            assert_eq!(app.composer.input, "second");
        }
        refresh_history(&mut app, &session);
        app.update(KeyEvent::new(
            if selecting {
                KeyCode::Enter
            } else {
                KeyCode::Up
            },
            KeyModifiers::NONE,
        ));
        assert_eq!(
            app.composer.input,
            if selecting { "second" } else { "first" }
        );
    }
    let mut app = App::default();
    restore_history(&mut app, &session);

    let other = session.fork_before(SessionId::new("other"), 1).unwrap();
    let mut same_messages = other;
    same_messages.push(Message::User(crate::agent::UserMessage {
        browser_client_id: None,
        browser_context: None,
        content: "second".into(),
        files: vec![],
        images: vec![],
    }));
    assert!(refresh_history(&mut app, &same_messages));
    assert_eq!(app.session.as_ref().unwrap().as_str(), "other");
}

#[test]
fn idle_history_refresh_shows_wakeup_without_losing_the_draft() {
    let mut session = Session::new(SessionId::new("history"));
    session.push(Message::Assistant(crate::agent::AssistantMessage {
        content: "Earlier answer".into(),
    }));
    let mut app = App::default();
    restore_history(&mut app, &session);

    app.composer.input = "unfinished draft".into();
    app.composer.input_cursor = 3;
    app.scroll = 7;
    assert!(!refresh_history(&mut app, &session));
    session.push(Message::User(crate::agent::UserMessage {
        content: format!("{}Task data:\n{{\"instruction\":\"private task\",\"due_at\":\"2026-12-03T14:00:00Z\",\"actual_time\":\"2026-12-03T14:00:00Z\"}}", crate::agent::message::WAKEUP_EVENT_HEADER),
        browser_client_id: None,
        browser_context: None,
        files: vec![],
        images: vec![],
    }));
    assert!(!refresh_history(&mut app, &session));
    session.push(Message::Assistant(crate::agent::AssistantMessage {
        content: "Scheduled result".into(),
    }));
    assert!(refresh_history(&mut app, &session));
    assert_eq!(app.messages.len(), 2);
    assert_eq!(app.messages[1].content, "Scheduled result");
    assert_eq!(app.composer.input, "unfinished draft");
    assert_eq!(app.composer.input_cursor, 3);
    assert_eq!(app.scroll, 7);
    assert!(!refresh_history(&mut app, &session));
}

async fn next_terminal_event() -> std::io::Result<Event> {
    loop {
        if event::poll(Duration::ZERO)? {
            return event::read();
        }
        tokio::time::sleep(Duration::from_millis(16)).await;
    }
}

fn is_async_question_receipt(output: &serde_json::Value) -> bool {
    output["status"] == "pending"
        && output["question_id"]
            .as_str()
            .is_some_and(|id| uuid::Uuid::parse_str(id).is_ok())
}

fn show_progress(app: &mut App, event: AgentEvent) -> bool {
    project_progress(app, event, true, Vec::new())
}

async fn show_local_progress(
    app: &mut App,
    runner: &crate::agent::AgentRunner,
    conversation: &SessionId,
    live_tool_images: &LiveToolImages,
    event: AgentEvent,
) -> anyhow::Result<()> {
    let images = match &event {
        AgentEvent::ToolFinished { call_id, .. } => live_tool_images
            .lock()
            .unwrap()
            .remove(call_id)
            .unwrap_or_default(),
        _ => Vec::new(),
    };
    if runner.sqlite_store().is_none() {
        project_progress(app, event, true, images);
        return Ok(());
    }
    let consumed = matches!(&event, AgentEvent::InputConsumed);
    let question_posted = matches!(&event, AgentEvent::ToolFinished { output, failed: false, .. } if is_async_question_receipt(output));
    let switched = match &event {
        AgentEvent::SessionChanged { session_id, .. } => Some(session_id.clone()),
        _ => None,
    };
    if !app.waiting_messages.is_empty()
        && (matches!(&event, AgentEvent::ToolStarted { .. })
            || (app.streaming_message.is_none()
                && matches!(&event, AgentEvent::TextDelta(_) | AgentEvent::Message(_))))
    {
        refresh_waiting(app, runner, conversation).await;
    }
    project_progress(app, event, false, images);
    if let Some(id) = switched.as_ref() {
        match runner.load_session(id.clone()).await {
            Ok(session) => {
                refresh_history(app, &session);
                models::refresh(app, runner, &session)?;
                refresh_session_cost(app, runner, &session).await;
            }
            Err(error) => log::warn!("Could not reload switched TUI session: {error:#}"),
        }
    }
    if consumed || switched.is_some() || question_posted {
        refresh_waiting(app, runner, conversation).await;
    }
    Ok(())
}

fn project_progress(
    app: &mut App,
    event: AgentEvent,
    optimistic_inputs: bool,
    images: Vec<crate::agent::Image>,
) -> bool {
    if matches!(
        event,
        AgentEvent::InputConsumed
            | AgentEvent::SessionChanged { .. }
            | AgentEvent::TextDelta(_)
            | AgentEvent::ToolStarted { .. }
            | AgentEvent::Retrying(_)
            | AgentEvent::ContextTokens(_)
    ) {
        app.generation_preview.clear();
    }
    match event {
        AgentEvent::ReasoningDelta(_) => app.note_reasoning(),
        preview @ (AgentEvent::ToolCallStarted { .. } | AgentEvent::ToolArgumentsDelta { .. }) => {
            preview.update_preview(&mut app.generation_preview);
        }
        AgentEvent::InputConsumed => {
            if let Some(index) = app.streaming_message.take() {
                app.messages.remove(index);
                app.remove_full_tool(index);
                for pending in app.pending_tools.values_mut() {
                    if *pending > index {
                        *pending -= 1;
                    }
                }
                if optimistic_inputs {
                    app.consume_pending_inputs();
                }
                return true;
            }
            return optimistic_inputs && app.consume_pending_inputs();
        }
        AgentEvent::SessionChanged {
            session_id,
            previous_user_messages,
            title,
        } => {
            app.cancel_message_navigation();
            app.session = Some(session_id);
            app.session_generation.clear();
            app.background_jobs = 0;
            app.job_updates.clear();
            app.versions.clear();
            app.compacting = false;
            app.compaction_progress = None;
            app.view = Default::default();
            app.plan = None;
            app.plan_completed = false;
            let boundary = app
                .messages
                .iter()
                .enumerate()
                .filter(|(_, m)| matches!(m.role, AppMessageRole::User))
                .nth(previous_user_messages)
                .map(|(i, _)| i)
                .unwrap_or(app.messages.len());
            app.messages = app.messages.split_off(boundary);
            app.task_first_row = Some(0);
            transcript::keep_suffix(&mut app.full_tools, boundary);
            transcript::keep_suffix(&mut app.job_rows, boundary);
            transcript::keep_suffix(&mut app.history_images, boundary);
            app.tools_expanded = false;
            app.context_tokens = None;
            app.session_cost = None;
            app.streaming_message = None;
            app.pending_tools.clear();
            app.live_tools.clear();
            app.scroll = 0;
            app.push_kodrik_message(crate::agent::session_change_notice(
                app.language,
                title.as_deref(),
            ));
        }
        AgentEvent::PlanUpdated(plan) => app.update_plan(plan),
        AgentEvent::TextDelta(delta) => {
            if optimistic_inputs && app.streaming_message.is_none() {
                app.consume_pending_inputs();
            }
            let index = match app.streaming_message {
                Some(index) => index,
                None => {
                    let index = app.messages.len();
                    app.push_kodrik_message(String::new());
                    app.streaming_message = Some(index);
                    index
                }
            };
            app.messages[index].content.push_str(&delta);
        }
        AgentEvent::Message(message) => {
            if optimistic_inputs && app.streaming_message.is_none() {
                app.consume_pending_inputs();
            }
            app.finish_stream(message.content);
        }
        // shortcut: progress events carry English text; use typed statuses if these formats change.
        AgentEvent::Retrying(message) => {
            let message = if app.language == Language::Ru {
                message
                    .strip_prefix("Request failed. Retry ")
                    .map(|details| {
                        format!(
                            "Ошибка запроса. Повтор {}",
                            details.replace(" in ", " через ").replace(" sec", " с")
                        )
                    })
                    .unwrap_or(message)
            } else {
                message
            };
            app.finish_stream(message)
        }
        AgentEvent::Compaction(message) => {
            app.compacting = message == "Compacting conversation context…";
            if app.compacting || message != "Context compacted; continuing…" {
                app.compaction_progress = None;
            }
        }
        AgentEvent::CompactionProgress(progress) => {
            app.compacting = progress.finished_at.is_none();
            app.compaction_progress = Some(progress);
        }
        AgentEvent::ContextTokens(tokens) => app.context_tokens = tokens,
        AgentEvent::ToolStarted {
            call_id,
            name,
            arguments,
        } => {
            if name == "update_plan" {
                return true;
            }
            let (header, arguments_full) = tool_call_display(&name, &arguments, app.language);
            app.full_tools.insert(app.messages.len(), arguments_full);
            app.pending_tools.insert(call_id, app.messages.len());
            app.push_tool_message(header);
        }
        AgentEvent::ToolOutput { call_id, output } => {
            let Some(&index) = app.pending_tools.get(&call_id) else {
                return false;
            };
            app.live_tools.insert(index, output);
            return true;
        }
        AgentEvent::ToolFinished {
            call_id,
            failed,
            output,
        } => {
            let question_posted = !failed && is_async_question_receipt(&output);
            if question_posted && !app.pending_tools.contains_key(&call_id) {
                // Progress events are best effort; recovery renders the saved call by name.
                return false;
            }
            if images.is_empty()
                && !failed
                && output == "Plan updated"
                && !app.pending_tools.contains_key(&call_id)
            {
                return false;
            }
            let full_index = app
                .pending_tools
                .get(&call_id)
                .copied()
                .unwrap_or(app.messages.len());
            let tool = app
                .messages
                .get(full_index)
                .map(|message| tool_call_name(&message.content))
                .unwrap_or_default();
            let waiting = tool == "wait_agent";
            let shell = tool == "exec_command";
            let unknown = tool.is_empty();
            let patch = tool == "apply_patch";
            let job = (shell || tool == "exec_job")
                .then(|| output["job_id"].as_str().zip(output["status"].as_str()))
                .flatten();
            let launch = shell
                && app.messages.get(full_index).is_some_and(|row| {
                    row.content.lines().next().is_some_and(|header| {
                        header.rsplit_once(" — ").is_some_and(|(header, _)| {
                            header.ends_with(app.language.pick(" — background", " — в фоне"))
                        })
                    })
                });
            if let Some((id, status)) = job
                && let Ok(id) = uuid::Uuid::parse_str(id)
            {
                if launch && matches!(status, "running" | "stopping") {
                    app.job_rows.insert(full_index, id);
                } else if !launch && status != "running" {
                    app.merge_job_updates([(id, output.clone())]);
                }
            }
            let job_snapshot = job.is_some() && !launch;
            let command_result = (shell || unknown)
                .then(|| output.get("exit_code"))
                .flatten()
                .filter(|_| !failed);
            let files = (patch && !failed)
                .then(|| output["changed_files"].as_array())
                .flatten();
            let full = app.full_tools.entry(full_index).or_default();
            let result = if command_result.is_some() || job.is_some() || question_posted {
                String::new()
            } else {
                transcript::result_payload(&output, failed)
            };
            let preview = || transcript::result_preview(&result, app.language);
            let (failed, status, mut details) = if let Some((id, _)) = job {
                let (state, label) = job_display(&output, app.language);
                let mut details = String::new();
                if !full.ends_with(&format!(" · job_id: {}", short(id, 80))) {
                    let row = format!("│ job_id: {}", short(id, 80));
                    append_tool_details(full, &row);
                    details = row;
                }
                if job_snapshot {
                    let snapshot = format!("│ {}: {label}", app.language.pick("Job", "Задача"));
                    append_tool_details(full, &snapshot);
                    append_tool_details(&mut details, &snapshot);
                }
                append_tool_details(&mut details, &preview_job_output(&output, app.language));
                if job_snapshot {
                    (false, app.language.pick("done", "готово").into(), details)
                } else {
                    (failed || state == ToolState::Failed, label, details)
                }
            } else if failed {
                (
                    true,
                    app.language.pick("failed", "ошибка").into(),
                    preview(),
                )
            } else if let Some(code) = command_result {
                let timed_out = output["timed_out"] == true;
                let status = if timed_out {
                    app.language
                        .pick("timed out", "время ожидания истекло")
                        .into()
                } else if let Some(code) = code.as_i64() {
                    format!("{} {code}", app.language.pick("exit", "код выхода"))
                } else {
                    app.language.pick("failed", "ошибка").into()
                };
                let details = command_output(&output, app.language);
                (timed_out || code.as_i64() != Some(0), status, details)
            } else if let Some(files) = files {
                let (status, details, expanded) = patch_summary(files, full, app.language);
                // Keep the argument summary and the readable diff, not the raw patch envelope.
                *full = app.messages[full_index]
                    .content
                    .split_once('\n')
                    .map_or_else(String::new, |(_, arguments)| arguments.to_owned());
                append_tool_details(full, &expanded);
                (false, status, details)
            } else if question_posted {
                (
                    false,
                    app.language
                        .pick("question sent", "вопрос отправлен")
                        .into(),
                    String::new(),
                )
            } else if waiting {
                let (status, label) = match output["status"].as_str() {
                    Some("running") => ("running", app.language.pick("running", "выполняется")),
                    Some("stopped") => ("stopped", app.language.pick("stopped", "остановлен")),
                    Some("failed") => ("failed", app.language.pick("failed", "ошибка")),
                    _ => ("completed", app.language.pick("completed", "завершён")),
                };
                (status == "failed", label.into(), preview())
            } else {
                (false, app.language.pick("done", "готово").into(), preview())
            };
            let state = if failed {
                ToolState::Failed
            } else if (waiting && output["status"] == "running")
                || (launch
                    && job.is_some_and(|(_, status)| matches!(status, "running" | "stopping")))
            {
                ToolState::Running
            } else {
                ToolState::Success
            };
            let expanded = if job.is_some() {
                expanded_job_output(&output, app.language)
            } else if command_result.is_some() {
                expanded_command_output(&output, app.language)
            } else if files.is_some() {
                let mut extra = output;
                if let Some(fields) = extra.as_object_mut() {
                    fields.remove("changed_files");
                }
                if extra.as_object().is_some_and(|fields| fields.is_empty()) {
                    String::new()
                } else {
                    transcript::expanded_result(&transcript::result_payload(&extra, false))
                }
            } else {
                transcript::expanded_result(&result)
            };
            append_tool_details(full, &expanded);
            if !images.is_empty() {
                let fallback = format!("[Images: {}]", images.len());
                if !details
                    .lines()
                    .any(|line| line.trim_start_matches("│ ") == fallback)
                {
                    append_tool_details(&mut details, &fallback);
                }
                if !full
                    .lines()
                    .any(|line| line.trim_start_matches("│ ") == fallback)
                {
                    append_tool_details(full, &fallback);
                }
                app.history_images.insert(full_index, images);
            }
            if let Some(index) = app.pending_tools.remove(&call_id) {
                app.live_tools.remove(&index);
                let message = &mut app.messages[index];
                message.role = AppMessageRole::Tool(state);
                let header_end = message.content.find('\n').unwrap_or(message.content.len());
                if let Some((header, _)) = message.content[..header_end].rsplit_once(" — ") {
                    message
                        .content
                        .replace_range(header.len()..header_end, &format!(" — {status}"));
                }
                append_tool_details(&mut message.content, &details);
                return true;
            }
            app.push_tool_message(if details.is_empty() {
                status
            } else {
                format!("{status}\n{details}")
            });
            app.messages.last_mut().unwrap().role = AppMessageRole::Tool(state);
            return true;
        }
    }
    false
}

fn job_display(output: &serde_json::Value, language: Language) -> (ToolState, String) {
    let status = output["status"].as_str().unwrap_or_default();
    let active = matches!(status, "running" | "stopping");
    let code = output["exit_code"].as_i64();
    let label = match status {
        "running" => language.pick("running", "выполняется").into(),
        "stopping" => language.pick("stopping", "останавливается").into(),
        "stopped" => language.pick("stopped", "остановлен").into(),
        "timed_out" => language.pick("timed out", "время ожидания истекло").into(),
        "exited" if let Some(code) = code => {
            format!("{} {code}", language.pick("exit", "код выхода"))
        }
        _ => language.pick("failed", "ошибка").into(),
    };
    let state = if active {
        ToolState::Running
    } else if status == "stopped" || (status == "exited" && code == Some(0)) {
        ToolState::Success
    } else {
        ToolState::Failed
    };
    (state, label)
}

fn preview_job_output(output: &serde_json::Value, language: Language) -> String {
    output["error"].as_str().map_or_else(
        || command_output(output, language),
        |error| transcript::result_preview(error, language),
    )
}

fn expanded_job_output(output: &serde_json::Value, language: Language) -> String {
    output["error"].as_str().map_or_else(
        || expanded_command_output(output, language),
        transcript::expanded_result,
    )
}

fn tool_call_name(content: &str) -> &str {
    content
        .lines()
        .next()
        .unwrap_or_default()
        .split(" — ")
        .next()
        .unwrap_or_default()
        .split(" · ")
        .next()
        .unwrap_or_default()
}

fn append_tool_details(content: &mut String, details: &str) {
    if !details.is_empty() {
        if !content.is_empty() && !content.ends_with('\n') {
            content.push('\n');
        }
        content.push_str(details);
    }
}

fn tool_argument_icon(tool: &str) -> char {
    match tool {
        "exec_command" => '$',
        "apply_patch" => 'Δ',
        "read_file" | "context_read" | "web_fetch" | "web_read" => '≡',
        "view_image" => '◉',
        "list_agents" | "spawn_agent" | "send_message" | "wait_agent" | "stop_agent" => '↳',
        "show_ui" | "publish_page" | "ui_components" => '▣',
        "wakeups" => '◷',
        tool if tool.ends_with("_search") => '⌕',
        _ => '›',
    }
}

fn tool_call_display(name: &str, args: &serde_json::Value, language: Language) -> (String, String) {
    use serde_json::Value;

    let tool = tool_call_name(name);
    let mut header = name.to_owned();
    let shell = tool == "exec_command";
    let patch = tool == "apply_patch";
    let workdir = args["workdir"]
        .as_str()
        .filter(|dir| !dir.trim().is_empty());
    let duration = |ms| {
        if ms % 1000 == 0 {
            format!("{}s", ms / 1000)
        } else {
            format!("{ms}ms")
        }
    };
    if (shell || patch)
        && let Some(dir) = workdir
    {
        header.push_str(&format!(" — {}", short(dir, 160)));
    }
    if shell && let Some(ms) = args["timeout_ms"].as_u64() {
        header.push_str(&format!(" — {}", duration(ms)));
    }
    if shell && args["background"] == true {
        header.push_str(language.pick(" — background", " — в фоне"));
    }
    header.push_str(language.pick(" — running", " — выполняется"));

    let full = if (shell || tool == "exec_job")
        && args["cmd"].is_null()
        && let (Some(action @ ("status" | "wait" | "stop")), Some(id)) =
            (args["action"].as_str(), args["job_id"].as_str())
    {
        let line = format!("$ {action} · job_id: {}", short(id, 80));
        header.push('\n');
        header.push_str(&line);
        line
    } else if shell && let Some(cmd) = args["cmd"].as_str() {
        let mut chars = cmd.trim().chars();
        let preview: String = chars.by_ref().take(120).collect();
        header.push_str(&format!(
            "\n$ {}{}",
            preview,
            if chars.next().is_some() { "…" } else { "" }
        ));
        let mut full = format!("$ {cmd}");
        // The recognized options are already in the header; retain any other supplied options.
        if let Some(mut extra) = args.as_object().cloned() {
            for key in ["cmd", "workdir", "timeout_ms", "background"] {
                extra.remove(key);
            }
            extra.retain(|_, value| !value.is_null());
            if !extra.is_empty() {
                append_tool_details(&mut full, &transcript::payload(&Value::Object(extra)));
            }
        }
        full
    } else {
        let pairs = args
            .as_object()
            .into_iter()
            .flatten()
            .filter_map(|(key, value)| {
                if (shell || patch) && key == "workdir" && workdir.is_some()
                    || shell && key == "timeout_ms" && value.is_u64()
                {
                    return None;
                }
                let (key, text) = match value {
                    Value::Null => return None,
                    Value::String(text) if patch && key == "patch" => {
                        let mut paths = text.lines().filter_map(|line| {
                            [
                                "*** Add File: ",
                                "*** Delete File: ",
                                "*** Update File: ",
                                "*** Move to: ",
                            ]
                            .into_iter()
                            .find_map(|prefix| line.strip_prefix(prefix))
                        });
                        let mut preview = paths
                            .by_ref()
                            .take(3)
                            .map(|path| short(path, 48))
                            .collect::<Vec<_>>();
                        if paths.next().is_some() {
                            preview.push("…".into());
                        }
                        (
                            "patch",
                            if preview.is_empty() {
                                "…".into()
                            } else {
                                preview.join(", ")
                            },
                        )
                    }
                    Value::Number(_)
                        if tool == "wait_agent" && key == "timeout_ms" && value.is_u64() =>
                    {
                        ("timeout", duration(value.as_u64()?))
                    }
                    Value::String(text) => (key.as_str(), short(text, 80)),
                    Value::Array(_) => (key.as_str(), "[…]".into()),
                    Value::Object(_) => (key.as_str(), "{…}".into()),
                    _ => (key.as_str(), value.to_string()),
                };
                Some(format!("{}: {text}", short(key, 40)))
            });
        let mut pairs = pairs.peekable();
        if pairs.peek().is_some() {
            let preview = pairs.by_ref().take(4).collect::<Vec<_>>().join(" · ");
            header.push_str(&format!(
                "\n{} {}{}",
                tool_argument_icon(tool),
                short(&preview, 160),
                if pairs.next().is_some() {
                    " · …"
                } else {
                    ""
                }
            ));
        } else if !args.is_null() && !args.is_object() {
            header.push_str(&format!("\n{} …", tool_argument_icon(tool)));
        }
        if patch && let Some(text) = args["patch"].as_str() {
            text.to_owned()
        } else if args.is_null() || args.as_object().is_some_and(|map| map.is_empty()) {
            String::new()
        } else {
            transcript::payload(args)
        }
    };
    (header, full)
}

fn short(text: &str, limit: usize) -> String {
    let clean = text.trim().replace(['\n', '\r', '\t'], " ");
    let mut chars = clean.chars();
    let result: String = chars.by_ref().take(limit).collect();
    if chars.next().is_some() {
        format!("{result}…")
    } else {
        result
    }
}

fn patch_summary(
    files: &[serde_json::Value],
    patch: &str,
    language: Language,
) -> (String, String, String) {
    if files.is_empty() {
        return (
            language.pick("No changes", "Без изменений").into(),
            String::new(),
            String::new(),
        );
    }
    let counts =
        |file: &serde_json::Value| Some((file["added"].as_u64()?, file["removed"].as_u64()?));
    let mut status = if let [file] = files {
        let action = match file["action"].as_str() {
            Some("added" | "add") => language.pick("Added", "Добавлен"),
            Some("deleted" | "delete") => language.pick("Deleted", "Удалён"),
            _ => language.pick("Edited", "Изменён"),
        };
        format!(
            "{action} {}",
            short(file["path"].as_str().unwrap_or("?"), 120)
        )
    } else if language == Language::Ru {
        format!("Изменено файлов: {}", files.len())
    } else {
        format!("Edited {} files", files.len())
    };
    if let Some((added, removed)) = files
        .iter()
        .try_fold((0u64, 0u64), |(added, removed), file| {
            let (a, r) = counts(file)?;
            Some((added.checked_add(a)?, removed.checked_add(r)?))
        })
    {
        status.push_str(&format!(" (+{added} -{removed})"));
    }
    let file_rows = (files.len() > 1)
        .then_some(files)
        .unwrap_or_default()
        .iter()
        .map(|file| {
            let path = short(file["path"].as_str().unwrap_or("?"), 120);
            match counts(file) {
                Some((a, r)) => format!("│ {path}  +{a} -{r}"),
                None => format!("│ {path}"),
            }
        });
    let mut rows: Vec<_> = file_rows.clone().take(6).collect();
    let mut expanded: Vec<_> = file_rows.collect();
    let mut hidden = expanded.len() - rows.len();
    let mut lines = patch.trim().lines();
    if lines.next() == Some("*** Begin Patch") && lines.next_back() == Some("*** End Patch") {
        expanded.extend(lines.clone().map(|line| format!("│ {line}")));
        rows.extend(lines.by_ref().take(6).map(|line| {
            let mut chars = line.chars();
            let text: String = chars.by_ref().take(160).collect();
            format!("│ {text}{}", if chars.next().is_some() { "…" } else { "" })
        }));
        hidden += lines.count();
    }
    if hidden > 0 {
        rows.push(transcript::hidden_lines(hidden, language));
    }
    (status, rows.join("\n"), expanded.join("\n"))
}

fn selected_command_stream(output: &serde_json::Value) -> Option<(&'static str, &str)> {
    let streams = if output["exit_code"].as_i64() == Some(0) && output["timed_out"] != true
        || matches!(
            output["status"].as_str(),
            Some("running" | "stopping" | "stopped")
        ) {
        ["stdout", "stderr"]
    } else {
        ["stderr", "stdout"]
    };
    streams
        .into_iter()
        .filter_map(|stream| Some((stream, output[stream].as_str()?)))
        .find(|(_, text)| !text.trim().is_empty())
}

fn expanded_command_output(output: &serde_json::Value, language: Language) -> String {
    let Some((stream, text)) = selected_command_stream(output) else {
        return String::new();
    };
    let (truncated, path) = if stream == "stdout" {
        ("stdout_truncated", "stdout_path")
    } else {
        ("stderr_truncated", "stderr_path")
    };
    let mut result = transcript::expanded_result(text);
    if output[truncated] != true {
        return result;
    }
    if !result.ends_with('\n') {
        result.push('\n');
    }
    result.push_str("│ ");
    result.push_str(language.pick("Output truncated", "Вывод сокращён"));
    if let Some(path) = output[path].as_str() {
        let label = language.pick("Full output", "Полный вывод");
        result.push_str(&format!(" · {label}: {path}"));
    }
    result
}

fn command_output(output: &serde_json::Value, language: crate::i18n::Language) -> String {
    let Some((_, text)) = selected_command_stream(output) else {
        return String::new();
    };

    transcript::result_preview(text, language)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn live_tool_output_replaces_preview_then_yields_to_final_result() {
        use crate::agent::tools::exec_command::LiveOutput;
        use serde_json::json;

        let mut app = App::default();
        let preview = |call_id: &str, stdout: &str, stderr: &str| AgentEvent::ToolOutput {
            call_id: call_id.into(),
            output: LiveOutput {
                stdout: stdout.into(),
                stderr: stderr.into(),
            },
        };
        assert!(!show_progress(&mut app, preview("missing", "early", "")));
        show_progress(
            &mut app,
            AgentEvent::ToolStarted {
                call_id: "call".into(),
                name: "exec_command".into(),
                arguments: json!({"cmd":"printf test"}),
            },
        );
        assert!(show_progress(&mut app, preview("call", "first", "")));
        assert!(app.display_messages()[0].content.contains("first"));
        let tail = "updated\nline 2\nline 3\nline 4\nline 5";
        assert!(show_progress(&mut app, preview("call", tail, "")));
        assert!(app.display_messages()[0].content.contains("line 5"));
        assert!(!app.display_messages()[0].content.contains("updated"));
        assert!(app.tool_details_key(KeyEvent::new(KeyCode::Char('t'), KeyModifiers::CONTROL)));
        assert!(show_progress(
            &mut app,
            preview("call", tail, "diagnostic\u{1b}")
        ));
        let shown = app.display_messages();
        assert_eq!(shown.len(), 1);
        assert!(shown[0].content.contains("line 5"));
        assert!(shown[0].content.contains("updated"));
        assert!(shown[0].content.contains("diagnostic"));
        assert!(!shown[0].content.contains('\u{1b}'));
        assert!(!shown[0].content.contains("first"));
        assert!(!app.messages[0].content.contains("updated"));
        show_progress(
            &mut app,
            AgentEvent::ToolFinished {
                call_id: "call".into(),
                failed: false,
                output: json!({"exit_code":0,"stdout":"canonical result"}),
            },
        );
        assert!(!show_progress(&mut app, preview("call", "late", "")));
        assert!(app.tools_expanded);
        let shown = app.display_messages();
        assert_eq!(shown.len(), 1);
        assert!(shown[0].content.contains("canonical result"));
        assert!(!shown[0].content.contains("updated"));
        assert!(!shown[0].content.contains("diagnostic"));
    }

    fn sample_image(format: image::ImageFormat) -> crate::agent::Image {
        crate::agent::Image::from_bytes(&crate::agent::image::tests::sample(format)).unwrap()
    }

    #[test]
    fn transcript_images_use_display_indices_and_refresh_when_only_bytes_change() {
        use crate::agent::message::{ToolCall, ToolOutput, ToolResult};
        let history = |image: crate::agent::Image| {
            let mut session = Session::new(SessionId::new("images"));
            session.push(Message::User(crate::agent::UserMessage {
                content: "Question\n[Images: 1]".into(),
                images: vec![image.clone()],
                files: vec![],
                browser_client_id: None,
                browser_context: None,
            }));
            session.push(Message::ToolCall(ToolCall {
                call_id: "view".into(),
                name: "view_image".into(),
                arguments: serde_json::json!({"path":"screen.png"}),
            }));
            session.push(Message::ToolResult(ToolResult {
                call_id: "view".into(),
                content: ToolOutput {
                    output: serde_json::json!({"text":"Image ready\n[Images: 1]"}),
                    images: vec![image],
                },
            }));
            session
        };
        let png = sample_image(image::ImageFormat::Png);
        let jpeg = sample_image(image::ImageFormat::Jpeg);
        let mut app = App::default();
        restore_history(&mut app, &history(png.clone()));
        assert_eq!(app.messages.len(), 2);
        for index in 0..2 {
            assert_eq!(app.history_images[&index][0].data_url, png.data_url);
            for expanded in [false, true] {
                app.tools_expanded = expanded;
                assert_eq!(
                    app.display_messages()[index]
                        .content
                        .matches("[Images: 1]")
                        .count(),
                    1
                );
            }
        }
        assert!(refresh_history(&mut app, &history(jpeg.clone())));
        assert_eq!(app.history_images[&1][0].data_url, jpeg.data_url);
        assert!(!refresh_history(&mut app, &history(jpeg)));
        assert!(refresh_history(
            &mut app,
            &Session::new(SessionId::new("other"))
        ));
        assert!(app.history_images.is_empty());
    }

    #[tokio::test]
    async fn live_tool_images_are_projected_on_the_call_row_and_survive_stream_removal() {
        use crate::agent::{
            Agent, AgentRunner, ContextBuilder,
            message::ToolCall,
            session::SqliteSessionStore,
            tools::{ToolRegistry, ViewImageTool},
        };
        struct Model(std::path::PathBuf);
        #[async_trait::async_trait]
        impl crate::agent::llm::LlmProvider<crate::agent::llm::Kodrik> for Model {
            async fn generate(
                &self,
                ctx: &crate::agent::LlmContext<'_>,
                _: &[&dyn crate::agent::tools::Tool],
                _: Option<&mpsc::Sender<AgentEvent>>,
            ) -> anyhow::Result<(Vec<Message>, Option<u64>)> {
                let message = if matches!(ctx.messages.last(), Some(Message::ToolResult(_))) {
                    Message::Assistant(crate::agent::AssistantMessage {
                        content: "Done".into(),
                    })
                } else {
                    Message::ToolCall(ToolCall {
                        call_id: "view".into(),
                        name: "view_image".into(),
                        arguments: serde_json::json!({"path": self.0}),
                    })
                };
                Ok((vec![message], None))
            }
        }
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("screen.png");
        let bytes = crate::agent::image::tests::sample(image::ImageFormat::Png);
        std::fs::write(&path, &bytes).unwrap();
        let image = crate::agent::Image::from_bytes(&bytes).unwrap();
        let store = Arc::new(SqliteSessionStore::open(dir.path().join("sessions")).unwrap());
        let runner = AgentRunner::new(
            Arc::new(Agent::new(
                Arc::new(Model(path)),
                ToolRegistry::default().register(Arc::new(ViewImageTool)),
                ContextBuilder::new("test"),
            )),
            store,
        );
        let id = SessionId::new("cli:live-images");
        runner.prepare_session(&id).await.unwrap();
        let (progress, mut events) = mpsc::channel(16);
        let live_images = LiveToolImages::default();
        let message = IncomingMessage::new(InterfaceId("cli".into()), "live-images", "look");
        AgentEvent::with_tool_images(
            live_images.clone(),
            runner.run(id.clone(), message, Some(progress)),
        )
        .await
        .unwrap();

        let mut app = App::default();
        restore_history(&mut app, &Session::new(id.clone()));
        app.push_user_message("look".into());
        show_progress(&mut app, AgentEvent::TextDelta("obsolete".into()));
        while let Some(event) = events.recv().await {
            show_local_progress(&mut app, &runner, &id, &live_images, event)
                .await
                .unwrap();
        }
        assert_eq!(app.history_images[&2][0].data_url, image.data_url);
        assert!(app.messages[2].content.contains("[Images: 1]"));
        assert!(live_images.lock().unwrap().is_empty());
        show_local_progress(
            &mut app,
            &runner,
            &id,
            &live_images,
            AgentEvent::InputConsumed,
        )
        .await
        .unwrap();
        assert_eq!(app.messages.len(), 2);
        assert_eq!(app.history_images[&1][0].data_url, image.data_url);
        assert!(!app.history_images.contains_key(&2));
        app.push_kodrik_message("Done".into());
        let saved = runner.load_session(id).await.unwrap();
        refresh_history(&mut app, &saved);
        assert_eq!(app.history_images.len(), 1);
        assert_eq!(app.history_images[&1][0].data_url, image.data_url);
        assert!(!refresh_history(&mut app, &saved));
    }

    #[test]
    fn transcript_refresh_changes_full_data_with_identical_compact_preview() {
        use crate::agent::message::{ToolCall, ToolResult};
        let history = |prefix: &str| {
            let mut session = Session::new(SessionId::new("transcript"));
            session.push(Message::ToolCall(ToolCall {
                call_id: "c".into(),
                name: "exec_command".into(),
                arguments: serde_json::json!({"cmd":"echo test"}),
            }));
            session.push(Message::ToolResult(ToolResult { call_id: "c".into(), content: serde_json::json!({"exit_code":0,"stdout":format!("a\nb\nc\nd\n{prefix}"),"stdout_truncated":true,"stdout_path":"/available/output"}).into() }));
            session
        };
        let mut app = App::default();
        restore_history(&mut app, &history("old prefix"));
        let compact = app.messages[0].content.clone();
        assert!(refresh_history(&mut app, &history("new prefix")));
        assert_eq!(app.messages[0].content, compact);
        assert!(app.full_tools[&0].contains("new prefix"));
        assert!(app.full_tools[&0].contains("Output truncated · Full output: /available/output"));
        assert!(!refresh_history(&mut app, &history("new prefix")));
        reset_session(&mut app);
        assert!(app.full_tools.is_empty());
    }

    #[test]
    fn expanded_command_shows_only_the_selected_stream() {
        let mut app = App::default();
        let cmd = "long command ".repeat(100) + "\nprintf done";
        show_progress(
            &mut app,
            AgentEvent::ToolStarted {
                call_id: "full".into(),
                name: "exec_command".into(),
                arguments: serde_json::json!({"cmd": cmd, "workdir": "/tmp/project", "timeout_ms": 30000}),
            },
        );
        show_progress(
            &mut app,
            AgentEvent::ToolFinished {
                call_id: "full".into(),
                failed: false,
                output: serde_json::json!({"exit_code":0,"stdout":"stdout sentinel\nsecond stdout","stderr":"stderr sentinel\nsecond stderr"}),
            },
        );
        assert!(
            app.full_tools[&0].contains(&cmd),
            "full command must be available"
        );
        assert!(!app.display_messages()[0].content.contains("Ctrl+T"));
        app.tools_expanded = true;
        let expanded = &app.display_messages()[0].content;
        assert!(expanded.contains("\nprintf done\n│ stdout sentinel\n│ second stdout"));
        assert!(!expanded.contains("\nResult\n"));
        assert!(!expanded.contains("stderr sentinel"));
        assert!(!expanded.contains("stdout:"));
        let header = "exec_command — /tmp/project — 30s — exit 0";
        assert_eq!(expanded.lines().next(), Some(header));
        assert_eq!(app.messages[0].content.lines().next(), Some(header));
        assert!(!expanded.contains("\nArguments\n"));
        assert!(expanded.ends_with("│ second stdout"));
    }

    #[test]
    fn completed_native_copy_clears_its_selection() {
        let mut app = selected_draft_app();
        let id = app.view.selection_id();
        complete_copy(&mut app, id, Ok(clipboard::CopyOutcome::Confirmed), |_| {
            panic!("native success must not write to terminal")
        });
        assert!(app.view.selected_text().is_none());
        assert_eq!(app.copy_notice.as_ref().unwrap().0, "Copied to clipboard");
    }

    #[test]
    fn terminal_copy_clears_selection_only_after_the_write_succeeds() {
        let mut app = selected_draft_app();
        let id = app.view.selection_id();
        complete_copy(
            &mut app,
            id,
            Ok(clipboard::CopyOutcome::Terminal("sequence".into())),
            |_| Err(io::Error::other("write failed")),
        );
        assert_eq!(app.view.selected_text().as_deref(), Some("draft"));
        let mut output = Vec::new();
        complete_copy(
            &mut app,
            id,
            Ok(clipboard::CopyOutcome::Terminal("sequence".into())),
            |sequence| output.write_all(sequence.as_bytes()),
        );
        assert_eq!(output, b"sequence");
        assert!(app.view.selected_text().is_none());
    }

    #[test]
    fn older_copy_completion_preserves_a_newer_selection() {
        let old = selected_draft_app().view.selection_id();
        let mut app = selected_draft_app();
        complete_copy(&mut app, old, Ok(clipboard::CopyOutcome::Confirmed), |_| {
            Ok(())
        });
        assert_eq!(app.view.selected_text().as_deref(), Some("draft"));
        let id = app.view.selection_id();
        complete_copy(
            &mut app,
            id,
            Err(io::Error::other("clipboard unavailable")),
            |_| Ok(()),
        );
        assert_eq!(app.view.selected_text().as_deref(), Some("draft"));
    }

    fn selected_draft_app() -> App {
        use crossterm::event::{MouseButton, MouseEvent};
        use ratatui::{Terminal, backend::TestBackend};
        let mut app = App {
            status: Status::Working,
            ..Default::default()
        };
        app.insert_input("draft");
        let mut terminal = Terminal::new(TestBackend::new(40, 20)).unwrap();
        terminal.draw(|frame| ui::render(&mut app, frame)).unwrap();
        for (kind, column) in [
            (MouseEventKind::Down(MouseButton::Left), 3),
            (MouseEventKind::Drag(MouseButton::Left), 7),
            (MouseEventKind::Up(MouseButton::Left), 7),
        ] {
            app.view.mouse(
                MouseEvent {
                    kind,
                    column,
                    row: 17,
                    modifiers: KeyModifiers::NONE,
                },
                &mut app.scroll,
            );
        }
        app
    }

    #[test]
    fn stats_close_before_stop_or_when_composing_the_next_request() {
        let mut app = App {
            status: Status::Working,
            ..Default::default()
        };
        let esc = KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE);
        app.stats_report = Some("report".into());
        assert_eq!(
            selection_command(&mut app, esc),
            Some(SelectionCommand::Clear)
        );
        assert!(app.stats_report.is_none());
        assert!(matches!(app.status, Status::Working));
        assert_eq!(selection_command(&mut app, esc), None);
        app.stats_report = Some("report".into());
        app.insert_input("next");
        assert!(app.stats_report.is_none());
        assert_eq!(app.composer.input, "next");
    }

    #[test]
    fn scrolled_escape_is_consumed_before_stop_in_both_event_loops() {
        for status in [Status::Working, Status::Recovering] {
            let mut app = App {
                status,
                scroll: 10,
                ..Default::default()
            };
            assert_eq!(
                selection_command(&mut app, KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE)),
                Some(SelectionCommand::Clear)
            );
            assert_eq!(app.scroll, 0);
            assert!(matches!(app.status, Status::Working | Status::Recovering));
            assert_eq!(
                selection_command(&mut app, KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE)),
                None
            );
        }
    }

    #[test]
    fn selection_keys_copy_and_clear_before_regular_input_actions() {
        let mut app = selected_draft_app();
        assert_eq!(
            selection_command(
                &mut app,
                KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL)
            ),
            Some(SelectionCommand::Copy("draft".into()))
        );
        assert_eq!(app.composer.input, "draft");
        assert!(!app.should_quit);
        assert!(matches!(app.status, Status::Working));
        assert_eq!(
            selection_command(&mut app, KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE)),
            Some(SelectionCommand::Clear)
        );
        assert!(matches!(app.status, Status::Working));
        assert_eq!(
            selection_command(&mut app, KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE)),
            None
        );
    }

    #[test]
    fn language_command_persists_without_losing_draft_history_or_running_state() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("preferences/tui-language");
        assert_eq!(load_language(&path, Language::Ru).unwrap(), Language::Ru);
        let mut app = App::default();
        app.insert_input("unfinished draft");
        app.push_user_message("original message".into());
        show_progress(&mut app, AgentEvent::TextDelta("model text".into()));
        app.status = Status::Working;
        app.model = "model-id".into();
        app.scroll = 4;
        let cursor = app.composer.input_cursor;
        assert!(handle_language_command(&mut app, "/language ru", &path));
        assert_eq!(app.language, Language::Ru);
        assert_eq!(load_language(&path, Language::En).unwrap(), Language::Ru);
        assert_eq!(app.composer.input, "unfinished draft");
        assert_eq!(app.composer.input_cursor, cursor);
        assert_eq!(app.messages[0].content, "original message");
        assert_eq!(app.messages[1].content, "model text");
        assert_eq!(app.streaming_message, Some(1));
        assert_eq!(app.scroll, 4);
        assert!(matches!(app.status, Status::Working));
        assert!(app.messages.last().unwrap().content.contains("русский"));
        for input in ["/language", "/language de", "/language ru extra"] {
            assert!(handle_language_command(&mut app, input, &path));
            assert_eq!(app.language, Language::Ru);
            assert_eq!(load_language(&path, Language::En).unwrap(), Language::Ru);
            assert_eq!(
                app.messages.last().unwrap().content,
                "Использование: /language en|ru"
            );
        }
        assert!(!handle_language_command(&mut app, "message", &path));
        assert!(handle_language_command(&mut app, "/language en", &path));
        assert_eq!(load_language(&path, Language::Ru).unwrap(), Language::En);
        app.language = Language::Ru;
        reset_session(&mut app);
        assert_eq!(app.language, Language::Ru);
        assert_eq!(app.model, "model-id");
        assert!(app.messages.is_empty());
        assert!(matches!(app.status, Status::Ready));
    }

    #[test]
    fn failed_language_save_keeps_selection_and_reports_localized_error() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("tui-language");
        std::fs::create_dir(&path).unwrap();
        let mut app = App {
            language: Language::Ru,
            ..Default::default()
        };
        assert!(handle_language_command(&mut app, "/language en", &path));
        assert_eq!(app.language, Language::Ru);
        assert!(
            app.messages[0]
                .content
                .starts_with("Не удалось сохранить язык интерфейса:")
        );
        std::fs::write(directory.path().join("invalid"), "unsupported").unwrap();
        assert_eq!(
            load_language(&directory.path().join("invalid"), Language::Ru).unwrap(),
            Language::Ru
        );
    }

    #[test]
    fn typed_compaction_retains_result_without_polluting_stream() {
        let mut app = App::default();
        show_progress(&mut app, AgentEvent::TextDelta("partial reply".into()));
        let started_at = chrono::Utc::now();
        let progress = crate::agent::CompactionProgress {
            completed_tokens: 250,
            total_tokens: 1000,
            completed_chunks: 1,
            total_chunks: 4,
            model_calls: 2,
            started_at,
            request_started_at: Some(started_at),
            finished_at: None,
            background: true,
            before_tokens: 12000,
            after_tokens: None,
        };
        show_progress(&mut app, AgentEvent::CompactionProgress(progress.clone()));
        assert!(app.compacting);
        assert_eq!(
            app.compaction_progress.as_ref().unwrap().completed_chunks,
            1
        );
        let mut completed = progress;
        completed.finished_at = Some(chrono::Utc::now());
        completed.after_tokens = Some(3000);
        show_progress(&mut app, AgentEvent::CompactionProgress(completed));
        show_progress(
            &mut app,
            AgentEvent::Compaction("Context compacted; continuing…".into()),
        );
        assert!(!app.compacting);
        assert_eq!(
            app.compaction_progress.as_ref().unwrap().after_tokens,
            Some(3000)
        );
        show_progress(&mut app, AgentEvent::TextDelta(" continues".into()));
        assert_eq!(app.messages.len(), 1);
        assert_eq!(app.messages[0].content, "partial reply continues");
        show_progress(
            &mut app,
            AgentEvent::Compaction("Compacting conversation context…".into()),
        );
        assert!(app.compaction_progress.is_none());
    }

    #[test]
    fn compaction_progress_preserves_streaming_reply() {
        let mut app = App::default();
        show_progress(&mut app, AgentEvent::TextDelta("partial reply".into()));
        let streaming = app.streaming_message;
        show_progress(
            &mut app,
            AgentEvent::Compaction("Compacting conversation context…".into()),
        );
        assert!(app.compacting);
        assert_eq!(app.streaming_message, streaming);
        assert_eq!(app.messages.len(), 1);
        assert_eq!(app.messages[0].content, "partial reply");
        show_progress(
            &mut app,
            AgentEvent::Compaction("Context compacted; continuing…".into()),
        );
        assert!(!app.compacting);
        show_progress(&mut app, AgentEvent::TextDelta(" continues".into()));
        assert_eq!(app.messages[0].content, "partial reply continues");
    }

    #[test]
    fn russian_progress_translates_labels_and_preserves_details() {
        let mut app = App {
            language: Language::Ru,
            ..Default::default()
        };
        show_progress(
            &mut app,
            AgentEvent::Retrying("Request failed. Retry 2/3 in 4 sec".into()),
        );
        assert_eq!(
            app.messages[0].content,
            "Ошибка запроса. Повтор 2/3 через 4 с"
        );
        show_progress(
            &mut app,
            AgentEvent::Compaction("Compacting conversation context…".into()),
        );
        assert!(app.compacting);
        show_progress(
            &mut app,
            AgentEvent::ToolFinished {
                call_id: "id".into(),
                failed: false,
                output: serde_json::json!({"exit_code": 1, "stderr": "unchanged error detail"}),
            },
        );
        assert_eq!(
            app.messages[1].content,
            "код выхода 1\n│ unchanged error detail"
        );
        app.update_plan(
            crate::agent::tools::TaskPlan::parse(
                serde_json::json!({"plan": [{"step": "Original model text", "status": "pending"}]}),
            )
            .unwrap(),
        );
        assert_eq!(
            app.plan.as_deref(),
            Some("План · 1/1 · → Original model text")
        );
    }

    #[test]
    fn session_change_notice_distinguishes_creation_and_named_switch() {
        for (language, title, expected) in [
            (Language::Ru, None, "Создал новый диалог"),
            (Language::Ru, Some("Питание"), "Перешёл в диалог «Питание»"),
            (
                Language::En,
                Some("Nutrition"),
                "Switched to conversation «Nutrition»",
            ),
        ] {
            let mut app = App {
                language,
                ..Default::default()
            };
            show_progress(
                &mut app,
                AgentEvent::SessionChanged {
                    session_id: SessionId::new("target"),
                    previous_user_messages: 0,
                    title: title.map(str::to_owned),
                },
            );
            assert_eq!(app.messages.last().unwrap().content, expected);
        }
    }

    #[test]
    fn session_change_keeps_current_and_queued_input_but_clears_old_history() {
        let mut app = App {
            session: Some(SessionId::new("old-session")),
            ..Default::default()
        };
        app.push_user_message("old".into());
        app.push_kodrik_message("old answer".into());
        app.push_user_message("new topic".into());
        app.push_user_message("queued correction".into());
        app.composer.input = "unfinished draft".into();
        app.context_tokens = Some(900);
        app.navigation.selected = Some(0);
        show_progress(
            &mut app,
            AgentEvent::SessionChanged {
                session_id: SessionId::new("new-session"),
                previous_user_messages: 1,
                title: None,
            },
        );
        assert_eq!(app.messages[0].content, "new topic");
        assert_eq!(app.messages[1].content, "queued correction");
        assert_eq!(app.messages.len(), 3);
        assert_eq!(app.composer.input, "unfinished draft");
        assert_eq!(app.context_tokens, None);
        assert_eq!(app.session.as_ref().unwrap().as_str(), "new-session");
        assert!(app.navigation.selected.is_none());
    }

    #[test]
    fn switched_session_refresh_restores_target_history_and_request() {
        let mut app = App::default();
        app.push_user_message("source request".into());
        app.composer.input = "unfinished draft".into();
        show_progress(
            &mut app,
            AgentEvent::SessionChanged {
                session_id: SessionId::new("target"),
                previous_user_messages: 1,
                title: None,
            },
        );
        let mut target = Session::new(SessionId::new("target"));
        for content in ["target history", "source request"] {
            target.push(Message::User(crate::agent::UserMessage {
                browser_client_id: None,
                browser_context: None,
                content: content.into(),
                images: vec![],
                files: vec![],
            }));
        }
        assert!(refresh_history(&mut app, &target));
        assert_eq!(app.messages[0].content, "target history");
        assert_eq!(app.messages[1].content, "source request");
        assert_eq!(app.composer.input, "unfinished draft");
    }

    #[test]
    fn retry_replaces_partial_stream_and_preserves_user_correction() {
        let mut app = App::default();
        show_progress(&mut app, AgentEvent::TextDelta("broken partial".into()));
        app.push_user_message("correction".into());
        show_progress(&mut app, AgentEvent::Retrying("Retry 1/3".into()));
        assert!(app.streaming_message.is_none());
        show_progress(&mut app, AgentEvent::TextDelta("new answer".into()));
        app.finish_stream("completed answer".into());
        assert_eq!(
            app.messages
                .iter()
                .map(|m| m.content.as_str())
                .collect::<Vec<_>>(),
            ["Retry 1/3", "correction", "completed answer"]
        );
    }

    #[test]
    fn streamed_text_is_visible_and_completed_without_duplicates() {
        let mut app = App::default();
        show_progress(&mut app, AgentEvent::TextDelta("Проверяю ".into()));
        show_progress(&mut app, AgentEvent::TextDelta("файлы".into()));
        assert_eq!(app.messages.len(), 1);
        assert_eq!(app.messages[0].content, "Проверяю файлы");
        show_progress(
            &mut app,
            AgentEvent::Message(crate::agent::AssistantMessage {
                content: "Проверяю файлы.".into(),
            }),
        );
        assert_eq!(app.messages.len(), 1);
        assert_eq!(app.messages[0].content, "Проверяю файлы.");
        show_progress(&mut app, AgentEvent::TextDelta("Гото".into()));
        show_progress(&mut app, AgentEvent::TextDelta("во".into()));
        app.finish_stream("Готово!".into());
        assert_eq!(app.messages.len(), 2);
        assert_eq!(app.messages[1].content, "Готово!");
        assert!(app.streaming_message.is_none());
    }

    #[test]
    fn steering_keeps_streamed_replies_and_user_messages_separate() {
        let mut app = App {
            status: Status::Working,
            ..Default::default()
        };
        show_progress(&mut app, AgentEvent::TextDelta("Old ".into()));
        app.insert_input("correction");
        assert_eq!(
            app.update(event::KeyEvent::new(
                KeyCode::Enter,
                event::KeyModifiers::NONE
            ))
            .as_deref(),
            Some("correction")
        );
        show_progress(&mut app, AgentEvent::TextDelta("reply".into()));
        show_progress(
            &mut app,
            AgentEvent::Message(crate::agent::AssistantMessage {
                content: "Old reply".into(),
            }),
        );
        show_progress(&mut app, AgentEvent::TextDelta("Corrected ".into()));
        app.finish_stream("Corrected reply".into());
        assert_eq!(
            app.messages
                .iter()
                .map(|m| m.content.as_str())
                .collect::<Vec<_>>(),
            ["Old reply", "correction", "Corrected reply"]
        );
        assert!(matches!(app.messages[1].role, AppMessageRole::User));
    }

    #[test]
    fn steering_discards_partial_stream_but_keeps_user_input_and_tools() {
        let mut app = App::default();
        app.push_user_message("initial".into());
        show_progress(&mut app, AgentEvent::TextDelta("obsolete".into()));
        app.push_user_message("correction".into());
        show_progress(
            &mut app,
            AgentEvent::ToolStarted {
                call_id: "tool".into(),
                name: "exec_command".into(),
                arguments: serde_json::json!({"cmd":"pwd"}),
            },
        );
        assert!(show_progress(&mut app, AgentEvent::InputConsumed));
        assert!(app.streaming_message.is_none());
        show_progress(
            &mut app,
            AgentEvent::ToolFinished {
                call_id: "tool".into(),
                failed: false,
                output: serde_json::json!({"exit_code":0}),
            },
        );
        show_progress(&mut app, AgentEvent::TextDelta("new".into()));
        app.finish_stream("corrected answer".into());
        assert_eq!(
            app.messages
                .iter()
                .map(|m| m.content.as_str())
                .collect::<Vec<_>>(),
            [
                "initial",
                "correction",
                "exec_command — exit 0\n$ pwd",
                "corrected answer"
            ]
        );
    }

    #[test]
    fn plan_updates_do_not_append_history_messages() {
        let mut app = App::default();
        for status in ["in_progress", "completed"] {
            if status == "completed" {
                app.push_kodrik_message("Inspection finished".into());
            }
            let arguments = serde_json::json!({"plan": [{"step": "Inspect", "status": status}]});
            show_progress(
                &mut app,
                AgentEvent::ToolStarted {
                    call_id: "plan".into(),
                    name: "update_plan".into(),
                    arguments: arguments.clone(),
                },
            );
            show_progress(
                &mut app,
                AgentEvent::PlanUpdated(crate::agent::tools::TaskPlan::parse(arguments).unwrap()),
            );
            show_progress(
                &mut app,
                AgentEvent::ToolFinished {
                    call_id: "plan".into(),
                    failed: false,
                    output: serde_json::json!("Plan updated"),
                },
            );
        }
        assert_eq!(app.messages.len(), 1);
        assert_eq!(app.messages[0].content, "Inspection finished");
        assert_eq!(app.plan.as_deref(), Some("Plan · 1/1 · ✓ Inspect"));
    }

    #[test]
    fn plan_refresh_restores_latest_successful_update_without_history_changes() {
        use crate::agent::message::{ToolCall, ToolResult};
        let mut session = Session::new(SessionId::new("plan-history"));
        let mut app = App::default();
        app.composer.input = "unfinished draft".into();
        for (id, status, output, expected) in [
            (
                "1",
                "pending",
                serde_json::json!("Plan updated"),
                "Plan · 1/1 · → Inspect",
            ),
            (
                "2",
                "completed",
                serde_json::json!("Plan updated"),
                "Plan · 1/1 · ✓ Inspect",
            ),
            (
                "3",
                "pending",
                serde_json::json!({"error": "failed"}),
                "Plan · 1/1 · ✓ Inspect",
            ),
            (
                "4",
                "pending",
                serde_json::json!({"interrupted": true}),
                "Plan · 1/1 · ✓ Inspect",
            ),
        ] {
            session.push(Message::ToolCall(ToolCall {
                call_id: id.into(),
                name: "update_plan".into(),
                arguments: serde_json::json!({"plan": [{"step": "Inspect", "status": status}]}),
            }));
            session.push(Message::ToolResult(ToolResult {
                call_id: id.into(),
                content: output.into(),
            }));
            assert!(refresh_history(&mut app, &session));
            assert_eq!(app.plan.as_deref(), Some(expected));
            assert_eq!(
                app.messages.len(),
                match id {
                    "3" => 1,
                    "4" => 2,
                    _ => 0,
                }
            );
            assert_eq!(app.composer.input, "unfinished draft");
            assert!(!refresh_history(&mut app, &session));
        }
        let mut restored = App::default();
        restore_history(&mut restored, &session);
        assert_eq!(restored.plan, app.plan);
        assert!(refresh_history(
            &mut app,
            &Session::new(SessionId::new("empty"))
        ));
        assert!(app.plan.is_none());
    }

    #[test]
    fn session_change_and_reset_clear_the_pinned_plan() {
        let mut app = App::default();
        app.update_plan(
            crate::agent::tools::TaskPlan::parse(serde_json::json!({
                "plan": [{"step": "Inspect", "status": "pending"}]
            }))
            .unwrap(),
        );
        show_progress(
            &mut app,
            AgentEvent::SessionChanged {
                session_id: SessionId::new("new"),
                previous_user_messages: 0,
                title: None,
            },
        );
        assert!(app.plan.is_none());
        app.plan = Some("Old plan".into());
        reset_session(&mut app);
        assert!(app.plan.is_none());
    }

    fn append_plan_update(session: &mut Session, id: &str, step: &str, status: &str) {
        use crate::agent::message::{ToolCall, ToolResult};
        session.push(Message::ToolCall(ToolCall {
            call_id: id.into(),
            name: "update_plan".into(),
            arguments: serde_json::json!({"plan": [{"step": step, "status": status}]}),
        }));
        session.push(Message::ToolResult(ToolResult {
            call_id: id.into(),
            content: serde_json::json!("Plan updated").into(),
        }));
    }

    #[test]
    fn plan_history_clears_completed_plans_at_the_next_user_request() {
        use crate::agent::message::UserMessage;
        for (status, expected) in [
            ("pending", Some("Plan · 1/1 · → Inspect")),
            ("in_progress", Some("Plan · 1/1 · → Inspect")),
            ("completed", None),
        ] {
            let mut session = Session::new(SessionId::new("plan-boundary"));
            append_plan_update(&mut session, "first", "Inspect", status);
            let mut app = App::default();
            restore_history(&mut app, &session);

            assert!(app.plan.is_some());
            session.push(Message::User(UserMessage {
                browser_client_id: None,
                browser_context: None,
                content: "next request".into(),
                images: Vec::new(),
                files: Vec::new(),
            }));
            assert!(refresh_history(&mut app, &session));
            assert_eq!(app.plan.as_deref(), expected, "{status}");
            let mut restored = App::default();
            restore_history(&mut restored, &session);
            assert_eq!(restored.plan.as_deref(), expected, "{status}");
            assert!(!refresh_history(&mut app, &session));

            append_plan_update(&mut session, "second", "New task", "pending");
            assert!(refresh_history(&mut app, &session));
            assert_eq!(app.plan.as_deref(), Some("Plan · 1/1 · → New task"));
            app.push_user_message("continue the new plan".into());
            assert_eq!(app.plan.as_deref(), Some("Plan · 1/1 · → New task"));
        }
    }

    #[test]
    fn reloaded_completed_plans_clear_on_live_user_input() {
        let mut session = Session::new(SessionId::new("completed-plan"));
        append_plan_update(&mut session, "first", "Inspect", "completed");
        let mut app = App::default();
        assert!(refresh_history(&mut app, &session));
        app.push_user_message("next request".into());
        assert!(app.plan.is_none());

        let mut restored = App::default();
        restore_history(&mut restored, &session);
        restored.push_user_message("next request".into());
        assert!(restored.plan.is_none());
    }

    #[test]
    fn wait_timeout_keeps_running_status() {
        let mut app = App::default();
        show_progress(
            &mut app,
            AgentEvent::ToolStarted {
                call_id: "w".into(),
                name: "wait_agent".into(),
                arguments: serde_json::json!({}),
            },
        );
        show_progress(
            &mut app,
            AgentEvent::ToolFinished {
                call_id: "w".into(),
                failed: false,
                output: serde_json::json!({"status": "running"}),
            },
        );
        assert_eq!(
            app.messages[0].content,
            "wait_agent — running\n│ {\n│ \"status\": \"running\"\n│ }"
        );
        assert!(matches!(
            app.messages[0].role,
            AppMessageRole::Tool(ToolState::Running)
        ));
    }

    #[test]
    fn generic_tool_keeps_arguments_separate_from_status_and_result() {
        let mut app = App::default();
        show_progress(
            &mut app,
            AgentEvent::ToolStarted {
                call_id: "generic".into(),
                name: "mcp__example__search · laptop".into(),
                arguments: serde_json::json!({"query": "first\nsecond", "limit": 3, "filter": {"nested": "hidden"}, "optional": null}),
            },
        );
        assert_eq!(
            app.messages[0].content,
            "mcp__example__search · laptop — running\n⌕ filter: {…} · limit: 3 · query: first second"
        );
        show_progress(
            &mut app,
            AgentEvent::ToolFinished {
                call_id: "generic".into(),
                failed: false,
                output: serde_json::json!({"results": ["result sentinel"]}),
            },
        );
        assert_eq!(
            app.messages[0].content,
            "mcp__example__search · laptop — done\n⌕ filter: {…} · limit: 3 · query: first second\n│ {\n│ \"results\": [\n│ \"result sentinel\"\n│ ]\n+ 1 line (Ctrl+T to expand)"
        );
        app.tools_expanded = true;
        let expanded = &app.display_messages()[0].content;
        assert!(expanded.contains("\"nested\": \"hidden\""));
        assert!(expanded.contains("\n│     \"result sentinel\"\n"));
        assert!(!expanded.contains("Ctrl+T"));
    }

    #[test]
    fn failed_image_call_keeps_path_below_header_and_diagnostic_below_arguments() {
        let mut app = App::default();
        show_progress(
            &mut app,
            AgentEvent::ToolStarted {
                call_id: "image".into(),
                name: "view_image · laptop".into(),
                arguments: serde_json::json!({"path": "screenshot.png"}),
            },
        );
        show_progress(
            &mut app,
            AgentEvent::ToolFinished {
                call_id: "image".into(),
                failed: true,
                output: serde_json::json!({"error": "Image not found"}),
            },
        );
        assert_eq!(
            app.messages[0].content,
            "view_image · laptop — failed\n◉ path: screenshot.png\n│ Image not found"
        );
        assert!(matches!(
            app.messages[0].role,
            AppMessageRole::Tool(ToolState::Failed)
        ));
    }

    #[test]
    fn background_status_row_keeps_completed_check_and_original_snapshot() {
        use serde_json::json;
        let id = uuid::Uuid::new_v4();
        let mut app = App::default();
        show_progress(
            &mut app,
            AgentEvent::ToolStarted {
                call_id: "status".into(),
                name: "exec_job".into(),
                arguments: json!({"action":"status","job_id":id}),
            },
        );
        show_progress(
            &mut app,
            AgentEvent::ToolFinished {
                call_id: "status".into(),
                failed: false,
                output: json!({"job_id":id,"status":"running","stdout":"started"}),
            },
        );
        assert!(app.display_messages()[0].content.contains(" — done"));
        app.merge_job_updates([(
            id,
            json!({"status":"exited","exit_code":0,"stdout":"started\nfinished"}),
        )]);
        for expanded in [false, true] {
            app.tools_expanded = expanded;
            let rows = app.display_messages();
            assert_eq!(rows.len(), 1);
            assert!(matches!(
                rows[0].role,
                AppMessageRole::Tool(ToolState::Success)
            ));
            assert!(
                rows[0]
                    .content
                    .starts_with("exec_job — done\n$ status · job_id:")
            );
            assert_eq!(rows[0].content.matches("│ started").count(), 1);
            assert!(rows[0].content.contains("│ Job: running"));
            assert!(!rows[0].content.contains("│ finished"));
        }
    }

    #[test]
    fn background_launch_row_displays_completion_without_another_tool_call() {
        use serde_json::json;
        let id = uuid::Uuid::new_v4();
        let mut app = App::default();
        show_progress(
            &mut app,
            AgentEvent::ToolStarted {
                call_id: "launch".into(),
                name: "exec_command".into(),
                arguments: json!({"cmd":"cargo test","background":true}),
            },
        );
        show_progress(
            &mut app,
            AgentEvent::ToolFinished {
                call_id: "launch".into(),
                failed: false,
                output: json!({"job_id":id,"status":"running"}),
            },
        );
        assert!(
            app.display_messages()[0]
                .content
                .contains("background — running")
        );
        app.job_updates.insert(
            id,
            json!({"status":"exited","exit_code":7,"stderr":"one\ntwo\nthree\nfour\nfive\nsix"}),
        );
        let rows = app.display_messages();
        assert_eq!(rows.len(), 1);
        assert!(
            rows[0]
                .content
                .starts_with("exec_command — background — exit 7\n$ cargo test")
        );
        assert!(matches!(
            rows[0].role,
            AppMessageRole::Tool(ToolState::Failed)
        ));
        assert!(!rows[0].content.contains("│ six"));
        app.tools_expanded = true;
        assert!(app.display_messages()[0].content.contains("│ six"));
    }

    #[test]
    fn background_shell_uses_command_rows_and_job_status_instead_of_json() {
        let mut app = App::default();
        for (index, (input, output, header, body, state)) in [
            (serde_json::json!({"cmd":"cargo test","background":true,"job_id":null,"action":null}), serde_json::json!({"job_id":"abc","status":"running"}), "exec_command — background — running", "$ cargo test\n│ job_id: abc", ToolState::Running),
            (serde_json::json!({"job_id":"abc","action":"status"}), serde_json::json!({"job_id":"abc","status":"running","stdout":"test output","stderr":""}), "exec_command — done", "$ status · job_id: abc\n│ Job: running\n│ test output", ToolState::Success),
            (serde_json::json!({"job_id":"abc","action":"stop"}), serde_json::json!({"job_id":"abc","status":"stopped","exit_code":null}), "exec_command — done", "$ stop · job_id: abc\n│ Job: stopped", ToolState::Success),
            (serde_json::json!({"job_id":"abc","action":"wait"}), serde_json::json!({"job_id":"abc","status":"exited","exit_code":2,"stderr":"shell error"}), "exec_command — done", "$ wait · job_id: abc\n│ Job: exit 2\n│ shell error", ToolState::Success),
            (serde_json::json!({"job_id":"abc","action":"wait"}), serde_json::json!({"job_id":"abc","status":"failed","error":"worker error"}), "exec_command — done", "$ wait · job_id: abc\n│ Job: failed\n│ worker error", ToolState::Success),
            (serde_json::json!({"job_id":"abc","action":"wait"}), serde_json::json!({"job_id":"abc","status":"timed_out","exit_code":null,"timed_out":true}), "exec_command — done", "$ wait · job_id: abc\n│ Job: timed out", ToolState::Success),
        ].into_iter().enumerate() {
            let call_id = index.to_string();
            show_progress(&mut app, AgentEvent::ToolStarted { call_id:call_id.clone(), name:"exec_command".into(), arguments:input });
            show_progress(&mut app, AgentEvent::ToolFinished { call_id, failed:output["error"].is_string(), output });
            assert_eq!(app.messages[index].content, format!("{header}\n{body}"));
            assert!(matches!(&app.messages[index].role, AppMessageRole::Tool(actual) if std::mem::discriminant(actual) == std::mem::discriminant(&state)));
            assert!(!app.full_tools[&index].contains('"'));
        }
    }

    #[test]
    fn hierarchy_keeps_status_in_header_and_previews_wait_payload() {
        let mut app = App::default();
        show_progress(
            &mut app,
            AgentEvent::ToolStarted {
                call_id: "shell".into(),
                name: "exec_command · mac".into(),
                arguments: serde_json::json!({"cmd": "echo first\necho second"}),
            },
        );
        show_progress(
            &mut app,
            AgentEvent::ToolFinished {
                call_id: "shell".into(),
                failed: false,
                output: serde_json::json!({"exit_code": 0}),
            },
        );
        assert_eq!(
            app.messages[0].content,
            "exec_command · mac — exit 0\n$ echo first\necho second"
        );
        show_progress(
            &mut app,
            AgentEvent::ToolStarted {
                call_id: "wait".into(),
                name: "wait_agent".into(),
                arguments: serde_json::json!({"agent_id": "reviewer", "timeout_ms": 10000}),
            },
        );
        assert_eq!(
            app.messages[1].content,
            "wait_agent — running\n↳ agent_id: reviewer · timeout: 10s"
        );
        show_progress(
            &mut app,
            AgentEvent::ToolFinished {
                call_id: "wait".into(),
                failed: false,
                output: serde_json::json!({"agents": [{"status": "completed", "result": "raw sentinel"}]}),
            },
        );
        assert!(app.messages[1].content.starts_with(
            "wait_agent — completed\n↳ agent_id: reviewer · timeout: 10s\n│ {\n│ \"agents\": ["
        ));
        assert!(app.full_tools[&1].contains("raw sentinel"));
    }

    #[test]
    fn compact_tool_history() {
        let mut app = App::default();
        show_progress(
            &mut app,
            AgentEvent::ToolStarted {
                call_id: "1".into(),
                name: "exec_command".into(),
                arguments: serde_json::json!({"cmd": "cargo test -q", "timeout_ms": 30000}),
            },
        );
        show_progress(
            &mut app,
            AgentEvent::ToolFinished {
                call_id: "1".into(),
                failed: false,
                output: serde_json::json!({"exit_code": 1, "stdout": "first\nsecond\nthird\nfourth\nfifth", "stderr": ""}),
            },
        );
        assert_eq!(app.messages.len(), 1);
        assert_eq!(
            app.display_messages()[0].content,
            "exec_command — 30s — exit 1\n$ cargo test -q\n│ first\n│ second\n│ third\n│ fourth\n+ 1 line (Ctrl+T to expand)"
        );
        assert!(matches!(
            app.messages[0].role,
            AppMessageRole::Tool(ToolState::Failed)
        ));
    }

    #[test]
    fn tool_results_match_call_ids() {
        let mut app = App::default();
        for id in ["a", "b"] {
            assert!(!show_progress(
                &mut app,
                AgentEvent::ToolStarted {
                    call_id: id.into(),
                    name: "exec_command".into(),
                    arguments: serde_json::json!({"cmd": id}),
                }
            ));
        }
        assert!(show_progress(
            &mut app,
            AgentEvent::ToolFinished {
                call_id: "a".into(),
                failed: false,
                output: serde_json::json!({"exit_code": 0}),
            }
        ));
        assert_eq!(app.messages.len(), 2);
        assert_eq!(app.messages[0].content, "exec_command — exit 0\n$ a");
        assert_eq!(app.messages[1].content, "exec_command — running\n$ b");
        assert!(matches!(
            app.messages[0].role,
            AppMessageRole::Tool(ToolState::Success)
        ));
        assert!(matches!(
            app.messages[1].role,
            AppMessageRole::Tool(ToolState::Running)
        ));
    }

    #[test]
    fn command_output_prefers_stdout_on_success_and_stderr_on_failure() {
        let mut output = serde_json::json!({
            "exit_code": 0,
            "stdout": "result",
            "stderr": "warning"
        });
        assert_eq!(command_output(&output, Language::En), "│ result");
        output["exit_code"] = serde_json::json!(1);
        assert_eq!(command_output(&output, Language::En), "│ warning");
        output["stderr"] = serde_json::json!("");
        assert_eq!(command_output(&output, Language::En), "│ result");
    }

    #[test]
    fn command_output_shows_first_four_lines_and_counts_the_rest_below() {
        let output =
            serde_json::json!({"exit_code": 0, "stdout": "one\n\nthree\nfour\nfive\nsix\n"});
        assert_eq!(
            command_output(&output, Language::En),
            "│ one\n│ \n│ three\n│ four\n+ 2 lines (Ctrl+T to expand)"
        );
        assert!(
            command_output(&output, Language::Ru).ends_with("+ 2 строки (Ctrl+T — развернуть)")
        );
    }

    #[test]
    fn patch_shows_changed_files_and_line_counts() {
        let mut app = App::default();
        show_progress(
            &mut app,
            AgentEvent::ToolStarted {
                call_id: "patch".into(),
                name: "apply_patch".into(),
                arguments: serde_json::json!({"workdir": "/project", "patch": "*** Begin Patch\n*** Update File: src/main.rs\n@@\n-    before()\n+    after()\n*** Add File: new.txt\n+hello\n*** End Patch"}),
            },
        );
        show_progress(
            &mut app,
            AgentEvent::ToolFinished {
                call_id: "patch".into(),
                failed: false,
                output: serde_json::json!({"changed_files": [
                    {"path": "src/main.rs", "action": "updated", "added": 1, "removed": 1},
                    {"path": "new.txt", "action": "added", "added": 1, "removed": 0}
                ]}),
            },
        );
        assert_eq!(
            app.messages[0].content,
            "apply_patch — /project — Edited 2 files (+2 -1)\nΔ patch: src/main.rs, new.txt\n│ src/main.rs  +1 -1\n│ new.txt  +1 -0\n│ *** Update File: src/main.rs\n│ @@\n│ -    before()\n│ +    after()\n│ *** Add File: new.txt\n│ +hello"
        );
        let rendered = ui::message_text(&app.messages[0]);
        use ratatui::style::Color;
        for (row, color) in [(6, Color::Red), (7, Color::Green)] {
            assert_eq!(
                rendered.lines[row].spans.last().unwrap().style.fg,
                Some(color)
            );
        }
        assert_eq!(rendered.lines[3].spans[0].content, "│ ");
        assert_eq!(rendered.lines[3].spans[2].style.fg, Some(Color::Green));
        assert_eq!(rendered.lines[3].spans[3].style.fg, Some(Color::Red));
        let compact = app.display_messages()[0].content.clone();
        assert_eq!(compact, app.messages[0].content);
        app.tools_expanded = true;
        assert_eq!(app.display_messages()[0].content, compact);
    }

    #[test]
    fn patch_preview_is_bounded_and_noop_does_not_show_proposed_edits() {
        let mut app = App::default();
        for (id, changed) in [("changed", true), ("noop", false)] {
            show_progress(
                &mut app,
                AgentEvent::ToolStarted {
                    call_id: id.into(),
                    name: "apply_patch · macbook-pro".into(),
                    arguments: serde_json::json!({"patch": "*** Begin Patch\n*** Add File: file.txt\n+one\n+two\n+three\n+four\n+five\n+last\n*** End Patch", "workdir": null}),
                },
            );
            show_progress(
                &mut app,
                AgentEvent::ToolFinished {
                    call_id: id.into(),
                    failed: false,
                    output: if changed {
                        serde_json::json!({"changed_files": [{"path": "file.txt", "action": "added", "added": 6, "removed": 0}]})
                    } else {
                        serde_json::json!({"changed_files": []})
                    },
                },
            );
        }
        assert!(
            app.messages[0]
                .content
                .starts_with("apply_patch · macbook-pro — Added file.txt (+6 -0)")
        );
        assert!(
            app.messages[0]
                .content
                .ends_with("+ 1 line (Ctrl+T to expand)")
        );
        assert!(!app.messages[0].content.contains("+last"));
        assert_eq!(
            app.messages[1].content,
            "apply_patch · macbook-pro — No changes\nΔ patch: file.txt"
        );
        app.tools_expanded = true;
        let expanded = app.display_messages();
        assert!(expanded[0].content.ends_with("\n│ +last"));
        assert!(!expanded[0].content.contains("*** Begin Patch"));
        assert!(!expanded[0].content.contains("*** End Patch"));
        assert!(!expanded[0].content.contains("changed_files"));
        assert_eq!(expanded[1].content, app.messages[1].content);
    }
}

impl App {
    fn mouse(&mut self, mouse: crossterm::event::MouseEvent) -> Option<String> {
        if let Some(sessions) = &self.sessions
            && matches!(
                mouse.kind,
                MouseEventKind::ScrollUp | MouseEventKind::ScrollDown
            )
        {
            self.view.clear_selection();
            self.session_index = if mouse.kind == MouseEventKind::ScrollUp {
                self.session_index.saturating_sub(1)
            } else {
                (self.session_index + 1).min(sessions.len().saturating_sub(1))
            };
            return None;
        }
        self.view.mouse(mouse, &mut self.scroll)
    }
}
#[test]
fn session_wheel_stops_at_last_session_without_scrolling_history() {
    let mut app = App::default();
    app.sessions = Some(vec![
        (SessionId::new("one"), Default::default()),
        (SessionId::new("two"), Default::default()),
    ]);
    for _ in 0..3 {
        app.mouse(crossterm::event::MouseEvent {
            kind: MouseEventKind::ScrollDown,
            column: 2,
            row: 2,
            modifiers: KeyModifiers::NONE,
        });
    }
    assert_eq!(app.session_index, 1);
    assert_eq!(app.scroll, 0);
}
