pub(crate) mod charge;
mod discovery;
mod openai;
mod provider;

pub(super) fn retryable_compaction(error: &anyhow::Error) -> bool {
    openai::retryable_compaction(error)
}

pub(super) fn compaction_delay(error: &anyhow::Error) -> Option<std::time::Duration> {
    openai::compaction_delay(error)
}

pub use discovery::ToolDiscovery;
pub use openai::OpenAiLlm;
pub use provider::{DynProvider, GenerationUsage, Kodrik, LlmProvider};

pub use provider::{ContextOverflow, GenerationRetry};
