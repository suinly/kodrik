//! Offline consumer: cargo run --locked -p minimal-agent
use agent_core::{Host, Turn};
use agent_llm::{Progress, Provider, Spec};
use agent_runtime::Lifecycle;
use agent_tools::{Tool, ToolCall, ToolOutput, ToolResult};
use anyhow::{Context, Result, ensure};
use async_trait::async_trait;
use serde_json::{Value, json};

struct Arithmetic(&'static str, fn(i64, i64) -> Option<i64>);
#[async_trait]
impl Tool for Arithmetic {
    fn name(&self) -> String {
        self.0.into()
    }
    fn description(&self) -> String {
        format!("{} two integers", self.0)
    }
    fn parameters(&self) -> Value {
        json!({"type":"object","properties":{"a":{"type":"integer"},"b":{"type":"integer"}},"required":["a","b"],"additionalProperties":false})
    }
    async fn execute(&self, args: Value) -> Result<ToolOutput> {
        let a = args["a"].as_i64().context("missing integer a")?;
        let b = args["b"].as_i64().context("missing integer b")?;
        Ok(json!((self.1)(a, b).context("overflow")?).into())
    }
}
#[derive(Default)]
struct History {
    results: Vec<ToolResult>,
    notes: Vec<String>,
}
enum Reply {
    Call(ToolCall),
    Answer(i64),
}
struct Local;
impl Spec for Local {
    type Context<'a> = History;
    type Tool<'a> = dyn Tool + 'a;
    type Event = ();
    type Message = Reply;
    fn append_developer_note(context: &mut History, note: String) {
        context.notes.push(note)
    }
}
struct Script(i64, i64);
#[async_trait]
impl Provider<Local> for Script {
    async fn generate(
        &self,
        h: &<Local as Spec>::Context<'_>,
        tools: &[&dyn Tool],
        _: Option<&Progress<()>>,
    ) -> Result<(Vec<Reply>, Option<u64>)> {
        let reply = match h.results.as_slice() {
            [] => Reply::Call(ToolCall {
                call_id: "first".into(),
                name: tools.first().context("no tool")?.name(),
                arguments: json!({"a":self.0,"b":self.1}),
            }),
            [result] if result.call_id == "first" => {
                Reply::Answer(result.content.output.as_i64().context("expected integer")?)
            }
            _ => anyhow::bail!("unexpected call history"),
        };
        Ok((vec![reply], None))
    }
}
struct Agent<'a> {
    provider: &'a dyn Provider<Local>,
    tool: &'a dyn Tool,
    history: History,
}
impl Host for Agent<'_> {
    type Call = ToolCall;
    type Context = ();
    type Answer = i64;
    async fn generate(&mut self) -> Result<Turn<Self>> {
        let (mut replies, _) = self
            .provider
            .generate(&self.history, &[self.tool], None)
            .await?;
        ensure!(replies.len() == 1, "expected one reply");
        let (answer, calls) = match replies.remove(0) {
            Reply::Call(call) => (None, vec![call]),
            Reply::Answer(n) => (Some(n), vec![]),
        };
        Ok(Turn::Reply {
            answer,
            calls,
            context: (),
        })
    }
    async fn execute(&mut self, _: &(), call: ToolCall) -> Result<()> {
        ensure!(
            call.name == self.tool.name() && self.tool.available(),
            "tool unavailable"
        );
        let content = self.tool.execute(call.arguments).await?;
        self.history.results.push(ToolResult {
            call_id: call.call_id,
            content,
        });
        Ok(())
    }
}
async fn run(
    provider: &dyn Provider<Local>,
    tool: &dyn Tool,
    events: impl FnMut(Lifecycle),
) -> Result<i64> {
    agent_runtime::run(
        &mut Agent {
            provider,
            tool,
            history: History::default(),
        },
        events,
    )
    .await
}
#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<()> {
    let answer = run(
        &Script(42, 17),
        &Arithmetic("multiply", i64::checked_mul),
        |_| {},
    )
    .await?;
    ensure!(answer == 714);
    println!("{answer}");
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn alternate_provider_tool_and_sink() -> Result<()> {
        let mut events = vec![];
        let answer = run(&Script(6, 7), &Arithmetic("add", i64::checked_add), |e| {
            events.push(e)
        })
        .await?;
        assert_eq!(answer, 13);
        assert_eq!(events, [Lifecycle::Started, Lifecycle::Completed]);
        Ok(())
    }
}
