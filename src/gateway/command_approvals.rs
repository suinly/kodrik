use super::*;
use crate::{
    agent::{
        command_audit::{CommandApproval, CommandAuditMode},
        session::{Session, SessionStore, SqliteSessionStore},
    },
    interfaces::InlineButton,
};
use std::collections::HashSet;

fn approval_view(
    approval: &CommandApproval,
    session: &str,
    language: Language,
    context: &str,
) -> (String, Vec<Vec<InlineButton>>) {
    // Literal menus and debug quoting keep command control characters visible.
    let heading = CommandApproval::heading(language);
    let args = approval.raw_arguments_text();
    let arguments = args
        .split('\n')
        .map(|line| format!("  {}", line.escape_debug()))
        .collect::<Vec<_>>()
        .join("\n");
    let mut body = format!(
        "{}:\n{}: {:?}\n{}:\n{arguments}",
        CommandApproval::invocation_label(language),
        language.pick("Tool", "Инструмент"),
        approval.tool_name,
        language.pick("Arguments", "Аргументы"),
    );
    if let Some(target) = approval.target_text() {
        body.push_str(&format!("\n  {}", target.escape_debug()));
    }
    if !context.is_empty() {
        body.push_str(&format!(
            "\n\n{}:\n{context}",
            language.pick("Context", "Контекст")
        ));
    }
    let text = |summary: &str| format!("{heading}\n\n{summary}\n\n{body}");
    let summary = text(&approval.summary_text(language));
    let text = if summary.encode_utf16().count() <= 4000 {
        summary
    } else {
        text(&approval.reason_text(language))
    };
    // Never offer approval for a command that Telegram cannot display completely.
    if text.encode_utf16().count() > 4000 || approval.id.len() > 59 {
        let text = format!("{}\n{}\n{}: {session}\n/approvals {session}", language.pick(
            "A tool call needs approval, but is too long to review here. Open this session in Web or TUI using the same local store and review the complete tool call before allowing it. TUI command:",
            "Вызов инструмента слишком длинный для просмотра здесь. Откройте диалог в Web или TUI с тем же локальным хранилищем и просмотрите вызов целиком. Команда TUI:",
        ), context.chars().take(1500).collect::<String>(), language.pick("Session", "Сеанс"));
        return (
            if text.encode_utf16().count() <= 4000 {
                text
            } else {
                language.pick("A tool call needs approval but cannot be reviewed here. Open this session in Web.", "Вызов инструмента нельзя просмотреть здесь. Откройте диалог в Web.").into()
            },
            Vec::new(),
        );
    }
    (
        text,
        vec![
            vec![
                InlineButton {
                    text: language.pick("Allow once", "Разрешить один раз").into(),
                    data: format!("ca:a:{}", approval.id),
                },
                InlineButton {
                    text: language.pick("Reject", "Отклонить").into(),
                    data: format!("ca:r:{}", approval.id),
                },
            ],
            vec![InlineButton {
                text: language
                    .pick(
                        "Allow all for this session",
                        "Разрешить всё для этого сеанса",
                    )
                    .into(),
                data: format!("ca:s:{}", approval.id),
            }],
        ],
    )
}

async fn approval_sessions(store: &SqliteSessionStore) -> anyhow::Result<Vec<Session>> {
    let ids: Vec<String> = store.with_connection(|db| {
        let mut query = db.prepare("SELECT DISTINCT a.session_id FROM command_audits a JOIN runs r ON r.id=a.run_id WHERE r.terminal=0 ORDER BY a.session_id")?;
        Ok(query.query_map([], |row| row.get(0))?.collect::<rusqlite::Result<_>>()?)
    }).await?;
    let mut sessions = Vec::new();
    for id in ids {
        if let Some(session) = store.load(&SessionId::new(id)).await?
            && super::session_commands::personal_session(&session)
        {
            sessions.push(session);
        }
    }
    Ok(sessions)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ApprovalRoute {
    Legacy,
    Horizon,
}

#[derive(Clone)]
pub(super) struct ShownApproval {
    conversation: SessionId,
    message: MessageId,
    attempted: std::time::Instant,
    route: ApprovalRoute,
}

fn horizon_session(db: &rusqlite::Connection, session: &str) -> anyhow::Result<bool> {
    // Even a partially missing journal must not fall through to Telegram history.
    for table in ["horizon_routes", "horizon_requests"] {
        if db.table_exists(None, table)?
            && db.query_row(
                &format!("SELECT EXISTS(SELECT 1 FROM {table} WHERE session_id=?1)"),
                [session],
                |row| row.get::<_, bool>(0),
            )?
        {
            return Ok(true);
        }
    }
    Ok(false)
}

// A linked chat, session history or later steering alone is not proof of
// origin. Every submission must resolve to the same private admission.
fn horizon_run_allowed(
    db: &rusqlite::Connection,
    audit: &str,
    run: &str,
    session: &str,
    recipient: &str,
) -> anyhow::Result<bool> {
    let mut stmt = db.prepare(
        "SELECT q.request_id,q.input,h.timeline_id,h.target
         FROM command_audits a JOIN runs r ON r.id=a.run_id AND r.session_id=a.session_id
         JOIN horizon_routes h ON h.session_id=r.session_id
         JOIN horizon_timeline t ON t.id=h.timeline_id AND t.singleton=1 AND t.enrolled_at>=0
         JOIN horizon_link l ON l.recipient=?4
         JOIN json_each(r.payload,'$.submission_ids') j
         LEFT JOIN submissions s ON s.id=j.value AND s.run_id=r.id
             AND s.conversation_id=r.conversation_id AND s.session_id=r.session_id
         LEFT JOIN horizon_requests q ON q.request_id=s.request_id AND q.session_id=h.session_id
         WHERE a.id=?1 AND r.id=?2 AND r.session_id=?3 AND r.conversation_id=?3
             AND r.terminal=0 AND h.target NOT LIKE 'deleted:%'
             AND json_type(r.payload,'$.submission_ids')='array'",
    )?;
    let mut rows = stmt.query(rusqlite::params![audit, run, session, recipient])?;
    let mut found = false;
    while let Some(row) = rows.next()? {
        let Some(request) = row.get::<_, Option<String>>(0)? else {
            return Ok(false);
        };
        let Ok(input) = serde_json::from_str::<serde_json::Value>(&row.get::<_, String>(1)?) else {
            return Ok(false);
        };
        let timeline: String = row.get(2)?;
        let target: String = row.get(3)?;
        let task = input["task"].is_string();
        let direct = input["telegram"].as_str() == Some(recipient);
        if task {
            if target.is_empty() || input.get("telegram").is_some() {
                return Ok(false);
            }
        } else if !target.is_empty() || !direct {
            return Ok(false);
        }
        // Delegations carry only {task}. Completion turns copy the recipient,
        // but must agree with their parent whenever a return edge exists.
        let mut inherited = false;
        if db.table_exists(None, "horizon_returns")? {
            let mut parents = db.prepare(
                "SELECT r.task=?1, h.session_id,
                    CASE WHEN json_valid(p.input) THEN json_extract(p.input,'$.telegram') END
                 FROM horizon_returns r
                 LEFT JOIN horizon_requests p ON p.request_id=r.parent
                 LEFT JOIN horizon_routes h ON h.session_id=p.session_id AND h.timeline_id=?2 AND h.target=''
                 WHERE r.task=?1 OR r.reply=?1",
            )?;
            let mut parents = parents.query([&request, &timeline])?;
            while let Some(parent) = parents.next()? {
                let source: Option<String> = parent.get(1)?;
                if inherited
                    || parent.get::<_, bool>(0)? != task
                    || source.is_none()
                    || (!task && source.as_deref() != Some(session))
                    || parent.get::<_, Option<String>>(2)?.as_deref() != Some(recipient)
                {
                    return Ok(false);
                }
                inherited = true;
            }
        }
        if task && !inherited {
            return Ok(false);
        }
        found = true;
    }
    Ok(found)
}

fn decision_notice(language: Language, approve: bool) -> &'static str {
    if approve {
        language.pick("Tool call allowed once.", "Действие разрешено один раз.")
    } else {
        language.pick("Tool call rejected.", "Действие отклонено.")
    }
}

impl GatewayRunner {
    async fn approval_route(
        &self,
        store: &SqliteSessionStore,
        conversation: &SessionId,
        session: &Session,
        approval: &CommandApproval,
    ) -> anyhow::Result<Option<ApprovalRoute>> {
        let owner = self.approval_recipient.as_ref() == Some(conversation);
        let session = session.id().as_str().to_owned();
        let conversation = conversation.as_str().to_owned();
        let run = approval.run_id.clone();
        let audit = approval.id.clone();
        store
            .with_connection(move |db| {
                let tx = db.transaction()?;
                if !horizon_session(&tx, &session)? {
                    let allowed = session == conversation || tx.query_row(
                    "SELECT EXISTS(SELECT 1 FROM runs WHERE session_id=?1 AND conversation_id=?2)",
                    rusqlite::params![session, conversation], |row| row.get::<_,bool>(0),
                )?;
                    return Ok(allowed.then_some(ApprovalRoute::Legacy));
                }
                if !owner
                    || !tx.table_exists(None, "horizon_link")?
                    || !tx.table_exists(None, "horizon_timeline")?
                    || !tx.table_exists(None, "horizon_routes")?
                    || !tx.table_exists(None, "horizon_requests")?
                {
                    return Ok(None);
                }
                let (_, chat) = conversation.rsplit_once(':').context("Invalid recipient")?;
                let recipient = format!("{conversation}:{chat}");
                let allowed = horizon_run_allowed(&tx, &audit, &run, &session, &recipient)?;
                Ok(allowed.then_some(ApprovalRoute::Horizon))
            })
            .await
    }

    async fn approval_context(
        &self,
        store: &SqliteSessionStore,
        session: &Session,
        approval: &CommandApproval,
        language: Language,
    ) -> anyhow::Result<String> {
        let mut context = format!(
            "{}: {:?}\n{}: {:?}",
            language.pick("Session", "Сеанс"),
            session.id().as_str(),
            language.pick("Run", "Запуск"),
            approval.run_id
        );
        if let Some(recorded) = session
            .webhook_instruction
            .as_deref()
            .and_then(|text| text.strip_prefix("## Recorded delivery source\n"))
            .and_then(|text| text.lines().next())
            .and_then(|text| serde_json::from_str::<serde_json::Value>(text).ok())
        {
            context.push_str(&format!(
                "\nWebhook: {:?} ({:?})",
                recorded["webhook_name"].as_str().unwrap_or_default(),
                recorded["webhook_id"].as_str().unwrap_or_default()
            ));
        }
        if let Some((run, _)) = store.load_run(&approval.run_id).await? {
            if run.conversation_id.starts_with("companion:wakeup:") {
                context.push_str(&format!(
                    "\n{}: {:?}",
                    language.pick("Wakeup", "Пробуждение"),
                    run.conversation_id
                ));
            }
            for id in &run.submission_ids {
                if let Some(submission) = store.submission_by_id(id).await? {
                    context.push_str(&format!(
                        "\n{}: {:?}",
                        language.pick("Request", "Запрос"),
                        submission.request.request_id
                    ));
                }
            }
        }
        if let Some(base) = &self.approval_web_base {
            let mut url = base.join("app/chat/")?;
            url.path_segments_mut()
                .map_err(|_| anyhow::anyhow!("Invalid Web base URL"))?
                .pop_if_empty()
                .push(session.id().as_str());
            context.push_str(&format!("\n{}: {url}", language.pick("Review", "Просмотр")));
        }
        Ok(context)
    }

    pub(super) async fn audit_command_text(
        &self,
        message: &IncomingMessage,
        args: &[&str],
    ) -> anyhow::Result<String> {
        anyhow::ensure!(
            message.callback.is_none()
                && message.webhook.is_none()
                && !message.is_group
                && message.guest_query_id.is_none()
                && message
                    .source
                    .conversation_id
                    .parse::<u64>()
                    .is_ok_and(|id| id > 0)
                && self.allows_message(message)?,
            "Private authorized user command required"
        );
        let language = self.message_language(message);
        if !matches!(
            args,
            [] | ["allow-all"
                | "trusted"
                | "review"
                | "ask"
                | "read-only"
                | "on"
                | "off"
                | "status"]
        ) {
            return Ok(language
                .pick(
                    "Use /audit allow-all|review|ask|read-only|status.",
                    "Используйте /audit allow-all|review|ask|read-only|status.",
                )
                .into());
        }
        let conversation = message.session_id();
        let runner = self.runner_for(&conversation)?;
        let store = runner
            .sqlite_store()
            .context("Command approval store unavailable")?;
        let mut session = store.active_id(&conversation).await?;
        if let Some(value) = args.first().filter(|value| **value != "status") {
            if store.load(&session).await?.is_none() {
                session = runner.new_session(&conversation).await?.id().clone();
            }
            let mode = match *value {
                "allow-all" | "trusted" | "off" => CommandAuditMode::Trusted,
                "review" | "on" => CommandAuditMode::Review,
                "ask" => CommandAuditMode::Ask,
                "read-only" => CommandAuditMode::ReadOnly,
                _ => unreachable!(),
            };
            if mode == CommandAuditMode::Trusted {
                let id = session.as_str().to_owned();
                anyhow::ensure!(
                    !store
                        .with_connection(move |db| horizon_session(db, &id))
                        .await?,
                    "Horizon requires one-shot approval"
                );
            }
            store.set_command_audit_mode(session.as_str(), mode).await?;
        }
        let mode = store.command_audit_mode(session.as_str()).await?;
        Ok(format!(
            "◈ {}: {}.{}\n/audit allow-all — {}\n/audit review — {}\n/audit ask — {}\n/audit read-only — {}",
            language.pick("Session command mode", "Режим инструментов диалога"),
            mode.label(language),
            match mode {
                CommandAuditMode::Trusted => language.pick(
                    " Pending tool calls may proceed.",
                    " Ожидающие действия могут выполняться.",
                ),
                CommandAuditMode::ReadOnly => language.pick(
                    " Writes and unsafe or unclear reads are blocked without approval prompts. Switch modes to allow writes.",
                    " Запись и рискованные или неясные чтения блокируются без запроса подтверждения. Для записи смените режим.",
                ),
                _ => "",
            },
            CommandAuditMode::Trusted.label(language),
            CommandAuditMode::Review.label(language),
            CommandAuditMode::Ask.label(language),
            CommandAuditMode::ReadOnly.label(language),
        ))
    }

    pub(super) async fn show_command_approvals(
        &self,
        shown: &mut HashMap<(String, String), ShownApproval>,
    ) -> anyhow::Result<()> {
        let mut jobs: Vec<_> = if let Some(runners) = &self.chat_runners {
            runners
                .iter()
                .map(|(id, runner)| (id.clone(), runner.clone()))
                .collect()
        } else {
            self.agent_runner
                .unfinished_conversations()
                .await?
                .into_iter()
                .map(|id| (id, self.agent_runner.clone()))
                .collect()
        };
        if let Some(recipient) = &self.approval_recipient {
            jobs.push((recipient.clone(), self.runner_for(recipient)?.clone()));
        }
        for ShownApproval { conversation, .. } in shown.values() {
            jobs.push((conversation.clone(), self.runner_for(conversation)?.clone()));
        }
        jobs.sort_by_key(|(id, _)| {
            (
                Some(id) != self.approval_recipient.as_ref(),
                id.as_str().to_owned(),
            )
        });
        let mut pending = HashSet::new();
        let mut scanned = HashSet::new();
        let mut reachable = HashSet::new();
        let mut remaining = 5;
        for (conversation, runner) in jobs {
            let Some((interface_id, chat)) = conversation.as_str().rsplit_once(':') else {
                continue;
            };
            if !interface_id.starts_with("telegram:") || !chat.parse::<u64>().is_ok_and(|id| id > 0)
            {
                continue;
            }
            let Some(interface) = self.interfaces.iter().find(|interface| {
                interface.id().0 == interface_id && interface.allows_recipient(chat)
            }) else {
                continue;
            };
            let message = IncomingMessage::new(interface.id(), chat, "");
            if !self.allows_message(&message)? {
                continue;
            }
            let Some(store) = runner.sqlite_store() else {
                continue;
            };
            let store_key: String = store
                .with_connection(|db| {
                    Ok(db.query_row(
                        "SELECT file FROM pragma_database_list WHERE name='main'",
                        [],
                        |row| row.get(0),
                    )?)
                })
                .await?;
            if !scanned.insert((store_key.clone(), conversation.clone())) {
                continue;
            }
            reachable.insert(store_key.clone());
            for session in approval_sessions(&store).await? {
                for approval in store
                    .pending_command_approvals(session.id().as_str())
                    .await?
                {
                    let Some(route) = self
                        .approval_route(&store, &conversation, &session, &approval)
                        .await?
                    else {
                        continue;
                    };
                    let key = (store_key.clone(), approval.id.clone());
                    pending.insert(key.clone());
                    if shown.contains_key(&key) || remaining == 0 {
                        continue;
                    }
                    let source = session.id().as_str().to_owned();
                    let visible = route == ApprovalRoute::Legacy && store.with_connection(move |db| {
                        let branches: bool = db.query_row("SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='web_chat_branches')", [], |row| row.get(0))?;
                        let root = if branches {
                            db.query_row("SELECT coalesce((SELECT root_id FROM web_chat_branches WHERE session_id=?1),?1)", [&source], |row| row.get::<_,String>(0))?
                        } else { source };
                        Ok(db.query_row("SELECT EXISTS(SELECT 1 FROM web_push_presence WHERE session_id=?1 AND updated_at>?2)",
                            rusqlite::params![root, chrono::Utc::now().timestamp()-45], |row| row.get::<_,bool>(0))?)
                    }).await?;
                    if visible {
                        continue;
                    }
                    remaining -= 1;
                    let language = interface.language(chat);
                    let context = self
                        .approval_context(&store, &session, &approval, language)
                        .await?;
                    let (text, mut buttons) =
                        approval_view(&approval, session.id().as_str(), language, &context);
                    if route == ApprovalRoute::Horizon {
                        buttons.truncate(1);
                    }
                    match tokio::time::timeout(
                        Duration::from_secs(5),
                        interface.send_buttons(chat, &text, &buttons),
                    )
                    .await
                    {
                        Ok(Ok(id)) => {
                            shown.insert(
                                key,
                                ShownApproval {
                                    conversation: conversation.clone(),
                                    message: id,
                                    attempted: std::time::Instant::now(),
                                    route,
                                },
                            );
                        }
                        Ok(Err(error)) => warn!("Could not send command approval: {error:#}"),
                        Err(_) => warn!("Sending command approval timed out"),
                    }
                }
            }
        }
        let mut stale: Vec<_> = shown
            .iter()
            .filter(|(key, _)| reachable.contains(&key.0) && !pending.contains(*key))
            .map(|(key, value)| (key.clone(), value.clone()))
            .collect();
        // Oldest attempts first so refused deletions cannot starve other messages.
        stale.sort_by_key(|(_, value)| value.attempted);
        for (
            key,
            ShownApproval {
                conversation,
                message: id,
                route,
                ..
            },
        ) in stale.into_iter().take(5)
        {
            let Some((interface_id, chat)) = conversation.as_str().rsplit_once(':') else {
                continue;
            };
            let Some(interface) = self.interfaces.iter().find(|interface| {
                interface.id().0 == interface_id && interface.allows_recipient(chat)
            }) else {
                continue;
            };
            shown.get_mut(&key).unwrap().attempted = std::time::Instant::now();
            let mut notice = None;
            if route == ApprovalRoute::Horizon {
                let message = IncomingMessage::new(interface.id(), chat, "");
                if !self.private_owner_chat(&message) || !self.allows_message(&message)? {
                    continue;
                }
                let Some(store) = self.runner_for(&conversation)?.sqlite_store() else {
                    continue;
                };
                let audit = key.1.clone();
                let decision: Option<String> = store.with_connection(move |db| {
                    Ok(db.query_row("SELECT (SELECT json_extract(payload,'$.decision') FROM command_audits WHERE id=?1)", [audit], |row| row.get(0))?)
                }).await?;
                let language = interface.language(chat);
                notice = Some(match decision.as_deref() {
                    Some("Approved") => decision_notice(language, true),
                    Some("Denied") => decision_notice(language, false),
                    _ => language.pick(
                        "Approval no longer available.",
                        "Подтверждение больше недоступно.",
                    ),
                });
            }
            let cleanup = async {
                if let Some(text) = notice {
                    interface.edit_buttons(chat, &id, text, &[]).await
                } else {
                    interface.delete(chat, &id).await
                }
            };
            match tokio::time::timeout(Duration::from_secs(5), cleanup).await {
                Ok(Ok(())) => {
                    shown.remove(&key);
                }
                Ok(Err(error)) => warn!("Could not update command approval: {error:#}"),
                Err(_) => warn!("Updating command approval timed out"),
            }
        }
        Ok(())
    }

    pub(super) async fn handle_command_approval(
        &self,
        message: &IncomingMessage,
    ) -> anyhow::Result<()> {
        let callback = message
            .callback
            .as_ref()
            .context("Missing command approval callback")?;
        let interface = self
            .interfaces
            .iter()
            .find(|interface| interface.id() == message.source.interface)
            .context("Telegram interface unavailable")?;
        let language = self.message_language(message);
        let result = self.decide_command_approval(message).await;
        let notice = match &result {
            Ok(notice) => *notice,
            Err(_) => language.pick("Approval unavailable or already decided. Review pending tool calls in Web or TUI.", "Подтверждение недоступно или уже обработано. Проверьте ожидающие действия в Web или TUI."),
        };
        // A failed acknowledgement must never undo or repeat a durable decision.
        interface.answer_callback(&callback.id, notice).await?;
        if result.is_ok() {
            interface
                .edit_buttons(
                    &message.source.conversation_id,
                    &callback.message_id,
                    notice,
                    &[],
                )
                .await?;
        }
        result.map(|_| ())
    }

    async fn decide_command_approval(
        &self,
        message: &IncomingMessage,
    ) -> anyhow::Result<&'static str> {
        anyhow::ensure!(
            message.source.interface.0.starts_with("telegram:")
                && !message.is_group
                && message.guest_query_id.is_none()
                && message
                    .source
                    .conversation_id
                    .parse::<u64>()
                    .is_ok_and(|id| id > 0)
                && self.allows_message(message)?,
            "Private authorized chat required"
        );
        let callback = message
            .callback
            .as_ref()
            .context("Missing approval callback")?;
        let parts: Vec<_> = callback.data.split(':').collect();
        let ["ca", action @ ("a" | "r" | "s"), id] = parts.as_slice() else {
            anyhow::bail!("Invalid command approval action")
        };
        let conversation = message.session_id();
        let runner = self.runner_for(&conversation)?;
        let store = runner
            .sqlite_store()
            .context("Command approval store unavailable")?;
        anyhow::ensure!(
            self.interfaces
                .iter()
                .any(|interface| interface.id() == message.source.interface
                    && interface.allows_recipient(&message.source.conversation_id)),
            "Recipient unavailable"
        );
        let id_owned = (*id).to_owned();
        let session_id: Option<String> = store.with_connection(move |db| {
            use rusqlite::OptionalExtension;
            Ok(db.query_row("SELECT a.session_id FROM command_audits a JOIN runs r ON r.id=a.run_id WHERE a.id=?1 AND r.terminal=0", [id_owned], |row| row.get(0)).optional()?)
        }).await?;
        let session = store
            .load(&SessionId::new(
                session_id.context("Command approval unavailable")?,
            ))
            .await?
            .context("Session unavailable")?;
        anyhow::ensure!(
            super::session_commands::personal_session(&session),
            "Personal session required"
        );
        let pending = store
            .pending_command_approvals(session.id().as_str())
            .await?;
        let approval = pending
            .iter()
            .find(|approval| approval.id == *id)
            .context("Command approval unavailable")?;
        let route = self
            .approval_route(&store, &conversation, &session, approval)
            .await?
            .context("Private store binding required")?;
        if route == ApprovalRoute::Horizon {
            anyhow::ensure!(
                *action != "s"
                    && message.webhook.is_none()
                    && !message.from_tui
                    && message.telegram_group.is_none()
                    && message.guest_user_id.is_none()
                    && message
                        .telegram_sender_id
                        .is_none_or(|sender| sender.to_string() == message.source.conversation_id),
                "Private one-shot approval required"
            );
        }
        anyhow::ensure!(
            !approval_view(
                approval,
                session.id().as_str(),
                self.message_language(message),
                &self
                    .approval_context(&store, &session, approval, self.message_language(message))
                    .await?
            )
            .1
            .is_empty(),
            "Complete review requires Web or TUI"
        );
        let language = self.message_language(message);
        if *action == "s" {
            store
                .disable_command_audit_for_approval(session.id().as_str(), id)
                .await?;
            return Ok(language.pick("Allow all is enabled for this session. Pending tool calls may proceed. Use /audit to see other modes.", "Для этого диалога включён режим «Разрешать всё». Ожидающие действия могут выполняться. Другие режимы доступны по команде /audit."));
        }
        let approve = *action == "a";
        store
            .decide_command_approval(session.id().as_str(), id, approve)
            .await?;
        Ok(decision_notice(language, approve))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn command_approval_menus_show_all_arguments_or_have_no_actions() {
        let mut approval = CommandApproval {
            created_at: None,
            id: "request".into(),
            run_id: "run".into(),
            call_id: "call".into(),
            tool_name: "exec_command".into(),
            arguments_json: None,
            target: None,
            cmd: "rm -rf /tmp/test\necho `done`".into(),
            workdir: Some("/tmp/a b".into()),
            reason: "Destructive action".into(),
            reason_code: "destructive".into(),
            description: Some("Deletes a test directory.".into()),
            description_ru: Some("Удаляет тестовый каталог.".into()),
        };
        let (text, buttons) = approval_view(&approval, "session", Language::En, "");
        assert!(text.contains("rm -rf /tmp/test\\\\necho `done`"));
        assert!(text.contains("/tmp/a b"));
        assert!(text.contains("May delete data"));
        assert!(text.contains("\n\nDeletes a test directory. May delete data, overwrite work or change a live service\n\nExact invocation:"));
        assert_eq!(buttons[0][0].data, "ca:a:request");
        assert_eq!(buttons[0][1].data, "ca:r:request");
        assert_eq!(buttons[1][0].data, "ca:s:request");
        let (russian, _) = approval_view(&approval, "session", Language::Ru, "");
        assert!(russian.contains("Возможны удаление данных"));
        assert!(russian.contains("\n\nУдаляет тестовый каталог. Возможны удаление данных"));
        assert!(!russian.contains("Почему нужно разрешение:"));
        assert!(!russian.contains("Deletes a test directory."));
        assert!(!russian.contains("Destructive action") && !russian.contains("May delete data"));
        approval.cmd = "🙂".repeat(2200);
        let (text, buttons) = approval_view(&approval, "session", Language::En, "");
        assert!(buttons.is_empty());
        assert!(text.contains("Web or TUI"));
        assert!(text.contains("/approvals session"));
    }

    #[test]
    fn command_approval_origin_is_visible_and_included_in_the_overflow_guard() {
        let mut approval: CommandApproval = serde_json::from_value(serde_json::json!({
            "id":"request", "run_id":"run", "call_id":"call", "tool_name":"device_exec",
            "cmd":"pwd", "workdir":null, "reason":"review", "reason_code":"review",
            "target": {"tool_kind":"exec", "environment": {
                "connection_id":"00000000-0000-0000-0000-000000000001",
                "generation":"00000000-0000-0000-0000-000000000002"
            }, "project_root":"/project\nsecret", "label":"Owner laptop\nfixture"}
        }))
        .unwrap();
        let (text, buttons) = approval_view(&approval, "session", Language::En, "");
        assert!(
            text.contains("/project\\nsecret"),
            "origin must be visible with control characters escaped"
        );
        assert!(text.contains("00000000-0000-0000-0000-000000000002"));
        assert!(text.contains("Owner laptop\\nfixture"));
        assert!(!buttons.is_empty());
        approval.target.as_mut().unwrap().project_root = "🙂".repeat(2200);
        let (text, buttons) = approval_view(&approval, "session", Language::En, "");
        assert!(
            buttons.is_empty(),
            "unreviewable origin must not allow approval"
        );
        assert!(text.encode_utf16().count() <= 4000);
        approval.target.as_mut().unwrap().project_root = "/project".into();
        approval.target.as_mut().unwrap().label = "🙂".repeat(2200);
        let (_, buttons) = approval_view(&approval, "session", Language::En, "");
        assert!(
            buttons.is_empty(),
            "unreviewable device label must not allow approval"
        );
    }
}
