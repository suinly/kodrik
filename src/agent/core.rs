mod authorization;
mod execution;
mod generation;
mod routing;

use super::llm::charge::{self, Charge};
use super::run_state::{Checkpoint, RunPhase, ToolExecution};
use crate::agent::message::MessageVisibility;
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
};

use tokio::sync::mpsc;

use crate::agent::{
    AssistantMessage, ContextBuilder, UserMessage,
    llm::DynProvider,
    message::{Message, ToolResult},
    session::{Session, SessionId},
    tools::{
        TaskPlan, ToolRegistry,
        model_selection::{ModelTier, SelectModel, Selection},
    },
};

#[derive(Clone)]
pub struct Agent {
    llm: Arc<DynProvider>,
    model_routing: Option<ModelRouting>,
    smart_default: bool,
    tools: ToolRegistry,
    context: ContextBuilder,
    limits: Option<(usize, Option<usize>)>,
    compactor: Option<super::compact::Compactor>,
    compact_background_margin: u64,
    journal: Option<crate::audit::Journal>,
    sandbox: Option<Arc<super::sandbox::Sandbox>>,
    subagents: Option<Arc<super::subagents::Subagents>>,
    command_auditor: Option<Arc<super::system_one::SystemOne>>,
}

#[derive(Clone, Default)]
struct ModelRouting {
    smart: Option<Arc<DynProvider>>,
    deep: Option<Arc<DynProvider>>,
    vision: Option<Arc<DynProvider>>,
}

#[derive(Debug)]
pub enum AgentEvent {
    InputConsumed,
    SessionChanged {
        session_id: SessionId,
        previous_user_messages: usize,
        /// None for a newly created conversation; Some for an existing target.
        title: Option<String>,
    },
    TextDelta(String),
    ReasoningDelta(String),
    ToolCallStarted {
        index: u64,
        name: String,
    },
    ToolArgumentsDelta {
        index: u64,
        delta: String,
    },
    PlanUpdated(TaskPlan),
    Retrying(String),
    Compaction(String),
    CompactionProgress(super::CompactionProgress),
    Message(AssistantMessage),
    ContextTokens(Option<u64>),
    ToolStarted {
        call_id: String,
        name: String,
        arguments: serde_json::Value,
    },
    ToolOutput {
        call_id: String,
        output: super::tools::exec_command::LiveOutput,
    },
    ToolFinished {
        call_id: String,
        failed: bool,
        output: serde_json::Value,
    },
}

type ToolImagePayloads = Arc<Mutex<HashMap<String, Vec<super::Image>>>>;

tokio::task_local! {
    static LIVE_TOOL_IMAGES: ToolImagePayloads;
}

impl AgentEvent {
    pub(crate) fn update_preview(&self, preview: &mut String) -> bool {
        match self {
            Self::ReasoningDelta(text) => preview.push_str(text),
            Self::ToolCallStarted { index, name } => {
                *preview = format!("#{} {name} ", index.saturating_add(1))
            }
            Self::ToolArgumentsDelta { index, delta } => {
                let prefix = format!("#{} ", index.saturating_add(1));
                if !preview.starts_with(&prefix) {
                    *preview = prefix;
                }
                preview.push_str(delta);
            }
            _ => return false,
        }
        if preview.len() > 2048 {
            preview.drain(..preview.ceil_char_boundary(preview.len() - 2048));
        }
        true
    }

    /// Opt in to live tool images for one run without changing progress events for other consumers.
    pub(crate) async fn with_tool_images<F: std::future::Future>(
        images: ToolImagePayloads,
        run: F,
    ) -> F::Output {
        LIVE_TOOL_IMAGES.scope(images, run).await
    }
}

pub(crate) fn session_change_notice(
    language: crate::i18n::Language,
    title: Option<&str>,
) -> String {
    match title {
        Some(title) => format!(
            "{} «{title}»",
            language.pick("Switched to conversation", "Перешёл в диалог")
        ),
        None => language
            .pick("Created a new conversation.", "Создал новый диалог")
            .into(),
    }
}

#[derive(Debug)]
pub(super) struct GenerationSuperseded;

impl std::fmt::Display for GenerationSuperseded {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Generation superseded by new input")
    }
}

impl std::error::Error for GenerationSuperseded {}

impl Agent {
    pub(crate) fn model_identity(&self) -> String {
        self.default_provider().identity()
    }

    pub(crate) fn child_agent(&self) -> Self {
        let mut agent = self.clone();
        agent.subagents = None;
        agent.tools = self.tools.without(&[
            "spawn_agent",
            "send_message",
            "list_agents",
            "wait_agent",
            "stop_agent",
            "agent_profiles",
            "select_model",
            "context_read",
            "session_search",
            "memory",
            "companion",
            "messages",
            "telegram_reply",
            "telegram_results",
            "wakeups",
            "webhooks",
            "switch_session",
            "browser_context",
            "browser_snapshot",
            "browser_screenshot",
            "browser_click",
            "browser_fill",
            "browser_scroll",
            "browser_evaluate",
        ]);
        agent.limits = None;
        agent.compactor = None;
        agent
    }

    pub(super) fn child_tool_names(&self) -> Vec<String> {
        self.tools
            .available_names()
            .into_iter()
            .filter(|name| name != "mcp_search")
            .collect()
    }

    pub(super) fn child_skill_names(&self) -> anyhow::Result<Vec<String>> {
        self.context.child_skill_names()
    }

    pub(super) fn child_skills(&self, names: &[String]) -> anyhow::Result<String> {
        self.context.child_skills(names)
    }

    pub(crate) fn with_subagents(mut self, manager: Arc<super::subagents::Subagents>) -> Self {
        self.tools = super::tools::subagents::register(self.tools, manager.clone());
        self.subagents = Some(manager);
        self
    }

    pub(super) fn subagents(&self) -> Option<&Arc<super::subagents::Subagents>> {
        self.subagents.as_ref()
    }

    pub(super) fn llm(&self) -> &DynProvider {
        self.llm.as_ref()
    }

    pub fn new(llm: Arc<DynProvider>, tools: ToolRegistry, context: ContextBuilder) -> Self {
        Self {
            llm,
            model_routing: None,
            smart_default: false,
            tools,
            context,
            limits: None,
            compactor: None,
            compact_background_margin: 0,
            journal: None,
            sandbox: None,
            subagents: None,
            command_auditor: None,
        }
    }

    pub(crate) fn context_compaction_threshold(&self) -> Option<u64> {
        self.compactor
            .as_ref()
            .map(|c| c.threshold)
            .filter(|n| *n > 0)
    }

    pub(crate) fn with_compaction(mut self, llm: Arc<DynProvider>, threshold: u64) -> Self {
        self.compactor = Some(super::compact::Compactor { llm, threshold });
        self
    }

    pub(crate) fn with_background_compaction(mut self, margin: u64) -> Self {
        self.compact_background_margin = margin;
        self
    }

    pub(crate) fn with_limits(mut self, requests: usize, input_chars: usize) -> Self {
        self.limits = Some((requests, Some(input_chars)));
        self
    }

    pub(crate) fn with_sandbox(mut self, sandbox: Arc<super::sandbox::Sandbox>) -> Self {
        self.sandbox = Some(sandbox);
        self
    }

    pub(crate) fn with_journal(mut self, journal: crate::audit::Journal) -> Self {
        self.journal = Some(journal);
        self
    }

    pub(crate) fn with_command_auditor(mut self, auditor: super::system_one::SystemOne) -> Self {
        self.command_auditor = Some(Arc::new(auditor));
        self
    }

    pub(super) async fn prepare_input(
        &self,
        session: &mut Session,
        input: &mut UserMessage,
    ) -> anyhow::Result<()> {
        if let Some(sandbox) = &self.sandbox {
            let catalog = sandbox.prepare_input(input).await?;
            session.initialize_skills_catalog(catalog);
        }
        Ok(())
    }

    pub async fn run(
        &self,
        session: &mut Session,
        input: UserMessage,
        progress: Option<&mpsc::Sender<AgentEvent>>,
        incoming: Option<&mut mpsc::UnboundedReceiver<UserMessage>>,
    ) -> anyhow::Result<AssistantMessage> {
        self.run_inner(session, Some(input), progress, incoming, false, None)
            .await
    }

    pub(crate) async fn run_wakeup(
        &self,
        session: &mut Session,
        input: UserMessage,
    ) -> anyhow::Result<AssistantMessage> {
        self.run_inner(session, Some(input), None, None, true, None)
            .await
    }

    pub(crate) async fn run_durable(
        &self,
        session: &mut Session,
        input: UserMessage,
        progress: Option<&mpsc::Sender<AgentEvent>>,
        incoming: Option<&mut mpsc::UnboundedReceiver<UserMessage>>,
        checkpoint: Option<&mut Checkpoint>,
    ) -> anyhow::Result<AssistantMessage> {
        self.run_inner(session, Some(input), progress, incoming, false, checkpoint)
            .await
    }

    pub(super) fn isolated(&self) -> bool {
        self.sandbox.is_some()
    }

    pub(super) async fn resume_durable(
        &self,
        session: &mut Session,
        cp: &mut Checkpoint,
    ) -> anyhow::Result<AssistantMessage> {
        anyhow::ensure!(
            cp.record.isolated == Some(self.isolated()),
            "Execution permissions changed or legacy run has no isolation provenance"
        );
        anyhow::ensure!(
            !matches!(cp.record.phase, RunPhase::Parked { .. }),
            "Parked run requires explicit retry"
        );
        anyhow::ensure!(
            !matches!(cp.record.phase, RunPhase::AwaitingAnswer { .. }),
            "Run requires an explicit answer"
        );
        if let RunPhase::ExecutingTool { call_id, replay } = cp.record.phase.clone() {
            let execution = cp.interrupted_intent(&call_id).await?;
            anyhow::ensure!(
                execution.result.is_none()
                    && execution.replay == replay
                    && cp
                        .record
                        .pending_calls
                        .first()
                        .is_some_and(|call| call.call_id == call_id),
                "Inconsistent interrupted tool checkpoint"
            );
            if !agent_runtime::may_replay(replay == super::tools::ReplayPolicy::Safe, || {
                self.tools.replay_policy(&execution.call.name) == super::tools::ReplayPolicy::Safe
            }) {
                let output: super::message::ToolOutput = serde_json::json!({
                    "interrupted":true, "outcome":"unknown",
                    "error":"This action may have partially executed before the process stopped. Do not repeat it blindly. First verify the external state; ask the user for clarification if it cannot be verified."
                }).into();
                session.push(Message::ToolResult(ToolResult {
                    call_id,
                    content: output.clone(),
                }));
                cp.record.pending_calls.remove(0);
                let next = cp
                    .record
                    .pending_calls
                    .first()
                    .map_or(RunPhase::NeedModel, |call| RunPhase::NeedTool {
                        call_id: call.call_id.clone(),
                    });
                cp.save(
                    session,
                    next,
                    Some(ToolExecution {
                        result: Some(output),
                        ..execution
                    }),
                )
                .await?;
            }
        }
        if let RunPhase::NeedTool { call_id } | RunPhase::ExecutingTool { call_id, .. } =
            &cp.record.phase
        {
            anyhow::ensure!(
                cp.record
                    .pending_calls
                    .first()
                    .is_some_and(|c| &c.call_id == call_id),
                "Invalid pending tool order"
            );
        } else {
            anyhow::ensure!(
                cp.record.pending_calls.is_empty(),
                "Pending calls in non-tool phase"
            );
        }
        if cp.record.conversation_id.starts_with("companion:wakeup:")
            || cp.record.wakeup_history_start.is_some()
        {
            // Old wakeup checkpoints may still carry execution limits.
            cp.record.model_limit = None;
            cp.record.deadline_at = None;
        }
        self.run_inner(session, None, None, None, false, Some(cp))
            .await
    }

    async fn run_inner(
        &self,
        session: &mut Session,
        input: Option<UserMessage>,
        progress: Option<&mpsc::Sender<AgentEvent>>,
        incoming: Option<&mut mpsc::UnboundedReceiver<UserMessage>>,
        source_wakeup: bool,
        mut checkpoint: Option<&mut Checkpoint>,
    ) -> anyhow::Result<AssistantMessage> {
        if let Some(cp) = checkpoint.as_deref_mut() {
            cp.record.command_audit = self.command_auditor.is_some();
        }
        if input.is_some()
            && let Some(cp) = checkpoint.as_deref_mut()
        {
            cp.record.isolated = Some(self.isolated());
        }
        let id = session.id().as_str();
        let source_wakeup = source_wakeup
            || checkpoint
                .as_ref()
                .is_some_and(|cp| cp.record.wakeup_history_start.is_some());
        let trigger = if source_wakeup || id.starts_with("companion:wakeup:") {
            "wakeup"
        } else if id.starts_with("companion:proactive:") {
            "proactive"
        } else if id.starts_with("cli:once:") {
            "one_shot"
        } else {
            "message"
        };
        let mut context = crate::audit::Context::new(id, trigger);
        if let Some(cp) = checkpoint.as_ref() {
            context = context.with_run_id(&cp.record.id);
        }
        let span = crate::audit::Span::start(
            self.journal.as_ref(),
            &context,
            "run",
            None,
            "agent",
            serde_json::json!({}),
        )
        .await?;
        let deadline = checkpoint.as_ref().and_then(|cp| cp.record.deadline_at);
        let result = {
            let work = crate::audit::scope(
                context,
                // Audit and tool futures must not multiply across nested gateway callers.
                super::tools::telegram_reply::with_owner_reply_state(Box::pin(self.run_loop(
                    session,
                    input,
                    progress,
                    incoming,
                    source_wakeup,
                    checkpoint.as_deref_mut(),
                ))),
            );
            if let Some(deadline) = deadline {
                match (deadline - chrono::Utc::now()).to_std() {
                    Ok(left) => tokio::time::timeout(left, work).await.unwrap_or_else(|_| {
                        Err(anyhow::anyhow!(
                            "Wakeup execution deadline exceeded; tool outcomes may be unknown"
                        ))
                    }),
                    Err(_) => Err(anyhow::anyhow!("Wakeup execution deadline exceeded")),
                }
            } else {
                work.await
            }
        };
        span.finish(
            if result.is_ok() { "ok" } else { "failed" },
            serde_json::json!({"error": result.is_err()}),
        )
        .await?;
        if result.is_ok()
            && let Some(cp) = checkpoint
        {
            cp.hold_final_delivery().await?;
            if cp.record.wakeup_history_start.is_some() {
                cp.record.wakeup_answer = result.as_ref().ok().cloned();
            }
            cp.save(session, RunPhase::Completed, None).await?;
        }
        result
    }

    async fn run_loop(
        &self,
        session: &mut Session,
        input: Option<UserMessage>,
        progress: Option<&mpsc::Sender<AgentEvent>>,
        incoming: Option<&mut mpsc::UnboundedReceiver<UserMessage>>,
        source_wakeup: bool,
        mut checkpoint: Option<&mut Checkpoint>,
    ) -> anyhow::Result<AssistantMessage> {
        // Dropping this sender also stops children when the parent future is cancelled.
        let (_children, child_lifetime) = tokio::sync::watch::channel(false);
        let audit_context = crate::audit::Context::current_or(session.id().as_str(), "message");
        let input_browser_client = input
            .as_ref()
            .and_then(|input| input.browser_client_id.clone());
        if let Some(mut input) = input {
            self.prepare_input(session, &mut input).await?;
            self.context.initialize_session(session)?;
            if let Some(cp) = checkpoint.as_deref_mut() {
                cp.record.handoff_inputs.push(input.clone());
            }
            session.push(Message::User(input));
            if let Some(note) = super::associative_turn::note(session) {
                session.record_recall_note(note);
            }
        }
        let mut browser_client_id = checkpoint
            .as_ref()
            .and_then(|cp| cp.record.handoff_inputs.last())
            .and_then(|input| input.browser_client_id.clone());
        // Only this run's inputs authorize browser tools, never historical session messages.
        if checkpoint.is_none() {
            browser_client_id = input_browser_client;
        }
        let requests = 0;
        let turn_model = checkpoint.as_ref().and_then(|cp| cp.record.turn_model);
        let overflow_retry_used = checkpoint
            .as_ref()
            .is_some_and(|cp| cp.record.overflow_retry_used);
        let overflow_compaction_from = checkpoint
            .as_ref()
            .and_then(|cp| cp.record.overflow_compaction_from);

        let mut host = ClassicRun {
            instructions: None,
            agent: self,
            tool_history: Default::default(),
            session,
            progress,
            incoming,
            source_wakeup,
            checkpoint,
            child_lifetime,
            audit_context,
            browser_client_id,
            requests,
            consecutive_updates: 0,
            thread_ack: None,
            turn_model,
            overflow_retry_used,
            overflow_compaction_from,
        };
        agent_core::run(&mut host).await
    }
}

struct ClassicRun<'a> {
    instructions: Option<String>,
    tool_history: super::tools::ToolHistory,
    agent: &'a Agent,
    session: &'a mut Session,
    progress: Option<&'a mpsc::Sender<AgentEvent>>,
    incoming: Option<&'a mut mpsc::UnboundedReceiver<UserMessage>>,
    source_wakeup: bool,
    checkpoint: Option<&'a mut Checkpoint>,
    child_lifetime: tokio::sync::watch::Receiver<bool>,
    audit_context: crate::audit::Context,
    browser_client_id: Option<String>,
    requests: usize,
    consecutive_updates: u8,
    thread_ack: Option<(String, String)>,
    turn_model: Option<ModelTier>,
    overflow_retry_used: bool,
    overflow_compaction_from: Option<usize>,
}

#[derive(Default)]
struct ToolContext {
    registry: ToolRegistry,
    advertised: std::collections::BTreeMap<String, Arc<dyn super::tools::Tool>>,
    environment: Option<crate::remote::tools::EnvironmentScope>,
    verdicts: HashMap<String, String>,
    fixed_model: Option<String>,
    allow_model_selection: bool,
    audit_charge: Option<Charge>,
    spawn_charge: Option<Charge>,
}

impl agent_core::Host for ClassicRun<'_> {
    type Answer = AssistantMessage;
    type Call = super::message::ToolCall;
    type Context = ToolContext;

    fn generate(&mut self) -> impl Future<Output = anyhow::Result<agent_core::Turn<Self>>> + Send {
        self.generate_turn()
    }

    fn execute(
        &mut self,
        context: &ToolContext,
        call: Self::Call,
    ) -> impl Future<Output = anyhow::Result<()>> + Send {
        self.execute_call(context, call)
    }

    async fn finish(&mut self, answer: Self::Answer) -> anyhow::Result<Option<Self::Answer>> {
        let session = &mut *self.session;
        let progress = self.progress;
        let incoming = &self.incoming;
        let checkpoint = &mut self.checkpoint;
        let pending_input = incoming.as_ref().is_some_and(|rx| !rx.is_empty())
            || if let Some(cp) = checkpoint.as_ref() {
                // Once an answer is committed, leave a new Horizon turn for the queue.
                cp.pending_inputs().await?.first().is_some_and(|input| {
                    input.request.mode != super::inbox::BusyMode::HorizonBurst
                })
            } else {
                false
            };
        if pending_input {
            if let Some(tx) = progress {
                let _ = tx.send(AgentEvent::Message(answer)).await;
            }
            if let Some(cp) = checkpoint.as_deref_mut() {
                cp.save(session, RunPhase::NeedModel, None).await?;
            }
            return Ok(None);
        }
        Ok(Some(answer))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::{
        LlmContext,
        message::ToolCall,
        session::SessionId,
        tools::{Tool, UpdatePlanTool},
    };

    #[tokio::test]
    async fn thread_ack_finishes_once_only_on_success_without_new_input() {
        struct Thread(bool, Option<mpsc::UnboundedSender<UserMessage>>);
        #[async_trait::async_trait]
        impl Tool for Thread {
            fn name(&self) -> String {
                "create_thread".into()
            }
            fn description(&self) -> String {
                "Test dispatch".into()
            }
            fn parameters(&self) -> serde_json::Value {
                serde_json::json!({"type":"object"})
            }
            async fn execute(
                &self,
                _: serde_json::Value,
            ) -> anyhow::Result<agent_tools::ToolOutput> {
                anyhow::ensure!(self.0, "dispatch failed");
                if let Some(tx) = &self.1 {
                    tx.send(serde_json::from_value(
                        serde_json::json!({"content":"wait"}),
                    )?)?;
                }
                Ok(serde_json::json!({"thread_id":"t"}).into())
            }
        }
        struct Model(bool);
        #[async_trait::async_trait]
        impl crate::agent::llm::LlmProvider<crate::agent::llm::Kodrik> for Model {
            async fn generate(
                &self,
                context: &LlmContext<'_>,
                _: &[&dyn Tool],
                _: Option<&mpsc::Sender<AgentEvent>>,
            ) -> anyhow::Result<(Vec<Message>, Option<u64>)> {
                let mut messages = Vec::new();
                if context.messages.len() == 1 {
                    if self.0 {
                        messages.push(Message::Assistant(AssistantMessage {
                            phase: None,
                            content: "intent".into(),
                        }));
                    }
                    messages.push(Message::ToolCall(ToolCall {
                        name: "create_thread".into(),
                        call_id: "dispatch".into(),
                        arguments: serde_json::json!({"message":"fallback"}),
                    }));
                } else {
                    messages.push(Message::Assistant(AssistantMessage {
                        phase: None,
                        content: "follow-up".into(),
                    }));
                }
                Ok((messages, None))
            }
        }
        for (intent, success, steer, expected) in [
            (true, true, false, "intent"),
            (false, true, false, "fallback"),
            (true, false, false, "follow-up"),
            (true, true, true, "follow-up"),
        ] {
            let (tx, mut rx) = mpsc::unbounded_channel();
            let agent = Agent::new(
                Arc::new(Model(intent)),
                ToolRegistry::default().register(Arc::new(Thread(success, steer.then_some(tx)))),
                ContextBuilder::new("test"),
            );
            let mut session = Session::new(SessionId::new("dispatch"));
            let input = serde_json::from_value(serde_json::json!({"content":"start"})).unwrap();
            let answer = agent
                .run(&mut session, input, None, Some(&mut rx))
                .await
                .unwrap();
            assert_eq!(answer.content, expected);
            assert_eq!(
                session
                    .messages()
                    .iter()
                    .filter(|m| matches!(m, Message::Assistant(_)))
                    .count(),
                1
            );
        }
    }

    #[tokio::test]
    async fn advertised_tool_revoked_by_first_call_is_not_executed_again() {
        use std::sync::atomic::{AtomicBool, Ordering};
        struct Once(AtomicBool);
        #[async_trait::async_trait]
        impl Tool for Once {
            fn name(&self) -> String {
                "once".into()
            }
            fn description(&self) -> String {
                "One use".into()
            }
            fn parameters(&self) -> serde_json::Value {
                serde_json::json!({"type":"object"})
            }
            fn available(&self) -> bool {
                self.0.load(Ordering::SeqCst)
            }
            async fn execute(
                &self,
                _: serde_json::Value,
            ) -> anyhow::Result<agent_tools::ToolOutput> {
                assert!(self.0.swap(false, Ordering::SeqCst));
                Ok(serde_json::json!("used").into())
            }
        }
        struct Model;
        #[async_trait::async_trait]
        impl crate::agent::llm::LlmProvider<crate::agent::llm::Kodrik> for Model {
            async fn generate(
                &self,
                context: &LlmContext<'_>,
                tools: &[&dyn Tool],
                _: Option<&mpsc::Sender<AgentEvent>>,
            ) -> anyhow::Result<(Vec<Message>, Option<u64>)> {
                if context.messages.len() == 1 {
                    assert!(tools.iter().any(|t| t.name() == "once"));
                    let calls = ["first", "second"]
                        .into_iter()
                        .map(|id| {
                            Message::ToolCall(ToolCall {
                                call_id: id.into(),
                                name: "once".into(),
                                arguments: serde_json::json!({}),
                            })
                        })
                        .collect();
                    return Ok((calls, None));
                }
                assert!(!tools.iter().any(|t| t.name() == "once"));
                assert!(matches!(context.messages.as_ref(),
                    [.., Message::ToolResult(a), Message::ToolResult(b)]
                    if a.content.output == "used" && b.content.output["error"].is_string()
                ));
                Ok((
                    vec![Message::Assistant(AssistantMessage {
                        phase: None,
                        content: "done".into(),
                    })],
                    None,
                ))
            }
        }
        let agent = Agent::new(
            Arc::new(Model),
            ToolRegistry::default().register(Arc::new(Once(AtomicBool::new(true)))),
            ContextBuilder::new("test"),
        );
        let mut session = Session::new(SessionId::new("revoked"));
        let input = serde_json::from_value(serde_json::json!({"content":"start"})).unwrap();
        agent.run(&mut session, input, None, None).await.unwrap();
    }

    #[tokio::test]
    async fn standalone_phases_continue_without_tools() {
        struct Model;
        #[async_trait::async_trait]
        impl crate::agent::llm::LlmProvider<crate::agent::llm::Kodrik> for Model {
            async fn generate(
                &self,
                context: &LlmContext<'_>,
                _: &[&dyn Tool],
                _: Option<&mpsc::Sender<AgentEvent>>,
            ) -> anyhow::Result<(Vec<Message>, Option<u64>)> {
                let phase =
                    ["commentary", "partial_answer", "final_answer"][context.messages.len() - 1];
                let message = serde_json::from_value(
                    serde_json::json!({"Assistant":{"phase":phase,"content":phase}}),
                )?;
                Ok((vec![message], None))
            }
        }
        let agent = Agent::new(
            Arc::new(Model),
            ToolRegistry::default(),
            ContextBuilder::new("test"),
        );
        let (tx, mut rx) = mpsc::channel(32);
        let mut session = Session::new(SessionId::new("cli:phases"));
        let input = serde_json::from_value(serde_json::json!({"content":"start"})).unwrap();
        let answer = agent
            .run(&mut session, input, Some(&tx), None)
            .await
            .unwrap();
        assert_eq!(answer.content, "final_answer");
        let mut comments = vec![];
        while let Ok(event) = rx.try_recv() {
            if let AgentEvent::Message(m) = event {
                comments.push(m.content);
            }
        }
        assert_eq!(comments, ["commentary", "partial_answer"]);
    }

    #[tokio::test]
    async fn progress_call_remains_in_history_without_transient_notes() {
        struct Model;
        #[async_trait::async_trait]
        impl crate::agent::llm::LlmProvider<crate::agent::llm::Kodrik> for Model {
            async fn generate(
                &self,
                context: &LlmContext<'_>,
                _: &[&dyn Tool],
                _: Option<&mpsc::Sender<AgentEvent>>,
            ) -> anyhow::Result<(Vec<Message>, Option<u64>)> {
                let round = context
                    .messages
                    .iter()
                    .filter(|m| matches!(m, Message::ToolResult(_)))
                    .count();
                let reminded = context
                    .turn_clocks
                    .iter()
                    .any(|(_, note)| note.starts_with("[Progress reminder]"));
                assert!(!reminded);
                let text = |s: &str| {
                    Message::Assistant(AssistantMessage {
                        phase: None,
                        content: s.into(),
                    })
                };
                if round >= 4 {
                    assert!(
                        matches!(context.messages.as_ref(), [.., Message::ToolCall(c), Message::ToolResult(r)] if c.name == "report_progress" && c.call_id == r.call_id && r.content.output == "Progress recorded")
                    );
                    return Ok((vec![text("done")], None));
                }
                let mut messages = vec![];
                if round == 3 {
                    messages.push(Message::ToolCall(ToolCall {
                        call_id: "progress".into(),
                        name: "report_progress".into(),
                        arguments: serde_json::json!({"text":"Checking the fix."}),
                    }));
                    return Ok((messages, None));
                }
                messages.push(Message::ToolCall(ToolCall {
                    call_id: round.to_string(),
                    name: "update_plan".into(),
                    arguments: serde_json::json!({"plan":[{"step":"Test","status":"in_progress"}]}),
                }));
                Ok((messages, None))
            }
        }
        let agent = Agent::new(
            Arc::new(Model),
            ToolRegistry::default().register(Arc::new(UpdatePlanTool)),
            ContextBuilder::bundled(),
        );
        let (tx, mut rx) = mpsc::channel(64);
        let mut session = Session::new(SessionId::new("cli:progress"));
        let input = serde_json::from_value(serde_json::json!({"content":"start"})).unwrap();
        agent
            .run(&mut session, input, Some(&tx), None)
            .await
            .unwrap();
        let mut comments = vec![];
        while let Ok(event) = rx.try_recv() {
            if let AgentEvent::Message(m) = event {
                assert!(m.is_intermediate());
                comments.push(m.content);
            }
        }
        assert_eq!(comments, ["Checking the fix."]);
        assert!(
            !serde_json::to_string(&session)
                .unwrap()
                .contains("[Progress reminder]")
        );
    }

    #[tokio::test]
    async fn mixed_reply_feeds_failed_and_successful_calls_back_in_order() {
        struct Model;
        #[async_trait::async_trait]
        impl crate::agent::llm::LlmProvider<crate::agent::llm::Kodrik> for Model {
            async fn generate(
                &self,
                context: &LlmContext<'_>,
                _: &[&dyn Tool],
                _: Option<&mpsc::Sender<AgentEvent>>,
            ) -> anyhow::Result<(Vec<Message>, Option<u64>)> {
                let text = |s: &str| {
                    Message::Assistant(AssistantMessage {
                        phase: None,
                        content: s.into(),
                    })
                };
                if context.messages.len() == 1 {
                    let call = |id: &str, arguments| {
                        Message::ToolCall(ToolCall {
                            call_id: id.into(),
                            name: "update_plan".into(),
                            arguments,
                        })
                    };
                    return Ok((
                        vec![
                            text("working"),
                            call("a", serde_json::json!({})),
                            call(
                                "b",
                                serde_json::json!({"plan":[{"step":"Test","status":"completed"}]}),
                            ),
                        ],
                        None,
                    ));
                }
                assert!(matches!(context.messages.as_ref(),
                    [.., Message::ToolResult(a), Message::ToolResult(b)]
                    if a.call_id == "a" && a.content.output["error"].is_string()
                        && b.call_id == "b" && b.content.output == "Plan updated"
                ));
                Ok((vec![text("done")], None))
            }
        }
        let agent = Agent::new(
            Arc::new(Model),
            ToolRegistry::default().register(Arc::new(UpdatePlanTool)),
            ContextBuilder::new("test"),
        );
        let (tx, mut rx) = mpsc::channel(16);
        let mut session = Session::new(SessionId::new("mixed"));
        let input = serde_json::from_value(serde_json::json!({"content":"start"})).unwrap();
        let answer = agent
            .run(&mut session, input, Some(&tx), None)
            .await
            .unwrap();
        assert_eq!(answer.content, "done");
        let mut events = Vec::new();
        while let Ok(event) = rx.try_recv() {
            match event {
                AgentEvent::Message(m) => events.push(m.content),
                AgentEvent::ToolStarted { call_id, .. } => events.push(call_id),
                AgentEvent::ToolFinished {
                    call_id, failed, ..
                } => events.push(format!("{call_id}:{failed}")),
                _ => {}
            }
        }
        assert_eq!(events, ["working", "a", "a:true", "b", "b:false"]);
    }

    #[tokio::test]
    async fn browser_tools_follow_current_input_not_conversation_history() {
        struct BrowserModel;
        #[async_trait::async_trait]
        impl crate::agent::llm::LlmProvider<crate::agent::llm::Kodrik> for BrowserModel {
            async fn generate(
                &self,
                context: &LlmContext<'_>,
                tools: &[&dyn Tool],
                _: Option<&mpsc::Sender<AgentEvent>>,
            ) -> anyhow::Result<(Vec<Message>, Option<u64>)> {
                let current = context
                    .messages
                    .iter()
                    .rev()
                    .find_map(|m| match m {
                        Message::User(input) => Some(input),
                        _ => None,
                    })
                    .unwrap();
                for name in super::super::tools::browser_context::BROWSER_TOOLS {
                    assert_eq!(
                        tools.iter().any(|tool| tool.name() == *name),
                        current.browser_client_id.is_some(),
                        "{name}"
                    );
                }
                assert_eq!(
                    context.instructions.contains("## Connected browser tab"),
                    current.browser_client_id.is_some(),
                    "Browser guidance must follow current request availability, not history"
                );
                Ok((
                    vec![Message::Assistant(AssistantMessage {
                        phase: None,
                        content: "ok".into(),
                    })],
                    None,
                ))
            }
        }
        let directory = std::path::PathBuf::from("unused");
        let mut registry = ToolRegistry::default().register(Arc::new(
            super::super::tools::browser_context::BrowserContextTool {
                directory: directory.clone(),
            },
        ));
        for action in [
            "snapshot",
            "screenshot",
            "click",
            "fill",
            "scroll",
            "evaluate",
        ] {
            registry = registry.register(Arc::new(
                super::super::tools::browser_automation::BrowserAutomationTool {
                    directory: directory.clone(),
                    action,
                },
            ));
        }
        let agent = Agent::new(
            Arc::new(BrowserModel),
            registry,
            ContextBuilder::new("rules"),
        );
        let mut session = Session::new(SessionId::new("browser-gating"));
        for durable in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let store = super::super::session::SqliteSessionStore::open(dir.path().into()).unwrap();
            for client in [Some("panel".into()), None, Some("panel".into()), None] {
                let mut checkpoint = Checkpoint::new(&store, session.id(), &session);
                let input = UserMessage {
                    content: "message".into(),
                    browser_client_id: client,
                    browser_context: None,
                    images: vec![],
                    files: vec![],
                };
                agent
                    .run_durable(
                        &mut session,
                        input,
                        None,
                        None,
                        durable.then_some(&mut checkpoint),
                    )
                    .await
                    .unwrap();
            }
            let (tx, mut rx) = mpsc::unbounded_channel();
            tx.send(UserMessage {
                content: "ordinary steering".into(),
                browser_client_id: None,
                browser_context: None,
                images: vec![],
                files: vec![],
            })
            .unwrap();
            let input = UserMessage {
                content: "browser initial".into(),
                browser_client_id: Some("panel".into()),
                browser_context: None,
                images: vec![],
                files: vec![],
            };
            let mut checkpoint = Checkpoint::new(&store, session.id(), &session);
            agent
                .run_durable(
                    &mut session,
                    input,
                    None,
                    Some(&mut rx),
                    durable.then_some(&mut checkpoint),
                )
                .await
                .unwrap();
        }
    }

    struct AnswerSteeringModel {
        contexts: mpsc::UnboundedSender<Vec<Message>>,
        release: Arc<tokio::sync::Notify>,
    }

    #[async_trait::async_trait]
    impl crate::agent::llm::LlmProvider<crate::agent::llm::Kodrik> for AnswerSteeringModel {
        async fn generate(
            &self,
            context: &LlmContext<'_>,
            _: &[&dyn Tool],
            progress: Option<&mpsc::Sender<AgentEvent>>,
        ) -> anyhow::Result<(Vec<Message>, Option<u64>)> {
            let first = context.messages.len() == 1;
            if first {
                if let Some(progress) = progress {
                    progress
                        .send(AgentEvent::TextDelta("answer".into()))
                        .await
                        .unwrap();
                }
            }
            self.contexts.send(context.messages.to_vec()).unwrap();
            if first {
                self.release.notified().await;
            }
            Ok((
                vec![Message::Assistant(AssistantMessage {
                    phase: None,
                    content: if first {
                        "answer completed"
                    } else {
                        "followup completed"
                    }
                    .into(),
                })],
                Some(7),
            ))
        }
    }

    #[tokio::test]
    async fn steering_waits_for_answer_before_processing_followup() {
        use crate::agent::{
            inbox::{BusyMode, SubmissionRequest},
            session::SqliteSessionStore,
        };
        use crate::gateway::{IncomingMessage, InterfaceId};
        for durable in [false, true] {
            for with_progress in [false, true] {
                tokio::time::timeout(std::time::Duration::from_secs(5), async {
                    let dir = tempfile::tempdir().unwrap();
                    let store = SqliteSessionStore::open_async(dir.path().into()).await.unwrap();
                    let mut session = Session::new(SessionId::new("test:answer-steer"));
                    let id = session.id().clone();
                    let mut checkpoint = durable.then(|| Checkpoint::new(&store, &id, &session));
                    if let Some(cp) = &mut checkpoint { cp.record.isolated = Some(false); }
                    let (contexts, mut seen) = mpsc::unbounded_channel();
                    let release = Arc::new(tokio::sync::Notify::new());
                    let agent = Agent::new(Arc::new(AnswerSteeringModel {
                        contexts, release: release.clone(),
                    }), ToolRegistry::default(), ContextBuilder::new("test"));
                    let (input_tx, mut input_rx) = mpsc::unbounded_channel();
                    let (progress, mut events) = mpsc::channel(100);
                    let task = tokio::spawn(async move {
                        let result = agent.run_durable(&mut session, UserMessage {
                            content: "initial".into(), browser_client_id: None, browser_context: None, files: vec![], images: vec![]
                        }, with_progress.then_some(&progress), Some(&mut input_rx), checkpoint.as_mut()).await;
                        (result, session)
                    });
                    seen.recv().await.unwrap();
                    if durable {
                        store.submit(SubmissionRequest::new(&id,
                            IncomingMessage::new(InterfaceId("test".into()), "chat", "followup"),
                            BusyMode::Steer)).await.unwrap();
                    } else {
                        input_tx.send(UserMessage { content: "followup".into(), browser_client_id: None, browser_context: None, files: vec![], images: vec![] }).unwrap();
                    }
                    assert!(tokio::time::timeout(std::time::Duration::from_millis(250), seen.recv()).await.is_err(),
                        "steering must not cancel an answer already streaming");
                    release.notify_one();
                    let context = seen.recv().await.unwrap();
                    assert_eq!(context.len(), 3);
                    assert!(matches!(&context[1], Message::Assistant(a) if a.content == "answer completed"));
                    assert!(matches!(&context[2], Message::User(u) if u.content == "followup"));
                    let (result, session) = task.await.unwrap();
                    assert_eq!(result.unwrap().content, "followup completed");
                    assert_eq!(session.messages().len(), 4);
                    if with_progress {
                        let mut delivered = false;
                        while let Ok(event) = events.try_recv() {
                            if matches!(event, AgentEvent::Message(a) if a.content == "answer completed") {
                                delivered = true;
                            }
                        }
                        assert!(delivered, "completed answer must be delivered before the followup");
                    }
                }).await.unwrap();
            }
        }
    }

    struct SteeringModel {
        contexts: mpsc::UnboundedSender<Vec<Message>>,
        cancelled: mpsc::UnboundedSender<()>,
    }

    struct PendingGeneration(mpsc::UnboundedSender<()>);

    impl Drop for PendingGeneration {
        fn drop(&mut self) {
            let _ = self.0.send(());
        }
    }

    #[async_trait::async_trait]
    impl crate::agent::llm::LlmProvider<crate::agent::llm::Kodrik> for SteeringModel {
        async fn generate(
            &self,
            context: &LlmContext<'_>,
            _: &[&dyn Tool],
            _progress: Option<&mpsc::Sender<AgentEvent>>,
        ) -> anyhow::Result<(Vec<Message>, Option<u64>)> {
            self.contexts.send(context.messages.to_vec()).unwrap();
            if !matches!(context.messages.last(), Some(Message::User(u)) if u.content == "last correction")
            {
                let _pending = PendingGeneration(self.cancelled.clone());
                std::future::pending::<()>().await;
            }
            Ok((
                vec![Message::Assistant(AssistantMessage {
                    phase: None,
                    content: "final".into(),
                })],
                Some(7),
            ))
        }
    }

    async fn assert_steering_restarts(durable: bool) {
        use crate::agent::{
            inbox::{BusyMode, SubmissionRequest},
            session::SqliteSessionStore,
        };
        use crate::gateway::{IncomingMessage, InterfaceId};

        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            let dir = tempfile::tempdir().unwrap();
            let store = SqliteSessionStore::open_async(dir.path().into())
                .await
                .unwrap();
            let session = Session::new(SessionId::new("test:steer"));
            let id = session.id().clone();
            let mut checkpoint = durable.then(|| Checkpoint::new(&store, &id, &session));
            if let Some(cp) = &mut checkpoint {
                cp.record.isolated = Some(false);
            }
            let (contexts, mut seen) = mpsc::unbounded_channel();
            let (cancelled, mut cancellations) = mpsc::unbounded_channel();
            let agent = Agent::new(
                Arc::new(SteeringModel {
                    contexts,
                    cancelled,
                }),
                ToolRegistry::default(),
                ContextBuilder::new("test"),
            );
            let (input_tx, mut input_rx) = mpsc::unbounded_channel();
            let (progress, mut events) = mpsc::channel(100);
            let task = tokio::spawn(async move {
                let mut session = session;
                let result = agent
                    .run_durable(
                        &mut session,
                        UserMessage {
                            browser_client_id: None,
                            browser_context: None,
                            content: "initial".into(),
                            files: vec![],
                            images: vec![],
                        },
                        Some(&progress),
                        Some(&mut input_rx),
                        checkpoint.as_mut(),
                    )
                    .await;
                (result, session, checkpoint)
            });
            seen.recv().await.unwrap();
            let file = crate::agent::FileAttachment::save(
                &dir.path().join("files"),
                "note.txt",
                None,
                b"correction attachment",
            )
            .unwrap();
            for text in ["first correction", "last correction"] {
                if durable {
                    let mut message =
                        IncomingMessage::new(InterfaceId("test".into()), "steer", text);
                    message.files.push(file.clone());
                    store
                        .submit(SubmissionRequest::new(&id, message, BusyMode::Steer))
                        .await
                        .unwrap();
                } else {
                    input_tx
                        .send(UserMessage {
                            browser_client_id: None,
                            browser_context: None,
                            content: text.into(),
                            files: vec![file.clone()],
                            images: vec![],
                        })
                        .unwrap();
                }
                let context = tokio::time::timeout(std::time::Duration::from_secs(1), seen.recv())
                    .await
                    .expect("new input must restart the pending model request")
                    .unwrap();
                assert!(!context.iter().any(|m| matches!(m, Message::Assistant(_))));
                let inputs: Vec<_> = context
                    .iter()
                    .filter_map(|m| {
                        if let Message::User(u) = m {
                            Some(u.content.as_str())
                        } else {
                            None
                        }
                    })
                    .collect();
                assert_eq!(
                    inputs,
                    if text == "first correction" {
                        vec!["initial", "first correction"]
                    } else {
                        vec!["initial", "first correction", "last correction"]
                    }
                );
                cancellations
                    .recv()
                    .await
                    .expect("superseded model future must be dropped");
            }
            let (result, session, checkpoint) = task.await.unwrap();
            assert_eq!(result.unwrap().content, "final");
            assert_eq!(session.messages().len(), 4);
            for message in &session.messages()[1..3] {
                let Message::User(user) = message else {
                    panic!("correction lost")
                };
                assert_eq!(user.files[0].path, file.path);
            }
            assert_eq!(session.input_tokens, Some(7));
            let mut consumed = 0;
            while let Ok(event) = events.try_recv() {
                if matches!(event, AgentEvent::InputConsumed) {
                    consumed += 1;
                }
            }
            assert_eq!(consumed, 2);
            if let Some(cp) = checkpoint {
                let view = store.run_view(&cp.record.id).await.unwrap();
                assert!(
                    view.live.interrupted.is_none(),
                    "superseded draft must be deleted"
                );
                assert!(view.live.current.as_ref().is_none_or(|p| p.text.is_empty()));
                assert_eq!(view.session.messages().len(), 4);
                assert_eq!(cp.record.model_attempts, 3);
            }
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn steering_restarts_in_memory_before_answer() {
        assert_steering_restarts(false).await;
    }

    #[tokio::test]
    async fn steering_restarts_durable_before_answer() {
        assert_steering_restarts(true).await;
    }

    #[tokio::test]
    async fn steering_restarts_preserves_input_when_stopped_during_live_cleanup() {
        use crate::{
            agent::{AgentRunner, session::SqliteSessionStore},
            gateway::{IncomingMessage, InterfaceId},
        };
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            let directory = tempfile::tempdir().unwrap();
            let store = Arc::new(SqliteSessionStore::open_async(directory.path().into()).await.unwrap());
            let (contexts, mut seen) = mpsc::unbounded_channel();
            let (cancelled, mut cancellations) = mpsc::unbounded_channel();
            let runner = Arc::new(AgentRunner::new(Arc::new(Agent::new(Arc::new(SteeringModel { contexts, cancelled }), ToolRegistry::default(), ContextBuilder::new("test"))), store.clone()));
            let (input_tx, mut input_rx) = mpsc::unbounded_channel();
            let (stop, stopped) = tokio::sync::oneshot::channel();
            let worker = runner.clone();
            let task = tokio::spawn(async move {
                worker.run_with_cancel(SessionId::new("test:stop"), IncomingMessage::new(InterfaceId("test".into()), "stop", "initial"), None, Some(stopped), Some(&mut input_rx)).await
            });
            seen.recv().await.unwrap();
            let locked = Arc::new(tokio::sync::Notify::new());
            let acquired = locked.clone();
            let (release, released) = std::sync::mpsc::channel::<()>();
            let database = tokio::spawn(async move {
                store.with_connection(move |_| { acquired.notify_one(); let _ = released.recv(); Ok(()) }).await
            });
            locked.notified().await;
            input_tx.send(UserMessage { browser_client_id: None, browser_context: None, content: "accepted correction".into(), files: vec![], images: vec![] }).unwrap();
            cancellations.recv().await.unwrap();
            stop.send(()).unwrap();
            release.send(()).unwrap();
            database.await.unwrap().unwrap();
            assert_eq!(task.await.unwrap().unwrap_err().to_string(), "Stopped by user");
            let session = runner.load_session(SessionId::new("test:stop")).await.unwrap();
            assert_eq!(session.messages().len(), 2, "accepted input must survive cancellation during cleanup");
            assert!(matches!(&session.messages()[1], Message::User(u) if u.content == "accepted correction"));
        }).await.unwrap();
    }

    struct OverflowModel {
        calls: std::sync::atomic::AtomicUsize,
        summaries: std::sync::atomic::AtomicUsize,
        always: bool,
    }
    #[async_trait::async_trait]
    impl crate::agent::llm::LlmProvider<crate::agent::llm::Kodrik> for OverflowModel {
        async fn generate(
            &self,
            context: &LlmContext<'_>,
            _: &[&dyn Tool],
            _: Option<&mpsc::Sender<AgentEvent>>,
        ) -> anyhow::Result<(Vec<Message>, Option<u64>)> {
            use std::sync::atomic::Ordering::SeqCst;
            if context
                .instructions
                .starts_with("You are a conversation summarizer")
            {
                self.summaries.fetch_add(1, SeqCst);
                return Ok((
                    vec![Message::Assistant(AssistantMessage {
                        phase: None,
                        content: "summary".into(),
                    })],
                    Some(42),
                ));
            }
            let n = self.calls.fetch_add(1, SeqCst);
            if n == 0 || self.always {
                return Err(super::super::llm::ContextOverflow.into());
            }
            assert!(
                matches!(&context.messages[0], Message::Assistant(m) if m.content.contains("summary"))
            );
            Ok((
                vec![Message::Assistant(AssistantMessage {
                    phase: None,
                    content: "done".into(),
                })],
                Some(7),
            ))
        }
    }
    #[tokio::test]
    async fn overflow_compacts_once_then_retries_once() {
        use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
        for always in [false, true] {
            let model = Arc::new(OverflowModel {
                calls: AtomicUsize::new(0),
                summaries: AtomicUsize::new(0),
                always,
            });
            let agent = Agent::new(
                model.clone(),
                ToolRegistry::default(),
                ContextBuilder::new("rules"),
            )
            .with_compaction(model.clone(), 80000);
            let mut session = Session::new(SessionId::new("cli:overflow"));
            session.push(Message::User(UserMessage {
                browser_client_id: None,
                browser_context: None,
                content: "old ".repeat(1000),
                images: vec![],
                files: vec![],
            }));
            let result = agent
                .run(
                    &mut session,
                    UserMessage {
                        browser_client_id: None,
                        browser_context: None,
                        content: "next".into(),
                        images: vec![],
                        files: vec![],
                    },
                    None,
                    None,
                )
                .await;
            assert_eq!(result.is_ok(), !always, "{result:?}");
            assert_eq!(model.calls.load(SeqCst), 2);
            assert_eq!(model.summaries.load(SeqCst), 1);
            assert!(session.compaction().is_some());
            assert_eq!(session.messages().len(), if always { 2 } else { 3 });
            if !always {
                assert_eq!(session.input_tokens, Some(7));
            }
        }
    }

    fn overflow_history() -> Session {
        let mut session = Session::new(SessionId::new("cli:overflow"));
        session.push(Message::User(UserMessage {
            browser_client_id: None,
            browser_context: None,
            content: "old ".repeat(1000),
            images: vec![],
            files: vec![],
        }));
        session.push(Message::User(UserMessage {
            browser_client_id: None,
            browser_context: None,
            content: "next".into(),
            images: vec![],
            files: vec![],
        }));
        session
    }

    #[tokio::test]
    async fn overflow_respects_limits_and_attempts_oversized_groups() {
        use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
        for mode in ["disabled", "bounded", "single", "oversized"] {
            let model = Arc::new(OverflowModel {
                calls: AtomicUsize::new(0),
                summaries: AtomicUsize::new(0),
                always: true,
            });
            let mut agent = Agent::new(
                model.clone(),
                ToolRegistry::default(),
                ContextBuilder::new("rules"),
            )
            .with_compaction(model.clone(), if mode == "disabled" { 0 } else { 80000 });
            if mode == "bounded" {
                agent = agent.with_limits(10, 100000);
            }
            let mut session = if mode == "single" {
                Session::new(SessionId::new("single"))
            } else {
                overflow_history()
            };
            if mode == "oversized" {
                session = Session::new(SessionId::new("oversized"));
                session.push(Message::User(UserMessage {
                    browser_client_id: None,
                    browser_context: None,
                    content: "x".repeat(125000),
                    images: vec![],
                    files: vec![],
                }));
            }
            let input = UserMessage {
                browser_client_id: None,
                browser_context: None,
                content: "latest".into(),
                images: vec![],
                files: vec![],
            };
            let result = agent.run(&mut session, input, None, None).await;
            assert!(result.is_err(), "{mode}");
            let summarized = mode == "oversized";
            assert_eq!(
                model.calls.load(SeqCst),
                if summarized { 2 } else { 1 },
                "{mode}"
            );
            assert_eq!(
                model.summaries.load(SeqCst),
                usize::from(summarized),
                "{mode}"
            );
            assert_eq!(session.compaction().is_some(), summarized, "{mode}");
        }
    }

    #[tokio::test]
    async fn model_routing_does_not_treat_unconfigured_roles_as_provider_ids() {
        struct Model;
        #[async_trait::async_trait]
        impl crate::agent::llm::LlmProvider<crate::agent::llm::Kodrik> for Model {
            fn with_model(&self, _: &str) -> anyhow::Result<Arc<DynProvider>> {
                Ok(Arc::new(Self))
            }

            async fn generate(
                &self,
                _: &LlmContext<'_>,
                _: &[&dyn Tool],
                _: Option<&mpsc::Sender<AgentEvent>>,
            ) -> anyhow::Result<(Vec<Message>, Option<u64>)> {
                unreachable!()
            }
        }
        let agent = Agent::new(
            Arc::new(Model),
            ToolRegistry::default(),
            ContextBuilder::new("rules"),
        );
        for agent in [agent.clone(), agent.with_model_routing(None)] {
            assert!(!agent.tools.contains("select_model"));
            for role in ["smart", "deep", "vision"] {
                assert!(agent.provider_for(Some(role)).is_err(), "{role}");
            }
            assert!(agent.provider_for(Some("provider/custom")).is_ok());
        }
    }

    #[tokio::test]
    async fn agent_escalation_applies_only_in_auto_and_resets_next_turn() {
        struct Model(&'static str);
        #[async_trait::async_trait]
        impl crate::agent::llm::LlmProvider<crate::agent::llm::Kodrik> for Model {
            async fn generate(
                &self,
                context: &LlmContext<'_>,
                _: &[&dyn Tool],
                _: Option<&mpsc::Sender<AgentEvent>>,
            ) -> anyhow::Result<(Vec<Message>, Option<u64>)> {
                let message = match context.messages.last() {
                    Some(Message::User(user)) if user.content.starts_with("switch:") => {
                        Message::ToolCall(ToolCall {
                            call_id: format!("escalate-{}", context.messages.len()),
                            name: "select_model".into(),
                            arguments: serde_json::json!({"model":&user.content[7..]}),
                        })
                    }
                    _ => Message::Assistant(AssistantMessage {
                        phase: None,
                        content: self.0.into(),
                    }),
                };
                Ok((vec![message], None))
            }
        }
        let agent = Agent::new(
            Arc::new(Model("fast")),
            ToolRegistry::default(),
            ContextBuilder::new("rules"),
        )
        .with_model_routing(Some(Arc::new(Model("smart"))))
        .with_additional_model_roles(
            Some(Arc::new(Model("deep"))),
            Some(Arc::new(Model("vision"))),
        );
        let mut session = Session::new(SessionId::new("route"));
        for (smart_default, mode, text, expected) in [
            (false, None, "switch:smart", "smart"),
            (false, None, "simple", "fast"),
            (true, None, "simple", "smart"),
            (true, None, "switch:deep", "deep"),
            (true, None, "switch:vision", "vision"),
            (true, None, "switch:fast", "fast"),
            (true, None, "simple", "smart"),
            (true, Some("fast"), "switch:deep", "fast"),
            (true, Some("smart"), "simple", "smart"),
            (true, Some("deep"), "switch:vision", "deep"),
            (true, Some("vision"), "switch:deep", "vision"),
        ] {
            let agent = agent.clone().with_smart_default(smart_default);
            session.set_model_override(mode.map(str::to_owned));
            let input = UserMessage {
                content: text.into(),
                browser_client_id: None,
                browser_context: None,
                files: vec![],
                images: vec![],
            };
            let answer = agent
                .run_inner(&mut session, Some(input), None, None, false, None)
                .await
                .unwrap();
            assert_eq!(answer.content, expected, "{mode:?}, {text}");
        }

        let agent = agent
            .with_smart_default(true)
            .with_model_routing(None)
            .with_additional_model_roles(None, Some(Arc::new(Model("vision"))));
        let tools = agent.tools.for_model(&[]).unwrap();
        let tool = tools
            .iter()
            .find(|tool| tool.name() == "select_model")
            .unwrap();
        assert_eq!(
            tool.parameters()["properties"]["model"]["enum"],
            serde_json::json!(["fast", "vision"])
        );
        session.set_model_override(None);
        let answer = agent
            .run_inner(
                &mut session,
                Some(UserMessage {
                    content: "switch:deep".into(),
                    browser_client_id: None,
                    browser_context: None,
                    files: vec![],
                    images: vec![],
                }),
                None,
                None,
                false,
                None,
            )
            .await
            .unwrap();
        assert_eq!(answer.content, "fast");
        assert!(session.messages().iter().any(|message| {
            matches!(message, Message::ToolResult(result)
                if result.content.output["error"] == "Model role deep is not configured")
        }));
    }

    #[tokio::test]
    async fn live_model_selection_applies_to_next_request_in_same_run() {
        use tokio::sync::Notify;

        struct Model {
            name: String,
            started: Arc<Notify>,
            release: Arc<Notify>,
        }

        #[async_trait::async_trait]
        impl crate::agent::llm::LlmProvider<crate::agent::llm::Kodrik> for Model {
            fn with_model(&self, model: &str) -> anyhow::Result<Arc<DynProvider>> {
                Ok(Arc::new(Self {
                    name: model.into(),
                    started: self.started.clone(),
                    release: self.release.clone(),
                }))
            }

            async fn generate(
                &self,
                context: &LlmContext<'_>,
                _: &[&dyn Tool],
                _: Option<&mpsc::Sender<AgentEvent>>,
            ) -> anyhow::Result<(Vec<Message>, Option<u64>)> {
                if context
                    .messages
                    .iter()
                    .any(|m| matches!(m, Message::ToolResult(_)))
                {
                    return Ok((
                        vec![Message::Assistant(AssistantMessage {
                            phase: None,
                            content: self.name.clone(),
                        })],
                        None,
                    ));
                }
                assert_eq!(self.name, "original");
                self.started.notify_one();
                self.release.notified().await;
                Ok((
                    vec![Message::ToolCall(ToolCall {
                        call_id: "plan-1".into(),
                        name: "update_plan".into(),
                        arguments: serde_json::json!({"plan":[{"step":"First step","status":"completed"}]}),
                    })],
                    None,
                ))
            }
        }

        let dir = tempfile::tempdir().unwrap();
        let store = super::super::session::SqliteSessionStore::open(dir.path().into()).unwrap();
        let id = SessionId::new("model-switch");
        let mut session = Session::new(id.clone());
        let mut cp = Checkpoint::new(&store, &id, &session);
        let model = Arc::new(Model {
            name: "original".into(),
            started: Arc::new(Notify::new()),
            release: Arc::new(Notify::new()),
        });
        let agent = Agent::new(
            model.clone(),
            ToolRegistry::default().register(Arc::new(super::super::tools::UpdatePlanTool)),
            ContextBuilder::new("rules"),
        );
        let input = UserMessage {
            browser_client_id: None,
            browser_context: None,
            content: "Continue after a tool call".into(),
            images: vec![],
            files: vec![],
        };
        let (answer, ()) = tokio::time::timeout(std::time::Duration::from_secs(5), async {
            tokio::join!(
                agent.run_inner(&mut session, Some(input), None, None, false, Some(&mut cp)),
                async {
                    model.started.notified().await;
                    store
                        .set_session_model(id.as_str(), Some("new".into()))
                        .await
                        .unwrap();
                    model.release.notify_one();
                }
            )
        })
        .await
        .unwrap();
        assert_eq!(answer.unwrap().content, "new");
        assert_eq!(cp.record.model_attempts, 2);
    }

    #[tokio::test]
    async fn overflow_durable_accounts_summary_separately() {
        use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
        let dir = tempfile::tempdir().unwrap();
        let store = super::super::session::SqliteSessionStore::open(dir.path().into()).unwrap();
        let mut session = overflow_history();
        let mut cp = Checkpoint::new(&store, session.id(), &session);
        cp.save(&session, RunPhase::NeedModel, None).await.unwrap();
        let model = Arc::new(OverflowModel {
            calls: AtomicUsize::new(0),
            summaries: AtomicUsize::new(0),
            always: false,
        });
        let agent = Agent::new(
            model.clone(),
            ToolRegistry::default(),
            ContextBuilder::new("rules"),
        )
        .with_compaction(model.clone(), 80000);
        agent
            .run_inner(&mut session, None, None, None, false, Some(&mut cp))
            .await
            .unwrap();
        assert_eq!(model.calls.load(SeqCst), 2);
        assert_eq!(model.summaries.load(SeqCst), 1);
        assert_eq!(cp.record.model_attempts, 2);
        assert!(!cp.record.overflow_retry_used);
        assert_eq!(session.input_tokens, Some(7));
        let db = rusqlite::Connection::open(dir.path().join("state.sqlite3")).unwrap();
        let payload: Vec<u8> = db
            .query_row("SELECT payload FROM compaction_jobs", [], |r| r.get(0))
            .unwrap();
        let job: serde_json::Value = serde_json::from_slice(&payload).unwrap();
        assert_eq!(job["known_input_tokens"], 42);
        assert_eq!(job["model_calls"], 1);
    }

    #[tokio::test]
    async fn overflow_preserves_steering_before_forced_compaction() {
        use super::super::{
            inbox::{BusyMode, SubmissionRequest},
            session::SqliteSessionStore,
        };
        use crate::gateway::{IncomingMessage, InterfaceId};
        use std::sync::atomic::AtomicUsize;
        let dir = tempfile::tempdir().unwrap();
        let store = SqliteSessionStore::open(dir.path().into()).unwrap();
        let mut session = overflow_history();
        let mut cp = Checkpoint::new(&store, session.id(), &session);
        cp.record.isolated = Some(false);
        cp.record.overflow_retry_used = true;
        cp.record.overflow_compaction_from = Some(0);
        cp.save(&session, RunPhase::NeedModel, None).await.unwrap();
        let steer = store
            .submit(SubmissionRequest::new(
                session.id(),
                IncomingMessage::new(InterfaceId("test".into()), "chat", "new correction"),
                BusyMode::Steer,
            ))
            .await
            .unwrap();
        let model = Arc::new(OverflowModel {
            calls: AtomicUsize::new(1),
            summaries: AtomicUsize::new(0),
            always: false,
        });
        let agent = Agent::new(
            model.clone(),
            ToolRegistry::default(),
            ContextBuilder::new("rules"),
        )
        .with_compaction(model, 80000);
        agent
            .run_inner(&mut session, None, None, None, false, Some(&mut cp))
            .await
            .unwrap();
        assert!(cp.record.submission_ids.contains(&steer.id));
        assert!(
            session
                .messages()
                .iter()
                .any(|m| matches!(m,Message::User(u) if u.content=="new correction"))
        );
        let (_, saved) = store.load_run(&cp.record.id).await.unwrap().unwrap();
        assert!(
            saved
                .messages()
                .iter()
                .any(|m| matches!(m,Message::User(u) if u.content=="new correction"))
        );
    }

    #[tokio::test]
    async fn overflow_restart_preserves_retry_and_applied_summary() {
        use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
        for pending in [true, false] {
            let dir = tempfile::tempdir().unwrap();
            let store = super::super::session::SqliteSessionStore::open(dir.path().into()).unwrap();
            let mut session = overflow_history();
            let mut cp = Checkpoint::new(&store, session.id(), &session);
            cp.record.overflow_retry_used = true;
            cp.record.overflow_compaction_from = Some(0);
            cp.record.model_attempts = 1;
            cp.save(&session, RunPhase::NeedModel, None).await.unwrap();
            let model = Arc::new(OverflowModel {
                calls: AtomicUsize::new(0),
                summaries: AtomicUsize::new(0),
                always: true,
            });
            let agent = Agent::new(
                model.clone(),
                ToolRegistry::default(),
                ContextBuilder::new("rules"),
            )
            .with_compaction(model.clone(), 80000);
            agent
                .compactor
                .as_ref()
                .unwrap()
                .force_durable(&mut session, &agent.context, &[], &mut cp, None)
                .await
                .unwrap();
            if !pending {
                cp.record.overflow_compaction_from = None;
                cp.save(&session, RunPhase::NeedModel, None).await.unwrap();
            }
            let id = cp.record.id.clone();
            drop(cp);
            drop(store);
            drop(session);
            let store = super::super::session::SqliteSessionStore::open(dir.path().into()).unwrap();
            let (record, mut session) = store.load_run(&id).await.unwrap().unwrap();
            let mut cp = Checkpoint::new(&store, session.id(), &session);
            cp.record = record;
            let error = agent
                .run_inner(&mut session, None, None, None, false, Some(&mut cp))
                .await
                .unwrap_err();
            assert!(
                error.to_string().contains("after one recovery attempt"),
                "{error:#}"
            );
            assert_eq!(model.summaries.load(SeqCst), 1);
            assert_eq!(model.calls.load(SeqCst), 1);
            assert_eq!(cp.record.model_attempts, 2);
            assert!(cp.record.overflow_retry_used);
        }
    }

    #[tokio::test]
    async fn auto_compacts_between_tool_steps_without_changing_full_history() {
        use std::sync::Mutex;
        struct FlowLlm(Mutex<Vec<Vec<Message>>>);
        #[async_trait::async_trait]
        impl crate::agent::llm::LlmProvider<crate::agent::llm::Kodrik> for FlowLlm {
            async fn generate(
                &self,
                context: &LlmContext<'_>,
                tools: &[&dyn Tool],
                progress: Option<&mpsc::Sender<AgentEvent>>,
            ) -> anyhow::Result<(Vec<Message>, Option<u64>)> {
                if context
                    .instructions
                    .starts_with("You are a conversation summarizer")
                {
                    assert!(tools.is_empty() && progress.is_none());
                    return Ok((
                        vec![Message::Assistant(AssistantMessage {
                            phase: None,
                            content: "Preserved user goal".into(),
                        })],
                        Some(2000),
                    ));
                }
                self.0.lock().unwrap().push(context.messages.to_vec());
                let reply = if context
                    .messages
                    .iter()
                    .any(|m| matches!(m, Message::ToolResult(_)))
                {
                    Message::Assistant(AssistantMessage {
                        phase: None,
                        content: "done".into(),
                    })
                } else {
                    Message::ToolCall(ToolCall {
                        call_id: "work".into(),
                        name: "large_output".into(),
                        arguments: serde_json::json!({}),
                    })
                };
                Ok((vec![reply], Some(9000)))
            }
        }
        struct LargeOutput;
        #[async_trait::async_trait]
        impl Tool for LargeOutput {
            fn name(&self) -> String {
                "large_output".into()
            }
            fn description(&self) -> String {
                "Fixture".into()
            }
            fn parameters(&self) -> serde_json::Value {
                serde_json::json!({"type":"object"})
            }
            async fn execute(
                &self,
                _: serde_json::Value,
            ) -> anyhow::Result<crate::agent::message::ToolOutput> {
                Ok(serde_json::json!("output ".repeat(900)).into())
            }
        }
        for durable in [false, true] {
            let llm = Arc::new(FlowLlm(Mutex::new(vec![])));
            let agent = Agent::new(
                llm.clone(),
                ToolRegistry::default().register(Arc::new(LargeOutput)),
                ContextBuilder::new("rules"),
            )
            .with_compaction(llm.clone(), 8000);
            let mut session = Session::new(SessionId::new("flow"));
            let dir = tempfile::tempdir().unwrap();
            let store = crate::agent::session::SqliteSessionStore::open(dir.path().into()).unwrap();
            let mut checkpoint = Checkpoint::new(&store, session.id(), &session);
            let (tx, mut rx) = mpsc::channel(32);
            let answer = agent
                .run_durable(
                    &mut session,
                    UserMessage {
                        browser_client_id: None,
                        browser_context: None,
                        content: "user goal ".repeat(600),
                        images: vec![],
                        files: vec![],
                    },
                    Some(&tx),
                    None,
                    durable.then_some(&mut checkpoint),
                )
                .await
                .unwrap();
            assert_eq!(answer.content, "done");
            assert_eq!(session.messages().len(), 4);
            assert!(matches!(&session.messages()[0], Message::User(m) if m.content.len() == 6000));
            let seen = llm.0.lock().unwrap();
            assert_eq!(seen.len(), 2);
            assert!(
                matches!(&seen[1][0], Message::Assistant(m) if m.content.contains("Preserved user goal"))
            );
            assert!(matches!(&seen[1][1], Message::ToolCall(c) if c.call_id == "work"));
            assert!(matches!(&seen[1][2], Message::ToolResult(r) if r.call_id == "work"));
            let mut notices = 0;
            while let Ok(event) = rx.try_recv() {
                if matches!(event, AgentEvent::Compaction(_)) {
                    notices += 1;
                }
            }
            assert_eq!(notices, 2);
        }
    }

    struct AuditLlm {
        command: String,
        block_journal: Option<std::path::PathBuf>,
    }

    #[async_trait::async_trait]
    impl crate::agent::llm::LlmProvider<crate::agent::llm::Kodrik> for AuditLlm {
        async fn generate(
            &self,
            context: &LlmContext<'_>,
            _: &[&dyn Tool],
            _: Option<&mpsc::Sender<AgentEvent>>,
        ) -> anyhow::Result<(Vec<Message>, Option<u64>)> {
            if let Some(path) = &self.block_journal {
                std::fs::rename(path, path.with_extension("saved"))?;
                std::fs::create_dir(path)?;
            }
            let message = if context
                .messages
                .iter()
                .any(|message| matches!(message, Message::ToolResult(_)))
            {
                Message::Assistant(AssistantMessage {
                    phase: None,
                    content: "done".into(),
                })
            } else {
                Message::ToolCall(ToolCall {
                    call_id: "audit-call".into(),
                    name: "exec_command".into(),
                    arguments: serde_json::json!({"cmd": self.command, "workdir": null, "timeout_ms": 1000}),
                })
            };
            Ok((vec![message], None))
        }
    }

    #[tokio::test]
    async fn audit_records_background_shell_failure_without_sensitive_text() {
        let dir = tempfile::tempdir().unwrap();
        let journal = crate::audit::Journal::new(dir.path());
        let agent = Agent::new(
            Arc::new(AuditLlm {
                command: "printf SUPER_SECRET; exit 7".into(),
                block_journal: None,
            }),
            ToolRegistry::default().register(Arc::new(crate::agent::tools::ExecCommandTool)),
            ContextBuilder::new("test"),
        )
        .with_journal(journal);
        let mut session = Session::new(SessionId::new("companion:wakeup:audit"));
        agent
            .run_wakeup(
                &mut session,
                UserMessage {
                    browser_client_id: None,
                    browser_context: None,
                    content: "PRIVATE_PROMPT".into(),
                    files: vec![],
                    images: vec![],
                },
            )
            .await
            .unwrap();
        let file = dir
            .path()
            .join(format!("{}.jsonl", chrono::Utc::now().format("%Y-%m-%d")));
        let text = std::fs::read_to_string(file).unwrap();
        assert!(!text.contains("SUPER_SECRET"));
        assert!(!text.contains("PRIVATE_PROMPT"));
        let rows: Vec<serde_json::Value> = text
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        assert_eq!(rows.len(), 4);
        assert_eq!(rows[0]["event"], "run_started");
        assert_eq!(rows[1]["event"], "tool_started");
        assert_eq!(rows[2]["event"], "tool_finished");
        assert_eq!(rows[2]["status"], "failed");
        assert_eq!(rows[2]["details"]["exit_code"], 7);
        assert_eq!(rows[3]["event"], "run_finished");
        assert!(
            rows.iter()
                .all(|row| row["run_id"] == rows[0]["run_id"] && row["trigger"] == "wakeup")
        );
    }

    #[tokio::test]
    async fn audit_start_failure_prevents_shell_side_effects() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir
            .path()
            .join(format!("{}.jsonl", chrono::Utc::now().format("%Y-%m-%d")));
        let marker = dir.path().join("must-not-exist");
        let agent = Agent::new(
            Arc::new(AuditLlm {
                command: format!("touch '{}'", marker.display()),
                block_journal: Some(file),
            }),
            ToolRegistry::default().register(Arc::new(crate::agent::tools::ExecCommandTool)),
            ContextBuilder::new("test"),
        )
        .with_journal(crate::audit::Journal::new(dir.path()));
        let mut session = Session::new(SessionId::new("audit"));
        let result = agent
            .run(
                &mut session,
                UserMessage {
                    browser_client_id: None,
                    browser_context: None,
                    content: "work".into(),
                    files: vec![],
                    images: vec![],
                },
                None,
                None,
            )
            .await;
        assert!(result.unwrap_err().to_string().contains("journal"));
        assert!(!marker.exists());
    }

    #[tokio::test]
    async fn audit_finish_failure_preserves_tool_result_and_prevents_followup_actions() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir
            .path()
            .join(format!("{}.jsonl", chrono::Utc::now().format("%Y-%m-%d")));
        let saved = file.with_extension("saved");
        let agent = Agent::new(
            Arc::new(AuditLlm {
                command: format!(
                    "mv '{}' '{}'; mkdir '{}'",
                    file.display(),
                    saved.display(),
                    file.display()
                ),
                block_journal: None,
            }),
            ToolRegistry::default().register(Arc::new(crate::agent::tools::ExecCommandTool)),
            ContextBuilder::new("test"),
        )
        .with_journal(crate::audit::Journal::new(dir.path()));
        let mut session = Session::new(SessionId::new("audit"));
        let input = UserMessage {
            browser_client_id: None,
            browser_context: None,
            content: "work".into(),
            files: vec![],
            images: vec![],
        };
        assert!(
            agent
                .run(&mut session, input.clone(), None, None)
                .await
                .is_err()
        );
        assert!(session.messages().iter().any(|message| matches!(message,
            Message::ToolResult(result) if result.content.output["exit_code"] == 0)));
        assert_eq!(std::fs::read_to_string(&saved).unwrap().lines().count(), 2);
        std::fs::remove_dir(&file).unwrap();
        std::fs::rename(&saved, &file).unwrap();
        assert!(agent.run(&mut session, input, None, None).await.is_err());
        assert_eq!(std::fs::read_to_string(file).unwrap().lines().count(), 2);
    }

    #[tokio::test]
    async fn audit_cancellation_does_not_invent_tool_or_run_outcomes() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir
            .path()
            .join(format!("{}.jsonl", chrono::Utc::now().format("%Y-%m-%d")));
        let agent = Agent::new(
            Arc::new(AuditLlm {
                command: "sleep 10".into(),
                block_journal: None,
            }),
            ToolRegistry::default().register(Arc::new(crate::agent::tools::ExecCommandTool)),
            ContextBuilder::new("test"),
        )
        .with_journal(crate::audit::Journal::new(dir.path()));
        let task = tokio::spawn(async move {
            let mut session = Session::new(SessionId::new("audit"));
            agent
                .run(
                    &mut session,
                    UserMessage {
                        browser_client_id: None,
                        browser_context: None,
                        content: "work".into(),
                        files: vec![],
                        images: vec![],
                    },
                    None,
                    None,
                )
                .await
        });
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            loop {
                if std::fs::read_to_string(&file).is_ok_and(|text| text.lines().count() == 2) {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(5)).await;
            }
        })
        .await
        .unwrap();
        task.abort();
        assert!(task.await.unwrap_err().is_cancelled());
        let text = std::fs::read_to_string(file).unwrap();
        assert_eq!(text.lines().count(), 2);
        assert!(!text.contains("finished"));
    }

    struct PlanLlm;

    #[async_trait::async_trait]
    impl crate::agent::llm::LlmProvider<crate::agent::llm::Kodrik> for PlanLlm {
        async fn generate(
            &self,
            context: &LlmContext<'_>,
            _: &[&dyn Tool],
            _: Option<&mpsc::Sender<AgentEvent>>,
        ) -> anyhow::Result<(Vec<Message>, Option<u64>)> {
            let count = context
                .messages
                .iter()
                .filter(|m| matches!(m, Message::ToolResult(_)))
                .count();
            let message = if count < 2 {
                Message::ToolCall(ToolCall {
                    call_id: count.to_string(),
                    name: "update_plan".into(),
                    arguments: serde_json::json!({"plan": [{
                        "step": if count == 0 { "Inspect" } else { " " }, "status": "in_progress"
                    }]}),
                })
            } else {
                Message::Assistant(AssistantMessage {
                    phase: None,
                    content: "done".into(),
                })
            };
            Ok((vec![message], None))
        }
    }

    #[tokio::test]
    async fn only_successful_plans_emit_events_and_calls_are_persisted() {
        let agent = Agent::new(
            Arc::new(PlanLlm),
            ToolRegistry::default().register(Arc::new(crate::agent::tools::UpdatePlanTool)),
            ContextBuilder::new("test"),
        );
        let mut session = Session::new(SessionId::new("plan"));
        let (tx, mut rx) = mpsc::channel(32);
        agent
            .run(
                &mut session,
                UserMessage {
                    browser_client_id: None,
                    browser_context: None,
                    files: Vec::new(),
                    content: "work".into(),
                    images: vec![],
                },
                Some(&tx),
                None,
            )
            .await
            .unwrap();
        let mut plans = vec![];
        while let Ok(event) = rx.try_recv() {
            if let AgentEvent::PlanUpdated(plan) = event {
                plans.push(plan);
            }
        }
        assert_eq!(plans.len(), 1);
        assert_eq!(plans[0].plan[0].step, "Inspect");
        let json = serde_json::to_string(&session).unwrap();
        let restored: Session = serde_json::from_str(&json).unwrap();
        assert_eq!(
            restored
                .messages()
                .iter()
                .filter(|m| matches!(m, Message::ToolCall(_)))
                .count(),
            2
        );
    }

    struct LongTaskLlm;

    #[tokio::test]
    async fn child_agents_allow_large_contexts_and_more_than_sixteen_requests() {
        let agent = Agent::new(
            Arc::new(LongTaskLlm),
            ToolRegistry::default().register(Arc::new(UpdatePlanTool)),
            ContextBuilder::new("x".repeat(64_001)),
        )
        .child_agent();
        let mut session = Session::new(SessionId::new("child-large-context"));
        let answer = agent
            .run(
                &mut session,
                UserMessage {
                    browser_client_id: None,
                    browser_context: None,
                    files: vec![],
                    content: "work".into(),
                    images: vec![],
                },
                None,
                None,
            )
            .await
            .unwrap();
        assert_eq!(answer.content, "done");
        assert_eq!(
            session
                .messages()
                .iter()
                .filter(|message| matches!(message, Message::ToolResult(_)))
                .count(),
            30
        );
    }

    #[tokio::test]
    async fn background_limits_stop_requests_and_oversized_contexts() {
        for (requests, chars, expected_results) in [(2, 10_000, 2), (2, 1, 0)] {
            let agent = Agent::new(
                Arc::new(LongTaskLlm),
                ToolRegistry::default().register(Arc::new(UpdatePlanTool)),
                ContextBuilder::new("test"),
            )
            .with_limits(requests, chars);
            let mut session = Session::new(SessionId::new("background"));
            let error = agent
                .run(
                    &mut session,
                    UserMessage {
                        browser_client_id: None,
                        browser_context: None,
                        files: Vec::new(),
                        content: "work".into(),
                        images: vec![],
                    },
                    None,
                    None,
                )
                .await
                .unwrap_err();
            assert!(error.to_string().contains("budget exhausted"));
            assert_eq!(
                session
                    .messages()
                    .iter()
                    .filter(|m| matches!(m, Message::ToolResult(_)))
                    .count(),
                expected_results
            );
        }
    }

    #[async_trait::async_trait]
    impl crate::agent::llm::LlmProvider<crate::agent::llm::Kodrik> for LongTaskLlm {
        async fn generate(
            &self,
            context: &LlmContext<'_>,
            _: &[&dyn Tool],
            _: Option<&mpsc::Sender<AgentEvent>>,
        ) -> anyhow::Result<(Vec<Message>, Option<u64>)> {
            let completed = context
                .messages
                .iter()
                .filter(|message| matches!(message, Message::ToolResult(_)))
                .count();
            let message = if completed < 30 {
                Message::ToolCall(ToolCall {
                    call_id: completed.to_string(),
                    name: UpdatePlanTool.name(),
                    arguments: serde_json::json!({"plan": [{"step": "Work", "status": "in_progress"}]}),
                })
            } else {
                Message::Assistant(AssistantMessage {
                    phase: None,
                    content: "done".into(),
                })
            };
            Ok((vec![message], None))
        }
    }

    #[tokio::test]
    async fn continues_past_old_request_limit_until_final_answer() {
        let agent = Agent::new(
            Arc::new(LongTaskLlm),
            ToolRegistry::default().register(Arc::new(UpdatePlanTool)),
            ContextBuilder::new("test"),
        );
        let mut session = Session::new(SessionId::new("long-task"));
        let answer = agent
            .run(
                &mut session,
                UserMessage {
                    browser_client_id: None,
                    browser_context: None,
                    files: Vec::new(),
                    content: "work".into(),
                    images: Vec::new(),
                },
                None,
                None,
            )
            .await
            .unwrap();
        assert_eq!(answer.content, "done");
        let results: Vec<_> = session
            .messages()
            .iter()
            .filter_map(|message| match message {
                Message::ToolResult(result) => Some(result),
                _ => None,
            })
            .collect();
        assert_eq!(results.len(), 30);
        assert!(
            results
                .iter()
                .all(|result| result.content.output.get("error").is_none())
        );
    }
}

#[cfg(test)]
#[path = "tools/session_switch_tests.rs"]
mod session_switch_tests;
