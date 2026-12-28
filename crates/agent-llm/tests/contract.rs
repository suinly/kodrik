use agent_llm::{ContextOverflow, GenerationRetry, GenerationUsage, Provider, Spec};
use std::{sync::Arc, time::Duration};
use tokio::sync::mpsc;

pub struct Prompt<'a>(&'a str, Vec<String>);
impl Prompt<'_> {
    fn append_developer_note(&mut self, note: String) {
        self.1.push(note);
    }
}

pub trait Tool: Sync {
    fn name(&self) -> &str;
}

struct BorrowedTool<'a>(&'a str);
impl Tool for BorrowedTool<'_> {
    fn name(&self) -> &str {
        self.0
    }
}

struct TestSpec;
impl Spec for TestSpec {
    type Context<'a> = Prompt<'a>;
    type Tool<'a> = dyn Tool + 'a;
    type Message = String;
    type Event = String;

    fn append_developer_note(context: &mut Self::Context<'_>, note: String) {
        context.append_developer_note(note);
    }
}

struct Echo;
#[async_trait::async_trait]
impl Provider<TestSpec> for Echo {
    async fn generate(
        &self,
        context: &Prompt<'_>,
        tools: &[&dyn Tool],
        progress: Option<&mpsc::Sender<String>>,
    ) -> anyhow::Result<(Vec<String>, Option<u64>)> {
        if let Some(tx) = progress {
            tx.send(context.0.into()).await?;
        }
        let mut messages = vec![context.0.into()];
        messages.extend(tools.iter().map(|tool| tool.name().to_owned()));
        Ok((messages, Some(7)))
    }
}

#[tokio::test]
async fn legacy_provider_streams_and_preserves_unknown_counts() {
    let provider: Arc<dyn Provider<TestSpec>> = Arc::new(Echo);
    let input = String::from("hello");
    let mut prompt = Prompt(&input, vec![]);
    provider.append_developer_note(&mut prompt, "note".into());
    assert_eq!(prompt.1, ["note"]);
    let (tx, mut rx) = mpsc::channel(1);
    let (messages, usage) = provider
        .generate_with_usage(&prompt, &[], Some(&tx))
        .await
        .unwrap();
    assert_eq!(rx.try_recv().unwrap(), "hello");
    assert_eq!(messages, ["hello"]);
    assert_eq!(
        usage,
        GenerationUsage {
            input_tokens: Some(7),
            ..Default::default()
        }
    );
    assert_eq!(
        provider
            .generate_attempt_with_usage(&prompt, &[], None)
            .await
            .unwrap(),
        (messages, usage)
    );
    assert!(provider.with_model("other").is_err());
}

#[tokio::test]
async fn dyn_provider_accepts_nonstatic_tools() {
    let provider: Arc<dyn Provider<TestSpec>> = Arc::new(Echo);
    let name = String::from("lookup");
    let tool = BorrowedTool(&name);
    let (messages, _) = provider
        .generate_attempt_with_usage(&Prompt("hello", vec![]), &[&tool], None)
        .await
        .unwrap();
    assert_eq!(messages, ["hello", "lookup"]);
}

struct Retry;
#[async_trait::async_trait]
impl Provider<TestSpec> for Retry {
    async fn generate_attempt(
        &self,
        _: &Prompt<'_>,
        _: &[&dyn Tool],
        _: Option<&mpsc::Sender<String>>,
    ) -> anyhow::Result<(Vec<String>, Option<u64>)> {
        Err(GenerationRetry {
            limit: 3,
            retry_after: Some(Duration::from_secs(8)),
            error: anyhow::anyhow!("busy"),
        }
        .into())
    }
    async fn generate(
        &self,
        _: &Prompt<'_>,
        _: &[&dyn Tool],
        _: Option<&mpsc::Sender<String>>,
    ) -> anyhow::Result<(Vec<String>, Option<u64>)> {
        panic!("single attempts must not enter the provider retry loop")
    }
}

#[tokio::test]
async fn attempt_forwards_structured_retry_without_retrying() {
    let error = Retry
        .generate_attempt_with_usage(&Prompt("", vec![]), &[], None)
        .await
        .unwrap_err();
    assert!(!error.is::<ContextOverflow>());
    let retry = error.downcast_ref::<GenerationRetry>().unwrap();
    assert_eq!(retry.limit, 3);
    assert_eq!(retry.retry_after, Some(Duration::from_secs(8)));
    assert_eq!(error.root_cause().to_string(), "busy");
}
