//! Generation contracts independent of the application and provider transport.

#[doc(hidden)]
pub use anyhow;
pub use async_trait::async_trait;

/// Optional, bounded progress stream supplied by the caller.
pub type Progress<Event> = tokio::sync::mpsc::Sender<Event>;

/// Counts reported for one completed provider call; cache reads are a subset of input.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct GenerationUsage {
    pub input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
    pub cached_tokens: Option<u64>,
    pub total_tokens: Option<u64>,
}

#[derive(Debug)]
pub struct GenerationRetry {
    pub limit: u32,
    pub retry_after: Option<std::time::Duration>,
    pub error: anyhow::Error,
}
impl std::fmt::Display for GenerationRetry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.error)
    }
}
impl std::error::Error for GenerationRetry {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(self.error.as_ref())
    }
}

/// A structured provider rejection, never inferred from model text or HTTP status alone.
#[derive(Debug)]
pub struct ContextOverflow;
impl std::fmt::Display for ContextOverflow {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Context overflow: reduce the input or start a new session")
    }
}
impl std::error::Error for ContextOverflow {}

/// Define an object-safe provider trait specialized to the caller's types.
///
/// Pass the trait name, a borrowed `Context<'a>` type constructor with an
/// `append_developer_note(String)` method, a `Sync` tool description trait,
/// the output message type, and the streamed event type. Specializing here
/// preserves borrowed trait objects and `Arc<dyn Provider>` model selection
/// without requiring associated types on every implementation.
#[macro_export]
macro_rules! define_llm_provider {
    ($provider:ident, $context:ident, $tool:ident, $message:ty, $event:ty $(,)?) => {
        #[$crate::async_trait]
        pub trait $provider: Send + Sync {
            fn append_developer_note(&self, context: &mut $context<'_>, note: String) {
                context.append_developer_note(note);
            }

            async fn list_models(&self) -> $crate::anyhow::Result<Vec<String>> {
                Ok(Vec::new())
            }

            /// Return an isolated provider; never change the shared default provider.
            fn with_model(
                &self,
                _model: &str,
            ) -> $crate::anyhow::Result<::std::sync::Arc<dyn $provider>> {
                $crate::anyhow::bail!("Model selection is unsupported by this provider")
            }

            fn identity(&self) -> String {
                ::std::any::type_name::<Self>().into()
            }

            fn context_window_tokens(&self) -> Option<u32> {
                None
            }
            /// One generation attempt. The caller owns retries. Providers that retry
            /// inside `generate` must override this method to bypass that loop.
            async fn generate_attempt(
                &self,
                context: &$context<'_>,
                tools: &[&dyn $tool],
                progress: Option<&$crate::Progress<$event>>,
            ) -> $crate::anyhow::Result<(Vec<$message>, Option<u64>)> {
                self.generate(context, tools, progress).await
            }

            async fn generate_attempt_with_usage(
                &self,
                context: &$context<'_>,
                tools: &[&dyn $tool],
                progress: Option<&$crate::Progress<$event>>,
            ) -> $crate::anyhow::Result<(Vec<$message>, $crate::GenerationUsage)> {
                let (messages, input_tokens) =
                    self.generate_attempt(context, tools, progress).await?;
                Ok((
                    messages,
                    $crate::GenerationUsage {
                        input_tokens,
                        ..Default::default()
                    },
                ))
            }

            async fn generate_with_usage(
                &self,
                context: &$context<'_>,
                tools: &[&dyn $tool],
                progress: Option<&$crate::Progress<$event>>,
            ) -> $crate::anyhow::Result<(Vec<$message>, $crate::GenerationUsage)> {
                let (messages, input_tokens) = self.generate(context, tools, progress).await?;
                Ok((
                    messages,
                    $crate::GenerationUsage {
                        input_tokens,
                        ..Default::default()
                    },
                ))
            }

            /// Generate a response, optionally streaming events as they arrive.
            async fn generate(
                &self,
                context: &$context<'_>,
                tools: &[&dyn $tool],
                progress: Option<&$crate::Progress<$event>>,
            ) -> $crate::anyhow::Result<(Vec<$message>, Option<u64>)>;
        }
    };
}
