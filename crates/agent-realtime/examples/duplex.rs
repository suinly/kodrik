//! Synthetic 20 ms frames, a scripted model and a local read-only worker.
//! No audio device, network or credentials required.
use agent_core::{Host, Turn};
use agent_realtime::{Event, Input, Session};
use agent_tools::{Tool, ToolCall, ToolOutput, ToolResult};
use anyhow::{Result, ensure};
use serde_json::{Value, json};
use tokio::sync::{mpsc, oneshot};

struct WordCount;

#[async_trait::async_trait]
impl Tool for WordCount {
    fn name(&self) -> String {
        "word_count".into()
    }
    fn description(&self) -> String {
        "Count words in the supplied text".into()
    }
    fn parameters(&self) -> Value {
        json!({"type":"object","properties":{"text":{"type":"string"}},"required":["text"]})
    }
    async fn execute(&self, arguments: Value) -> Result<ToolOutput> {
        let text = serde_json::from_value::<String>(arguments["text"].clone())?;
        Ok(json!(text.split_whitespace().count()).into())
    }
}

struct Worker {
    resume: oneshot::Receiver<()>,
    result: Option<ToolResult>,
}

impl Host for Worker {
    type Call = ToolCall;
    type Answer = ToolResult;
    type Context = ();

    async fn generate(&mut self) -> Result<Turn<Self>> {
        let calls = if self.result.is_none() {
            vec![ToolCall {
                call_id: "count".into(),
                name: WordCount.name(),
                arguments: json!({"text":"Conversation continues during work"}),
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
        ensure!(call.name == WordCount.name(), "unexpected tool");
        // Hold the tool until the second response to make overlap deterministic.
        (&mut self.resume).await?;
        self.result = Some(ToolResult {
            call_id: call.call_id,
            content: WordCount.execute(call.arguments).await?,
        });
        Ok(())
    }
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<()> {
    let (mic, rx) = mpsc::channel(4);
    let mut session = Session::new(rx);
    let (release, resume) = oneshot::channel();
    let job = session.delegate(async move {
        agent_core::run(&mut Worker {
            resume,
            result: None,
        })
        .await
    });
    println!("Started {job} on the classic loop");

    let first = session.start_response();
    let (playing, started) = oneshot::channel();
    let capture = tokio::spawn(async move {
        started.await?;
        mic.send(Input::Audio(vec![1; 480])).await?;
        mic.send(Input::SpeechStarted).await?;
        Ok::<_, anyhow::Error>(mic)
    });
    first.send(vec![2; 480]).await?;
    ensure!(matches!(session.next().await, Some(Event::Play(_))));
    playing.send(()).unwrap();
    ensure!(matches!(
        session.next().await,
        Some(Event::Input(Input::Audio(_)))
    ));
    println!("Captured audio while the first response was playing");
    ensure!(matches!(
        session.next().await,
        Some(Event::Input(Input::SpeechStarted))
    ));
    ensure!(first.send(vec![3; 480]).await.is_err());
    println!("Interrupted playback and rejected late audio");

    let mic = capture.await??;
    session.start_response().send(vec![4; 480]).await?;
    ensure!(matches!(session.next().await, Some(Event::Play(_))));
    println!("Played a new response while the worker was blocked");
    release.send(()).unwrap();
    let Some(Event::Completed { id, result }) = session.next().await else {
        anyhow::bail!("missing completion")
    };
    let answer = result??;
    ensure!(id == job && answer.call_id == "count" && answer.content.output == 4);
    println!("Job {id} returned {} words", answer.content.output);
    drop(mic);
    ensure!(session.next().await.is_none());
    Ok(())
}
