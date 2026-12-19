//! Classic agent loop. The host owns history, model I/O and tool permissions.

use anyhow::{Context, Result};

pub enum Turn<H: Host> {
    Restart,
    Reply {
        answer: Option<H::Answer>,
        calls: Vec<H::Call>,
        /// The tools and permissions selected for this specific reply.
        context: H::Context,
    },
}

pub trait Host: Sized {
    type Answer: Send;
    type Call;
    type Context;

    /// Request a reply or restore pending calls from a checkpoint.
    fn generate(&mut self) -> impl Future<Output = Result<Turn<Self>>> + Send;

    /// Record the result in history before returning. An error stops the batch.
    fn execute(
        &mut self,
        context: &Self::Context,
        call: Self::Call,
    ) -> impl Future<Output = Result<()>> + Send;

    /// Return None if fresh input supersedes an otherwise final answer.
    fn finish(
        &mut self,
        answer: Self::Answer,
    ) -> impl Future<Output = Result<Option<Self::Answer>>> + Send {
        std::future::ready(Ok(Some(answer)))
    }
}

/// A reply containing calls always requires a follow-up, even alongside text.
pub async fn run<H: Host>(host: &mut H) -> Result<H::Answer> {
    loop {
        let Turn::Reply {
            answer,
            calls,
            context,
        } = host.generate().await?
        else {
            continue;
        };
        if calls.is_empty() {
            let answer = answer.context("LLM returned no answer")?;
            if let Some(answer) = host.finish(answer).await? {
                return Ok(answer);
            }
        } else {
            for call in calls {
                host.execute(&context, call).await?;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::VecDeque;

    #[derive(Default)]
    struct Script {
        turns: VecDeque<Turn<Self>>,
        seen: Vec<u8>,
    }

    impl Host for Script {
        type Answer = &'static str;
        type Call = u8;
        type Context = ();

        async fn generate(&mut self) -> Result<Turn<Self>> {
            Ok(self.turns.pop_front().expect("unexpected generation"))
        }

        async fn execute(&mut self, _: &(), call: u8) -> Result<()> {
            self.seen.push(call);
            anyhow::ensure!(call != 0, "cancelled");
            Ok(())
        }
    }

    fn reply(answer: Option<&'static str>, calls: Vec<u8>) -> Turn<Script> {
        Turn::Reply {
            answer,
            calls,
            context: (),
        }
    }

    #[tokio::test]
    async fn restart_then_mixed_reply_then_final_answer() {
        let mut host = Script::default();
        host.turns.extend([
            Turn::Restart,
            reply(Some("working"), vec![1, 2]),
            reply(Some("done"), vec![]),
        ]);
        assert_eq!(run(&mut host).await.unwrap(), "done");
        assert_eq!(host.seen, [1, 2]);
    }

    #[tokio::test]
    async fn fatal_error_stops_pending_calls_and_generation() {
        let mut host = Script::default();
        host.turns.push_back(reply(None, vec![0, 1]));
        assert_eq!(run(&mut host).await.unwrap_err().to_string(), "cancelled");
        assert_eq!(host.seen, [0]);
    }

    #[tokio::test]
    async fn empty_reply_fails() {
        let mut host = Script::default();
        host.turns.push_back(reply(None, vec![]));
        assert_eq!(
            run(&mut host).await.unwrap_err().to_string(),
            "LLM returned no answer"
        );
    }
}
