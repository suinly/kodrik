use agent_llm::{ContextOverflow, GenerationRetry, GenerationUsage};
use std::{sync::Arc, time::Duration};
use tokio::sync::mpsc;

pub struct Prompt<'a>(&'a str, Vec<String>);
impl Prompt<'_> {
    fn append_developer_note(&mut self, note: String) {
        self.1.push(note);
    }
}

pub trait Schema: Send + Sync {}
agent_llm::define_llm_provider!(Provider, Prompt, Schema, String, String);

struct Echo;
#[async_trait::async_trait]
impl Provider for Echo {
    async fn generate(
        &self,
        context: &Prompt<'_>,
        _tools: &[&dyn Schema],
        progress: Option<&mpsc::Sender<String>>,
    ) -> anyhow::Result<(Vec<String>, Option<u64>)> {
        if let Some(tx) = progress {
            tx.send(context.0.into()).await?;
        }
        Ok((vec![context.0.into()], Some(7)))
    }
}

#[tokio::test]
async fn legacy_provider_streams_and_preserves_unknown_counts() {
    let provider: Arc<dyn Provider> = Arc::new(Echo);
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

struct Retry;
#[async_trait::async_trait]
impl Provider for Retry {
    async fn generate_attempt(
        &self,
        _: &Prompt<'_>,
        _: &[&dyn Schema],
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
        _: &[&dyn Schema],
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
