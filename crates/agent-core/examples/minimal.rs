//! Run with cargo run -p agent-core --example minimal.
use agent_core::{Host, Turn, run};
use anyhow::Result;

#[derive(Default)]
struct Calculator {
    history: Vec<(&'static str, i32)>,
}

impl Host for Calculator {
    type Answer = &'static str;
    type Call = (&'static str, i32);
    type Context = ();

    async fn generate(&mut self) -> Result<Turn<Self>> {
        match self.history.as_slice() {
            [] => Ok(Turn::Reply {
                answer: None,
                calls: vec![("double", 21)],
                context: (),
            }),
            [("double", 42)] => Ok(Turn::Reply {
                answer: Some("The answer is 42"),
                calls: vec![],
                context: (),
            }),
            _ => panic!("unexpected results: {:?}", self.history),
        }
    }

    async fn execute(&mut self, _: &(), (name, value): Self::Call) -> Result<()> {
        match name {
            "double" => self.history.push((name, value * 2)),
            _ => anyhow::bail!("unknown tool"),
        }
        Ok(())
    }
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<()> {
    let answer = run(&mut Calculator::default()).await?;
    assert_eq!(answer, "The answer is 42");
    println!("{answer}");
    Ok(())
}
