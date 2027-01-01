use super::*;
use crate::{
    agent::{
        recovery::RecoveryTarget,
        tools::{
            ask_user::{Answer, PendingQuestion},
            telegram_reply::{REPLY_CONTEXT, ReplyContext},
        },
    },
    gateway::{TELEGRAM_QUESTION_CALLBACK, TELEGRAM_QUESTION_REPLY_EN, TELEGRAM_QUESTION_REPLY_RU},
    interfaces::InlineButton,
};

fn question_view(
    question: &PendingQuestion,
    language: Language,
) -> (String, Vec<Vec<InlineButton>>) {
    let text = format!(
        "{}\n\n{}",
        question.question.prompt,
        language.pick(TELEGRAM_QUESTION_REPLY_EN, TELEGRAM_QUESTION_REPLY_RU),
    );
    let buttons = question
        .question
        .options
        .iter()
        .enumerate()
        .map(|(index, text)| {
            vec![InlineButton {
                text: text.clone(),
                data: format!(
                    "{TELEGRAM_QUESTION_CALLBACK}{}:{index}",
                    question.id.simple()
                ),
            }]
        })
        .collect();
    (text, buttons)
}

fn callback_answer(data: &str) -> Option<(uuid::Uuid, Answer)> {
    let (id, index) = data
        .strip_prefix(TELEGRAM_QUESTION_CALLBACK)?
        .split_once(':')?;
    Some((
        uuid::Uuid::try_parse(id).ok()?,
        Answer::Choice {
            index: index.parse().ok()?,
        },
    ))
}

impl GatewayRunner {
    pub(super) async fn show_horizon_question(&self) -> anyhow::Result<()> {
        let Some(web) = &self.horizon_chat else {
            return Ok(());
        };
        let Some((name, chat)) = web.horizon_destination() else {
            return Ok(());
        };
        let Some(interface) = self
            .interfaces
            .iter()
            .find(|i| i.id().0 == name && i.allows_recipient(&chat))
        else {
            return Ok(());
        };
        web.publish_telegram_replies(|body| async {
            let body = body;
            Ok(
                tokio::time::timeout(Duration::from_secs(30), interface.send(&chat, &body))
                    .await??,
            )
        })
        .await?;
        web.publish_horizon(|question| async move {
            let (text, buttons) = question_view(&question, interface.language(&chat));
            let message = tokio::time::timeout(
                Duration::from_secs(10),
                interface.send_buttons(&chat, &text, &buttons),
            )
            .await??;
            Ok(message.0.parse()?)
        })
        .await?;
        Ok(())
    }

    pub(super) async fn show_telegram_question(
        &self,
        runner: &AgentRunner,
        interface: &dyn Interface,
        conversation: &SessionId,
    ) -> anyhow::Result<()> {
        let Some((source, chat)) = conversation.as_str().rsplit_once(':') else {
            return Ok(());
        };
        if !source.starts_with("telegram:")
            || source != interface.id().0
            || !interface.allows_recipient(chat)
        {
            return Ok(());
        }
        let Some(store) = runner.sqlite_store() else {
            return Ok(());
        };
        let send = |question| async move {
            let (text, buttons) = question_view(&question, interface.language(chat));
            let message = tokio::time::timeout(
                Duration::from_secs(10),
                interface.send_buttons(chat, &text, &buttons),
            )
            .await??;
            Ok(message.0.parse()?)
        };
        store
            .publish_telegram_questions(conversation, &send)
            .await?;
        store
            .publish_legacy_telegram_question(conversation, send)
            .await
    }

    pub(super) async fn recover_telegram_conversation(
        &self,
        runner: &AgentRunner,
        interface: Arc<dyn Interface>,
        conversation: SessionId,
    ) -> anyhow::Result<()> {
        let Some((source, chat)) = conversation.as_str().rsplit_once(':') else {
            return Ok(());
        };
        if source != interface.id().0 || !interface.allows_recipient(chat) {
            return Ok(());
        }
        let reply = ReplyContext::new(interface.clone(), chat.to_owned(), None);
        let report = REPLY_CONTEXT
            .scope(
                reply.clone(),
                runner.recover(RecoveryTarget::Conversation(conversation.clone())),
            )
            .await?;
        for (id, reason) in report.blocked {
            warn!("Recovery blocked for {id}: {reason}");
        }
        if runner.has_inbox() {
            drop(reply.take_final_delivery().await);
            self.flush_deliveries(runner, interface.as_ref(), conversation.as_str())
                .await?;
        } else {
            for (_, answer) in report.completed {
                if reply.delivered().await.is_none() {
                    interface.send(chat, &answer.content).await?;
                }
            }
        }
        self.show_telegram_question(runner, interface.as_ref(), &conversation)
            .await
    }

    pub(super) async fn handle_telegram_question_response(
        &self,
        message: &IncomingMessage,
        active: bool,
    ) -> anyhow::Result<bool> {
        let Some(interface) = self
            .interfaces
            .iter()
            .find(|i| i.id() == message.source.interface)
            .cloned()
        else {
            message.acknowledge();
            return Ok(false);
        };
        let chat = &message.source.conversation_id;
        if !interface.allows_recipient(chat) || !self.allows_message(message)? {
            message.acknowledge();
            return Ok(false);
        }
        let conversation = message.session_id();
        let runner = self.runner_for(&conversation)?;
        let response = if let Some(callback) = &message.callback {
            callback_answer(&callback.data).and_then(|(id, answer)| {
                Some((callback.message_id.0.parse::<i32>().ok()?, Some(id), answer))
            })
        } else {
            message
                .telegram_reply_to
                .zip(message.telegram_question_reply.as_ref())
                .map(|(id, text)| (id, None, Answer::Text { text: text.clone() }))
        };
        let web_answer = if let (Some(web), Some(recipient), Some((msg, id, answer))) = (
            &self.horizon_chat,
            message.telegram_question_recipient(),
            &response,
        ) {
            web.answer_horizon(&recipient, *msg, *id, answer.clone())
                .await?
        } else {
            false
        };
        let (asynchronous, legacy) = match (
            runner.sqlite_store(),
            message.telegram_question_recipient(),
            response,
        ) {
            (Some(store), Some(recipient), Some((message_id, id, answer))) if !web_answer => {
                let asynchronous = store
                    .answer_telegram_async_question(
                        &conversation,
                        &recipient,
                        message_id,
                        id,
                        answer.clone(),
                        message,
                    )
                    .await?;
                let legacy = !asynchronous
                    && !active
                    && store
                        .answer_telegram_question(&conversation, &recipient, message_id, id, answer)
                        .await?;
                (asynchronous, legacy)
            }
            _ => (false, false),
        };
        message.acknowledge();
        if let Some(callback) = &message.callback {
            let language = interface.language(chat);
            let feedback = if web_answer || asynchronous || legacy {
                ""
            } else {
                language.pick(
                    "This question is no longer available to you.",
                    "Этот вопрос больше вам недоступен.",
                )
            };
            if let Err(error) = tokio::time::timeout(
                Duration::from_secs(5),
                interface.answer_callback(&callback.id, feedback),
            )
            .await
            .map_err(anyhow::Error::from)
            .and_then(|result| result)
            {
                warn!("Could not acknowledge Telegram question callback: {error:#}");
            }
        }
        if legacy {
            self.recover_telegram_conversation(runner, interface, conversation)
                .await?;
        }
        // The answer is already in the durable inbox, bound to the question's session.
        // Wake the conversation worker rather than asking crash recovery to run it.
        Ok(asynchronous)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        agent::{
            Agent, ContextBuilder, LlmContext,
            llm::LlmProvider,
            message::{AssistantMessage, Message, ToolCall},
            session::SqliteSessionStore,
            tools::{Tool, ToolRegistry, ask_user::AskUserTool},
        },
        gateway::{InterfaceId, SessionCallback},
    };
    use serde_json::json;

    struct Model(bool, Option<Arc<tokio::sync::Notify>>);

    #[async_trait::async_trait]
    impl LlmProvider<crate::agent::llm::Kodrik> for Model {
        async fn generate(
            &self,
            context: &LlmContext<'_>,
            tools: &[&dyn Tool],
            _: Option<&mpsc::Sender<AgentEvent>>,
        ) -> anyhow::Result<(Vec<Message>, Option<u64>)> {
            let message = if tools.is_empty() {
                // Conversation-title generation has no tools.
                Message::Assistant(AssistantMessage {
                    phase: None,
                    content: "Test title".into(),
                })
            } else if let Some(Message::User(user)) = context.messages.last()
                && let Some(answer) =
                    crate::agent::tools::ask_user::async_answer_quote(&user.content)
            {
                assert_eq!(
                    answer,
                    if self.0 {
                        "> Choose\n\nLeft"
                    } else {
                        "> Choose\n\nexact answer"
                    }
                );
                Message::Assistant(AssistantMessage {
                    phase: None,
                    content: "resumed".into(),
                })
            } else if matches!(context.messages.last(), Some(Message::User(user)) if user.content == "older input")
            {
                Message::Assistant(AssistantMessage {
                    phase: None,
                    content: "older reply".into(),
                })
            } else if let Some(Message::ToolResult(result)) = context.messages.last() {
                assert_eq!(result.call_id, "question");
                assert_eq!(result.content.output["status"], "pending");
                if let Some(answered) = &self.1 {
                    answered.notified().await;
                }
                Message::Assistant(AssistantMessage {
                    phase: None,
                    content: "independent work completed".into(),
                })
            } else {
                assert!(tools.iter().any(|tool| tool.name() == "ask_user"));
                Message::ToolCall(ToolCall {
                    call_id: "question".into(),
                    name: "ask_user".into(),
                    arguments: json!({"question":"Choose", "options":["Left", "Right"]}),
                })
            };
            Ok((vec![message], None))
        }
    }

    #[derive(Debug)]
    enum Output {
        Prompt(String, Vec<Vec<InlineButton>>),
        Callback(String),
        Reply(String),
    }

    struct TestTelegram(mpsc::UnboundedSender<Output>, &'static str);
    impl GatewayRunner {
        pub(crate) async fn horizon_test_button(
            web: crate::web::chat::Chat,
            root: &std::path::Path,
        ) {
            let agent = Arc::new(Agent::new(
                Arc::new(Model(true, None)),
                ToolRegistry::default(),
                ContextBuilder::new("telegram"),
            ));
            let store = SqliteSessionStore::open(root.join("telegram-test")).unwrap();
            let mut gateway =
                GatewayRunner::new(Arc::new(AgentRunner::new(agent, Arc::new(store))));
            let (output, mut rx) = mpsc::unbounded_channel();
            gateway
                .interfaces
                .push(Arc::new(TestTelegram(output, "telegram:main")));
            gateway.horizon_chat = Some(web);
            gateway.show_horizon_question().await.unwrap();
            let Output::Prompt(text, buttons) = rx.try_recv().unwrap() else {
                panic!()
            };
            assert!(text.contains("Choose a direction"));
            for (sender, accepted) in [(7, false), (42, true), (42, false)] {
                let mut reply = IncomingMessage::new(InterfaceId("telegram:main".into()), "42", "");
                reply.telegram_sender_id = Some(sender);
                reply.callback = Some(Box::new(SessionCallback {
                    id: "query".into(),
                    message_id: MessageId("20".into()),
                    data: buttons[1][0].data.clone(),
                }));
                assert!(
                    !gateway
                        .handle_telegram_question_response(&reply, false)
                        .await
                        .unwrap()
                );
                let Output::Callback(text) = rx.try_recv().unwrap() else {
                    panic!()
                };
                assert_eq!(text.is_empty(), accepted);
            }
        }
    }

    #[async_trait::async_trait]
    impl Interface for TestTelegram {
        fn id(&self) -> InterfaceId {
            InterfaceId(self.1.into())
        }
        fn stream_replies(&self) -> bool {
            false
        }
        fn allows_recipient(&self, chat: &str) -> bool {
            chat.parse::<i64>().is_ok()
        }
        async fn run(&self, _: mpsc::Sender<Event>) -> anyhow::Result<()> {
            Ok(())
        }
        async fn send(&self, _: &str, text: &str) -> anyhow::Result<MessageId> {
            self.0.send(Output::Reply(text.into()))?;
            Ok(MessageId("21".into()))
        }
        async fn send_buttons(
            &self,
            _: &str,
            text: &str,
            buttons: &[Vec<InlineButton>],
        ) -> anyhow::Result<MessageId> {
            self.0.send(Output::Prompt(text.into(), buttons.to_vec()))?;
            Ok(MessageId("20".into()))
        }
        async fn answer_callback(&self, _: &str, text: &str) -> anyhow::Result<()> {
            self.0.send(Output::Callback(text.into()))?;
            Ok(())
        }
    }

    #[derive(Clone, Copy)]
    enum IdleAnswer {
        Normal,
        Busy,
        Fifo,
        Stop,
    }

    #[tokio::test]
    async fn telegram_question_is_bound_across_restart_and_resumes_original_delivery() {
        for use_button in [false, true] {
            telegram_question_roundtrip(use_button, 5, IdleAnswer::Normal).await;
        }
    }

    #[tokio::test]
    async fn telegram_question_answer_continues_with_restarts_disabled() {
        for use_button in [false, true] {
            telegram_question_roundtrip(use_button, 0, IdleAnswer::Normal).await;
        }
    }

    #[tokio::test]
    async fn telegram_question_answer_resumes_after_long_execution_contention() {
        telegram_question_roundtrip(true, 0, IdleAnswer::Busy).await;
    }

    #[tokio::test]
    async fn telegram_question_answer_drains_older_inbox_head_first() {
        telegram_question_roundtrip(true, 0, IdleAnswer::Fifo).await;
    }

    #[tokio::test]
    async fn telegram_question_answer_wait_allows_stop() {
        telegram_question_roundtrip(true, 0, IdleAnswer::Stop).await;
    }

    #[tokio::test]
    async fn telegram_question_answer_steers_active_run_without_interrupting_it() {
        tokio::time::timeout(Duration::from_secs(5), async {
            let dir = tempfile::tempdir().unwrap();
            let answered = Arc::new(tokio::sync::Notify::new());
            let agent = Arc::new(Agent::new(
                Arc::new(Model(true, Some(answered.clone()))),
                ToolRegistry::default().register(Arc::new(AskUserTool { nonblocking: false })),
                ContextBuilder::new("test"),
            ));
            let store = SqliteSessionStore::open_async(dir.path().into()).await.unwrap();
            let runner = Arc::new(AgentRunner::new(agent, Arc::new(store)).with_restart_limit(0));
            let (output, mut responses) = mpsc::unbounded_channel();
            let interface = Arc::new(TestTelegram(output,"telegram:test"));
            let mut gateway = GatewayRunner::new(runner.clone());
            gateway.interfaces.push(interface.clone());
            let (input, rx) = mpsc::channel(4);
            let mut first = IncomingMessage::new(interface.id(), "42", "hello");
            first.telegram_sender_id = Some(42);
            let conversation = first.session_id();
            input.send(first).await.unwrap();
            let exercise = async {
                let buttons = loop {
                    if let Output::Prompt(_, buttons) = responses.recv().await.unwrap() {
                        break buttons;
                    }
                };
                let mut reply = IncomingMessage::new(interface.id(), "42", "");
                reply.telegram_sender_id = Some(42);
                reply.callback = Some(Box::new(SessionCallback {
                    id: "query".into(), message_id: MessageId("20".into()), data: buttons[0][0].data.clone(),
                }));
                input.send(reply).await.unwrap();
                let Output::Callback(text) = responses.recv().await.unwrap() else { panic!("expected acknowledgment before release"); };
                assert!(text.is_empty());
                answered.notify_one();
                while !matches!(responses.recv().await.unwrap(), Output::Reply(text) if text == "resumed") {}
                drop(input);
            };
            let (result, ()) = tokio::join!(Box::pin(gateway.run_conversation(rx)), exercise);
            result.unwrap();
            let session = runner.load_session(conversation).await.unwrap();
            assert!(session.messages().iter().any(|message| matches!(message, Message::Assistant(m) if m.content == "independent work completed")));
        }).await.unwrap();
    }

    async fn telegram_question_roundtrip(
        use_button: bool,
        restart_limit: u32,
        scenario: IdleAnswer,
    ) {
        let dir = tempfile::tempdir().unwrap();
        let agent = Arc::new(Agent::new(
            Arc::new(Model(use_button, None)),
            ToolRegistry::default().register(Arc::new(AskUserTool { nonblocking: false })),
            ContextBuilder::new("test"),
        ));
        let make_runner = || async {
            let store = SqliteSessionStore::open_async(dir.path().into())
                .await
                .unwrap();
            Arc::new(
                AgentRunner::new(agent.clone(), Arc::new(store)).with_restart_limit(restart_limit),
            )
        };
        let runner = make_runner().await;
        let (output, mut responses) = mpsc::unbounded_channel();
        let interface = Arc::new(TestTelegram(output, "telegram:test"));
        let mut gateway = GatewayRunner::new(runner.clone());
        gateway.interfaces.push(interface.clone());
        let mut input = IncomingMessage::new(interface.id(), "42", "hello");
        input.telegram_sender_id = Some(42);
        let conversation = input.session_id();
        gateway
            .handle_event(Event::Message(input), None, None)
            .await
            .unwrap();
        let outputs: Vec<_> = std::iter::from_fn(|| responses.try_recv().ok()).collect();
        let prompts = outputs
            .iter()
            .filter_map(|output| match output {
                Output::Prompt(text, buttons) => Some((text, buttons)),
                _ => None,
            })
            .collect::<Vec<_>>();
        let [(text, buttons)] = prompts.as_slice() else {
            panic!("expected one prompt: {outputs:?}");
        };
        assert!(text.contains(TELEGRAM_QUESTION_REPLY_EN));
        assert_eq!(buttons.len(), 2);
        assert!(buttons[0][0].data.len() <= 64);
        let (question_id, _) = callback_answer(&buttons[0][0].data).unwrap();
        assert!(
            outputs.iter().any(|output| matches!(output, Output::Reply(text) if text == "independent work completed")), "{outputs:?}"
        );
        drop(gateway);
        drop(runner);

        let runner = make_runner().await;
        let mut gateway = GatewayRunner::new(runner.clone());
        gateway.interfaces.push(interface.clone());
        gateway
            .recover_telegram_conversation(&runner, interface.clone(), conversation.clone())
            .await
            .unwrap();
        assert!(
            responses.try_recv().is_err(),
            "must not send a second prompt"
        );
        for (chat, sender, message_id, id, index) in [
            ("42", 7, "20", question_id, 0),
            ("43", 43, "20", question_id, 0),
            ("42", 42, "19", question_id, 0),
            ("42", 42, "20", uuid::Uuid::new_v4(), 0),
            ("42", 42, "20", question_id, 8),
        ] {
            let mut input = IncomingMessage::new(interface.id(), chat, "");
            input.telegram_sender_id = Some(sender);
            input.callback = Some(Box::new(SessionCallback {
                id: "query".into(),
                message_id: MessageId(message_id.into()),
                data: format!("aq:{}:{index}", id.simple()),
            }));
            gateway
                .handle_telegram_question_response(&input, false)
                .await
                .unwrap();
            let Output::Callback(text) = responses.try_recv().unwrap() else {
                panic!("expected a stale callback acknowledgment");
            };
            assert!(!text.is_empty());
        }
        let mut reply = IncomingMessage::new(interface.id(), "42", "not the answer");
        reply.telegram_sender_id = Some(42);
        reply.telegram_reply_to = Some(20);
        if use_button {
            reply.callback = Some(Box::new(SessionCallback {
                id: "query".into(),
                message_id: MessageId("20".into()),
                data: buttons[0][0].data.clone(),
            }));
        } else {
            reply.telegram_question_reply = Some("exact answer".into());
        }
        // Change the selected dialogue before answering; the continuation must use the
        // question's persisted binding, not the chat's current selection.
        let original = runner.load_session(conversation.clone()).await.unwrap();
        let selected = runner.new_session(&conversation).await.unwrap();
        let store = runner.sqlite_store().unwrap();
        if matches!(scenario, IdleAnswer::Fifo) {
            use crate::agent::inbox::{BusyMode, SubmissionRequest};
            let mut older = IncomingMessage::new(interface.id(), "42", "older input");
            older.telegram_sender_id = Some(42);
            runner
                .submit(SubmissionRequest::new(
                    &conversation,
                    older,
                    BusyMode::FollowUp,
                ))
                .await
                .unwrap();
        }
        let ownership = if matches!(scenario, IdleAnswer::Busy | IdleAnswer::Stop) {
            Some(
                store
                    .claim_execution(conversation.as_str(), original.id().as_str())
                    .await
                    .unwrap(),
            )
        } else {
            None
        };
        let (input, rx) = mpsc::channel(2);
        input.send(reply.clone()).await.unwrap();
        if matches!(scenario, IdleAnswer::Normal | IdleAnswer::Fifo) {
            input.send(reply).await.unwrap();
        }
        let release_lock = async {
            let mut outputs = Vec::new();
            if let Some(ownership) = ownership {
                let callback = responses.recv().await.unwrap();
                assert!(matches!(&callback, Output::Callback(text) if text.is_empty()));
                outputs.push(callback);
                // The old retry budget expired after about 500 ms.
                tokio::time::sleep(Duration::from_millis(750)).await;
                let queued = runner.next_input(&conversation).await.unwrap().unwrap();
                assert_eq!(queued.request_id, question_id.to_string());
                if matches!(scenario, IdleAnswer::Stop) {
                    input
                        .send(IncomingMessage::new(interface.id(), "42", "/stop"))
                        .await
                        .unwrap();
                    // The stop must be admitted while the other worker still owns execution.
                    while store.pending_controls().await.unwrap().is_empty() {
                        tokio::time::sleep(Duration::from_millis(10)).await;
                    }
                }
                drop(ownership);
                if matches!(scenario, IdleAnswer::Busy) {
                    // Keep the receiver open: neither an update nor channel closure may wake it.
                    outputs.push(responses.recv().await.unwrap());
                }
            }
            drop(input);
            outputs
        };
        let (result, mut outputs) = tokio::time::timeout(Duration::from_secs(5), async {
            tokio::join!(Box::pin(gateway.run_conversation(rx)), release_lock)
        })
        .await
        .unwrap();
        result.unwrap();
        outputs.extend(std::iter::from_fn(|| responses.try_recv().ok()));
        let replies: Vec<_> = outputs
            .iter()
            .filter_map(|output| match output {
                Output::Reply(text) => Some(text.as_str()),
                _ => None,
            })
            .collect();
        if matches!(scenario, IdleAnswer::Stop) {
            assert!(!replies.contains(&"resumed"), "{outputs:?}");
            assert!(
                runner
                    .submission_finished(&conversation, &question_id.to_string())
                    .await
                    .unwrap()
            );
            assert!(store.pending_controls().await.unwrap().is_empty());
            return;
        }
        let expected = if matches!(scenario, IdleAnswer::Fifo) {
            &["older reply", "resumed"][..]
        } else {
            &["resumed"]
        };
        assert_eq!(replies, expected, "{outputs:?}");
        let callbacks: Vec<_> = outputs
            .iter()
            .filter_map(|output| match output {
                Output::Callback(text) => Some(text.is_empty()),
                _ => None,
            })
            .collect();
        assert_eq!(
            callbacks,
            if matches!(scenario, IdleAnswer::Busy) {
                &[true][..]
            } else if use_button {
                &[true, false][..]
            } else {
                &[]
            },
            "{outputs:?}"
        );
        let active = runner.load_session(conversation.clone()).await.unwrap();
        assert_eq!(active.id(), selected.id());
        assert!(
            !active
                .messages()
                .iter()
                .any(|message| matches!(message, Message::Assistant(m) if m.content == "resumed"))
        );
        use crate::agent::session::SessionStore;
        let original = runner
            .sqlite_store()
            .unwrap()
            .load(original.id())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            original
                .messages()
                .iter()
                .filter(
                    |message| matches!(message, Message::Assistant(m) if m.content == "resumed")
                )
                .count(),
            1
        );
        assert!(
            runner
                .sqlite_store()
                .unwrap()
                .unfinished_runs()
                .await
                .unwrap()
                .is_empty()
        );
    }
}
