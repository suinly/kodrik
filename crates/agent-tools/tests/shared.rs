use agent_core::{Host, Turn, run};
use agent_tools::{ReplayPolicy, Tool, ToolCall, ToolOutput, ToolResult};
use anyhow::Result;
use serde_json::{Value, json};

struct Echo;

#[async_trait::async_trait]
impl Tool for Echo {
    fn name(&self) -> String {
        "echo".into()
    }
    fn description(&self) -> String {
        "Return the input".into()
    }
    fn parameters(&self) -> Value {
        json!({"type":"object"})
    }
    async fn execute(&self, arguments: Value) -> Result<ToolOutput> {
        Ok(arguments.into())
    }
}

struct Script<'a> {
    tool: &'a dyn Tool,
    result: Option<ToolResult>,
}

impl Host for Script<'_> {
    type Call = ToolCall;
    type Answer = ToolResult;
    type Context = ();

    async fn generate(&mut self) -> Result<Turn<Self>> {
        let calls = if self.result.is_none() {
            vec![ToolCall {
                call_id: "one".into(),
                name: self.tool.name(),
                arguments: json!({"text":"hello"}),
            }]
        } else {
            vec![]
        };
        Ok(Turn::Reply {
            calls,
            answer: self.result.take(),
            context: (),
        })
    }

    async fn execute(&mut self, _: &(), call: ToolCall) -> Result<()> {
        assert_eq!(call.name, self.tool.name());
        self.result = Some(ToolResult {
            call_id: call.call_id,
            content: self.tool.execute(call.arguments).await?,
        });
        Ok(())
    }
}

#[tokio::test]
async fn one_tool_works_directly_and_through_the_classic_loop() -> Result<()> {
    let tool: &dyn Tool = &Echo;
    assert_eq!(tool.replay_policy(), ReplayPolicy::Never);
    assert!(tool.audit_target().is_none());
    let direct = tool.execute(json!({"text":"hello"})).await?;
    let result = run(&mut Script { tool, result: None }).await?;
    assert_eq!(result.content.output, direct.output);
    assert_eq!(
        serde_json::to_value(result)?,
        json!({"call_id":"one","output":{"text":"hello"}})
    );
    Ok(())
}
