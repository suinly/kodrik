use agent_core::{Host, Turn};
use agent_runtime::{Lifecycle::*, run, run_until_stop};
struct Model(bool);
impl Host for Model {
    type Answer = u32;
    type Context = ();
    type Call = ();
    async fn generate(&mut self) -> anyhow::Result<Turn<Self>> {
        tokio::task::yield_now().await;
        anyhow::ensure!(self.0, "failure");
        Ok(Turn::Reply {
            answer: Some(42),
            context: (),
            calls: vec![],
        })
    }
    async fn execute(&mut self, _: &(), _: ()) -> anyhow::Result<()> {
        unreachable!()
    }
}
#[tokio::test]
async fn reports_completion_failure_and_drop() {
    let mut events = vec![];
    assert_eq!(run(&mut Model(true), |e| events.push(e)).await.unwrap(), 42);
    assert!(run(&mut Model(false), |e| events.push(e)).await.is_err());
    let mut model = Model(true);
    let result = run_until_stop(run(&mut model, |e| events.push(e)), async {
        Ok::<_, ()>(())
    })
    .await
    .unwrap();
    assert!(result.is_none());
    assert_eq!(events, [Started, Completed, Started, Failed]);
}

#[tokio::test]
async fn dropping_a_polled_run_is_not_success() {
    let mut events = vec![];
    let mut model = Model(true);
    {
        let mut work = Box::pin(run(&mut model, |e| events.push(e)));
        assert!(
            std::future::poll_fn(|cx| std::task::Poll::Ready(work.as_mut().poll(cx).is_pending()))
                .await
        );
    }
    assert_eq!(events, [Started, Dropped]);
}
