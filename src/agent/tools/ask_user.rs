use anyhow::{Context, ensure};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

#[derive(Debug)]
pub(crate) struct Waiting;

impl std::fmt::Display for Waiting {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Waiting for an explicit answer")
    }
}

impl std::error::Error for Waiting {}

pub(crate) struct AskUserTool {
    pub nonblocking: bool,
}

pub(crate) fn nonblocking_recipient(recipient: Option<&str>) -> bool {
    matches!(recipient, Some("local_tui" | "remote_tui" | "web"))
        || recipient.is_some_and(|recipient| recipient.starts_with("telegram:"))
}

#[async_trait::async_trait]
impl super::Tool for AskUserTool {
    fn name(&self) -> String {
        "ask_user".into()
    }
    fn description(&self) -> String {
        let behavior = if self.nonblocking {
            "Posts the question without pausing. Continue independent work. The answer arrives automatically in the current or a later turn; a pending receipt is not an answer. Do not guess or do work that depends on the answer."
        } else {
            "Pauses the current task until the user answers."
        };
        format!(
            "Ask one question with 2–6 choices. The user can also type a custom answer. {behavior}"
        )
    }
    fn parameters(&self) -> Value {
        schemars::schema_for!(Question).to_value()
    }
    async fn execute(&self, arguments: Value) -> anyhow::Result<super::ToolOutput> {
        Question::parse(arguments)?;
        anyhow::bail!("ask_user requires an interactive run")
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub(crate) struct PendingQuestion {
    pub id: uuid::Uuid,
    pub call_id: String,
    pub generation: String,
    pub recipient: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub telegram_message_id: Option<i32>,
    pub question: Question,
}

#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct Question {
    #[serde(rename = "question")]
    pub prompt: String,
    pub options: Vec<String>,
    #[serde(rename = "blocking", default, skip_serializing)]
    #[schemars(skip)]
    _legacy_blocking: Option<bool>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum Answer {
    Choice { index: usize },
    Text { text: String },
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub(crate) struct VisibleQuestion {
    pub id: uuid::Uuid,
    pub prompt: String,
    pub options: Vec<String>,
}

pub(crate) fn visible_question(
    run: &crate::agent::run_state::RunRecord,
    recipient: &str,
) -> Option<VisibleQuestion> {
    match &run.phase {
        crate::agent::run_state::RunPhase::AwaitingAnswer { question }
            if !run.cancel_requested && question.recipient == recipient =>
        {
            Some(VisibleQuestion {
                id: question.id,
                prompt: question.question.prompt.clone(),
                options: question.question.options.clone(),
            })
        }
        _ => None,
    }
}

pub(crate) const ASYNC_ANSWER_PREFIX: &str = "Answer to an earlier ask_user question: ";

pub(crate) fn async_answer_quote(content: &str) -> Option<String> {
    let data: Value = serde_json::from_str(content.strip_prefix(ASYNC_ANSWER_PREFIX)?).ok()?;
    uuid::Uuid::parse_str(data["question_id"].as_str()?).ok()?;
    Some(reply_quote(
        data["question"].as_str()?,
        data["answer"]["text"].as_str()?,
    ))
}

pub(crate) fn reply_quote(prompt: &str, answer: &str) -> String {
    let quote = prompt
        .trim()
        .lines()
        .map(|line| format!("> {line}"))
        .collect::<Vec<_>>()
        .join("\n");
    format!("{quote}\n\n{answer}")
}

pub(crate) fn public_phase(phase: &crate::agent::run_state::RunPhase) -> Value {
    if matches!(
        phase,
        crate::agent::run_state::RunPhase::AwaitingAnswer { .. }
    ) {
        json!("AwaitingAnswer")
    } else {
        json!(phase)
    }
}

pub(crate) fn prompt_cli(question: &Question) -> anyhow::Result<Option<Answer>> {
    use std::io::{self, Write};
    let lang = crate::i18n::Language::from_environment();
    let prompt = question
        .prompt
        .replace(|c: char| c.is_control() && c != '\n', " ");
    eprintln!("\n{prompt}");
    for (index, option) in question.options.iter().enumerate() {
        eprintln!("  {}. {option}", index + 1);
    }
    loop {
        eprint!(
            "{} ",
            lang.pick(
                "Number, /text YOUR ANSWER, or /cancel:",
                "Номер, /text СВОЙ ОТВЕТ или /cancel:"
            )
        );
        io::stderr().flush()?;
        let mut input = String::new();
        if io::stdin().read_line(&mut input)? == 0 || input.trim() == "/cancel" {
            return Ok(None);
        }
        let input = input.trim();
        let answer = if let Some(text) = input.strip_prefix("/text ") {
            Some(Answer::Text { text: text.into() })
        } else {
            input
                .parse::<usize>()
                .ok()
                .and_then(|n| n.checked_sub(1))
                .map(|index| Answer::Choice { index })
        };
        if let Some(answer) = answer
            && question.resolve(answer.clone()).is_ok()
        {
            return Ok(Some(answer));
        }
    }
}

impl Question {
    pub(crate) fn parse(value: Value) -> anyhow::Result<Self> {
        let mut question: Self = serde_json::from_value(value)?;
        question.prompt = question.prompt.trim().into();
        ensure!(
            !question.prompt.is_empty() && question.prompt.chars().count() <= 1000,
            "Question must contain 1–1000 characters"
        );
        ensure!(
            (2..=6).contains(&question.options.len()),
            "Expected 2–6 options"
        );
        let mut labels = std::collections::HashSet::new();
        for label in &mut question.options {
            *label = label.trim().into();
            ensure!(
                !label.is_empty()
                    && label.chars().count() <= 64
                    && !label.chars().any(char::is_control),
                "Options must be single-line labels of 1–64 characters"
            );
            ensure!(
                labels.insert(label.as_str()),
                "Option labels must be distinct"
            );
        }
        Ok(question)
    }

    pub(crate) fn resolve(&self, answer: Answer) -> anyhow::Result<Value> {
        match answer {
            Answer::Choice { index } => {
                let text = self.options.get(index).context("Unknown question option")?;
                Ok(json!({"kind":"choice","index":index,"text":text}))
            }
            Answer::Text { text } => {
                let text = text.trim();
                ensure!(
                    !text.is_empty() && text.chars().count() <= 4000,
                    "Answer must contain 1–4000 characters"
                );
                Ok(json!({"kind":"text","text":text}))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn resolves_only_explicit_answers_against_the_stored_question() {
        let question =
            Question::parse(json!({"question":" Pick a target ","options":[" Web ","TUI"]}))
                .unwrap();
        assert_eq!(question.prompt, "Pick a target");
        assert_eq!(
            question.resolve(Answer::Choice { index: 0 }).unwrap(),
            json!({"kind":"choice","index":0,"text":"Web"})
        );
        assert!(question.resolve(Answer::Choice { index: 2 }).is_err());
        assert_eq!(
            question
                .resolve(Answer::Text {
                    text: " Telegram ".into()
                })
                .unwrap(),
            json!({"kind":"text","text":"Telegram"})
        );
        assert!(
            question
                .resolve(Answer::Text { text: "  ".into() })
                .is_err()
        );
        assert!(
            serde_json::from_value::<Answer>(json!({"kind":"choice","index":0,"text":"forged"}))
                .is_err()
        );
    }

    #[test]
    fn rejects_empty_or_ambiguous_questions_and_options() {
        for value in [
            json!({"question":" ","options":["A","B"]}),
            json!({"question":"Choose","options":["A"]}),
            json!({"question":"Choose","options":["A"," A "]}),
            json!({"question":"Choose","options":["A"," "]}),
            json!({"question":"Choose","options":["A","B\nC"]}),
            json!({"question":"Choose","options":["A","B"],"recipient":"unexpected"}),
        ] {
            assert!(Question::parse(value).is_err());
        }
    }
}
