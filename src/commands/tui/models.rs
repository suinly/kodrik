use super::app::App;
use crate::{agent::tools::model_selection::ModelTier, i18n::Language};
use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use std::collections::HashMap;

pub(super) struct ModelPicker {
    pub models: Vec<String>,
    pub names: HashMap<String, String>,
    pub choice: usize,
    pub query: String,
}

impl ModelPicker {
    pub fn new(models: Vec<String>, current: Option<String>) -> Self {
        let choice = current
            .and_then(|id| models.iter().position(|model| *model == id))
            .map_or(0, |index| index + 1);
        Self {
            models,
            names: HashMap::new(),
            choice,
            query: String::new(),
        }
    }

    pub fn filtered(&self, language: Language) -> Vec<Option<&str>> {
        let query = self.query.to_lowercase();
        std::iter::once(None)
            .chain(
                self.models
                    .iter()
                    .filter(|id| {
                        id.to_lowercase().contains(&query)
                            || self
                                .label(Some(id), language)
                                .to_lowercase()
                                .contains(&query)
                    })
                    .map(|id| Some(id.as_str())),
            )
            .collect()
    }

    pub fn label(&self, id: Option<&str>, language: Language) -> String {
        let Some(id) = id else {
            return language.pick("Auto", "Авто").to_owned();
        };
        let role = match ModelTier::from_name(id) {
            Some(ModelTier::Fast) => language.pick("Fast", "Быстрая"),
            Some(ModelTier::Smart) => language.pick("Smart", "Умная"),
            Some(ModelTier::Deep) => language.pick("Deep", "Глубокая"),
            Some(ModelTier::Vision) => language.pick("Vision", "Зрение"),
            None => id,
        };
        match self.names.get(id) {
            Some(name) => format!("{role} · {name}"),
            None => role.to_owned(),
        }
    }
}

pub(super) fn update_model_picker(app: &mut App, key: KeyEvent) -> Option<String> {
    if key.modifiers.contains(KeyModifiers::CONTROL)
        && matches!(key.code, KeyCode::Char('c' | 'C' | 'с' | 'С'))
    {
        app.should_quit = true;
        return None;
    }
    if key
        .modifiers
        .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
    {
        return None;
    }
    let picker = app.overlay.models_mut()?;
    match key.code {
        KeyCode::Up => picker.choice = picker.choice.saturating_sub(1),
        KeyCode::Down => {
            picker.choice = (picker.choice + 1).min(picker.filtered(app.language).len() - 1);
        }
        KeyCode::Char(c) => {
            picker.query.push(c);
            picker.choice = 0;
        }
        KeyCode::Backspace => {
            picker.query.pop();
            picker.choice = 0;
        }
        KeyCode::Esc if key.kind == KeyEventKind::Press => {
            if app.overlay.models().is_some() {
                app.overlay = crate::commands::tui::app::Overlay::None;
            }
        }
        KeyCode::Enter if key.kind == KeyEventKind::Press => {
            let picker = app.overlay.take_models()?;
            return picker
                .filtered(app.language)
                .get(picker.choice)
                .map(|model| match model {
                    Some(id) => format!("/model {id}"),
                    None => "/model".into(),
                });
        }
        _ => {}
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    fn key(app: &mut App, code: KeyCode) -> Option<String> {
        app.update(KeyEvent::new(code, KeyModifiers::NONE))
    }

    #[test]
    fn model_picker_selects_full_id_and_preserves_draft() {
        let mut app = App::default();
        app.insert_input("unfinished draft");
        app.overlay = crate::commands::tui::app::Overlay::Models(ModelPicker::new(
            vec!["provider/model with spaces".into()],
            None,
        ));
        key(&mut app, KeyCode::Down);
        assert_eq!(
            key(&mut app, KeyCode::Enter).as_deref(),
            Some("/model provider/model with spaces")
        );
        assert_eq!(app.composer.input, "unfinished draft");
        assert!(app.waiting_messages.is_empty());
    }

    #[test]
    fn model_picker_search_reset_and_cancel() {
        let mut app = App {
            overlay: crate::commands::tui::app::Overlay::Models(ModelPicker::new(
                vec!["Alpha".into(), "Beta".into()],
                Some("Alpha".into()),
            )),
            ..Default::default()
        };
        assert_eq!(app.overlay.models().unwrap().choice, 1);
        key(&mut app, KeyCode::Char('B'));
        assert_eq!(
            app.overlay.models().unwrap().filtered(app.language),
            vec![None, Some("Beta")]
        );
        assert_eq!(key(&mut app, KeyCode::Enter).as_deref(), Some("/model"));
        app.overlay = crate::commands::tui::app::Overlay::Models(ModelPicker::new(vec![], None));
        key(&mut app, KeyCode::Esc);
        assert!(app.overlay.models().is_none());
        assert!(!app.should_quit);
    }

    #[test]
    fn picker_searches_configured_names_and_submits_the_role() {
        let mut picker = ModelPicker::new(vec!["deep".into(), "vision".into()], None);
        picker.names = HashMap::from([("vision".into(), "vendor/Visual".into())]);
        let mut app = App {
            language: Language::Ru,
            overlay: crate::commands::tui::app::Overlay::Models(picker),
            ..Default::default()
        };
        for ch in "VISUAL".chars() {
            key(&mut app, KeyCode::Char(ch));
        }
        assert_eq!(
            app.overlay.models().unwrap().filtered(app.language),
            vec![None, Some("vision")]
        );
        app.overlay.models_mut().unwrap().query = "зрен".into();
        assert_eq!(
            app.overlay.models().unwrap().filtered(app.language),
            vec![None, Some("vision")]
        );
        key(&mut app, KeyCode::Down);
        assert_eq!(
            key(&mut app, KeyCode::Enter).as_deref(),
            Some("/model vision")
        );
    }
}

pub(super) fn refresh(
    app: &mut App,
    runner: &crate::agent::AgentRunner,
    session: &crate::agent::session::Session,
) -> anyhow::Result<bool> {
    let model = runner.effective_model_identity(session)?;
    let model_override = session.model_override().map(str::to_owned);
    let context_limit = runner.context_window_tokens(session).map(u64::from);
    let changed = app.model != model
        || app.model_override != model_override
        || app.context_limit != context_limit;
    app.model = model;
    app.model_override = model_override;
    app.context_limit = context_limit;
    Ok(changed)
}

pub(super) async fn handle_command(
    app: &mut App,
    runner: &crate::agent::AgentRunner,
    conversation: &crate::agent::session::SessionId,
    input: &str,
) -> bool {
    if input != "/models" && input != "/model" && !input.starts_with("/model ") {
        return false;
    }
    let result = async {
        if input == "/models" {
            let session = runner.load_session(conversation.clone()).await?;
            refresh(app, runner, &session)?;
            let mut picker =
                ModelPicker::new(runner.available_models().await?, app.model_override.clone());
            picker.names = runner.model_names();
            app.overlay = crate::commands::tui::app::Overlay::Models(picker);
            return Ok::<_, anyhow::Error>(());
        }
        let model = input
            .strip_prefix("/model ")
            .filter(|model| *model != "auto")
            .map(str::to_owned);
        if let Some(model) = &model {
            anyhow::ensure!(
                !model.is_empty() && model.len() <= 512 && !model.chars().any(char::is_control),
                "Invalid model ID"
            );
            anyhow::ensure!(
                runner.available_models().await?.contains(model),
                "Model is not in the provider catalogue"
            );
        }
        let session = runner.load_session(conversation.clone()).await?;
        let store = runner
            .sqlite_store()
            .ok_or_else(|| anyhow::anyhow!("Model selection requires durable session storage"))?;
        store
            .set_session_model(session.id().as_str(), model)
            .await?;
        let session = runner.load_session(conversation.clone()).await?;
        refresh(app, runner, &session)?;
        Ok(())
    }
    .await;
    if let Err(error) = result {
        app.set_copy_notice(format!(
            "{}: {error:#}",
            app.language
                .pick("Could not select model", "Не удалось выбрать модель")
        ));
    }
    true
}

#[cfg(test)]
mod draft_tests {
    use super::*;
    use crate::agent::{
        Agent, AgentRunner, AssistantMessage, ContextBuilder,
        llm::{DynProvider, LlmProvider},
        message::Message,
        session::{SessionId, SessionStore, SqliteSessionStore},
        tools::ToolRegistry,
    };
    use std::sync::Arc;

    struct Model(&'static str);
    #[async_trait::async_trait]
    impl LlmProvider<crate::agent::llm::Kodrik> for Model {
        fn identity(&self) -> String {
            format!("test:{}", self.0)
        }
        fn context_window_tokens(&self) -> Option<u32> {
            Some(if self.0 == "chosen" { 400_000 } else { 250_000 })
        }
        async fn list_models(&self) -> anyhow::Result<Vec<String>> {
            Ok(vec!["chosen".into()])
        }
        fn with_model(&self, model: &str) -> anyhow::Result<Arc<DynProvider>> {
            anyhow::ensure!(model == "chosen", "unexpected model");
            Ok(Arc::new(Model("chosen")))
        }
        async fn generate(
            &self,
            _: &crate::agent::LlmContext<'_>,
            _: &[&dyn crate::agent::tools::Tool],
            _: Option<&tokio::sync::mpsc::Sender<crate::agent::AgentEvent>>,
        ) -> anyhow::Result<(Vec<Message>, Option<u64>)> {
            Ok((
                vec![Message::Assistant(AssistantMessage {
                    phase: None,
                    content: format!("reply from {}", self.0),
                })],
                None,
            ))
        }
    }

    #[tokio::test]
    async fn model_selected_before_first_input_survives_refresh_and_drives_generation() {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(SqliteSessionStore::open(dir.path().join("sessions")).unwrap());
        let runner = AgentRunner::new(
            Arc::new(Agent::new(
                Arc::new(Model("default")),
                ToolRegistry::default(),
                ContextBuilder::new("test"),
            )),
            store.clone(),
        );
        let conversation = SessionId::new("cli:main");
        let mut app = App::default();
        for _ in 0..2 {
            let draft = runner.prepare_session(&conversation).await.unwrap();
            handle_command(&mut app, &runner, &conversation, "/models").await;
            assert!(
                app.overlay.models().is_some(),
                "catalogue must open before first message"
            );
            if app.overlay.models().is_some() {
                app.overlay = crate::commands::tui::app::Overlay::None;
            };
            handle_command(&mut app, &runner, &conversation, "/model chosen").await;
            assert_eq!(
                app.model_override.as_deref(),
                Some("chosen"),
                "{:?}",
                app.copy_notice
            );
            assert!(
                store.list().await.unwrap().is_empty(),
                "model selection must not create a listed dialogue"
            );
            let session = runner.load_session(conversation.clone()).await.unwrap();
            refresh(&mut app, &runner, &session).unwrap();
            assert_eq!(app.model, "test:chosen");
            assert_eq!(app.context_limit, Some(400_000));
            assert_eq!(session.id(), draft.id());
            handle_command(&mut app, &runner, &conversation, "/model").await;
            assert_eq!(app.model_override, None);
            assert_eq!(app.context_limit, Some(250_000));
            assert!(store.list().await.unwrap().is_empty());
        }
        handle_command(&mut app, &runner, &conversation, "/model chosen").await;
        let message = crate::gateway::IncomingMessage::new(
            crate::gateway::InterfaceId("cli".into()),
            "main",
            "first message",
        );
        runner
            .run_with_cancel(conversation.clone(), message, None, None, None)
            .await
            .unwrap();
        let saved = runner.load_session(conversation).await.unwrap();
        assert_eq!(saved.model_override(), Some("chosen"));
        assert!(
            saved
                .messages()
                .iter()
                .any(|m| matches!(m, Message::Assistant(a) if a.content == "reply from chosen"))
        );
        assert_eq!(store.list().await.unwrap().len(), 1);
    }
}
