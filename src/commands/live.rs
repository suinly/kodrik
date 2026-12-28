//! The native client owns WebRTC. Its authenticated loopback socket owns one call's work.
use crate::{
    agent::{
        Agent, UserMessage,
        session::{Session, SessionId},
    },
    config::Config,
};
use axum::{
    Router,
    extract::{
        State, WebSocketUpgrade,
        ws::{Message, WebSocket},
    },
    http::{HeaderMap, StatusCode},
    response::IntoResponse,
    routing::get,
};
use live_engine::{Call, commentary, session_offer, voice_offer};
use serde_json::{Value, json};
use std::{sync::Arc, time::Duration};
use tokio::time::{Instant, sleep_until, timeout};
use uuid::Uuid;

mod desktop;
mod grants;
use grants::Grants;

struct App {
    owner: Option<u64>,
    origin: String,
    token: String,
    live: Live,
    client: reqwest::Client,
    agent: Agent,
}

struct Live {
    key: String,
    endpoint: reqwest::Url,
    model: String,
    rate: Option<f64>,
}
impl Live {
    fn resolve(config: &Config) -> anyhow::Result<Self> {
        use crate::config::{ModelRates, ProviderConfig, openai_base};
        let profiles = config.model_profiles()?;
        let profile = config.model.get("live");
        let provider = profile
            .filter(|p| !p.provider.is_empty())
            .and_then(|p| config.provider.get(&p.provider))
            .unwrap_or(profiles.smart.unwrap_or(profiles.fast).provider);
        let ProviderConfig::OpenAi {
            api_key, api_base, ..
        } = provider;
        anyhow::ensure!(
            !api_key.trim().is_empty(),
            "Configure api_key for the Live provider in config.toml"
        );
        let base = openai_base(api_base.clone());
        let endpoint =
            reqwest::Url::parse(&format!("{}/live/sessions", base.trim_end_matches('/')))?;
        anyhow::ensure!(
            endpoint.username().is_empty()
                && endpoint.password().is_none()
                && endpoint.query().is_none()
                && endpoint.fragment().is_none()
                && (endpoint.scheme() == "https"
                    || (endpoint.scheme() == "http"
                        && matches!(
                            endpoint.host_str(),
                            Some("localhost" | "127.0.0.1" | "[::1]")
                        ))),
            "Live requires an HTTPS or loopback API base URL"
        );
        let rate = match profile.and_then(|p| p.rates) {
            Some(ModelRates::Time { usd_per_minute }) => Some(usd_per_minute),
            _ => None,
        };
        Ok(Self {
            key: api_key.clone(),
            endpoint,
            model: profile
                .map_or("gpt-live-1.2", |p| p.model.as_str())
                .to_owned(),
            rate,
        })
    }
}
async fn negotiate(app: &App, sdp: &str, video: bool) -> Result<String, StatusCode> {
    if !voice_offer(sdp, video) {
        return Err(StatusCode::BAD_REQUEST);
    }
    let response = app
        .client
        .post(app.live.endpoint.clone())
        .bearer_auth(&app.live.key)
        .json(&session_offer(sdp, &app.live.model))
        .send()
        .await
        .map_err(|_| StatusCode::BAD_GATEWAY)?;
    if !response.status().is_success() {
        return Err(response.status());
    }
    let body: Value = response.json().await.map_err(|_| StatusCode::BAD_GATEWAY)?;
    body["transport"]["sdp"]
        .as_str()
        .filter(|s| s.starts_with("v=0"))
        .map(str::to_owned)
        .ok_or(StatusCode::BAD_GATEWAY)
}

async fn send(socket: &mut WebSocket, event: Value) -> anyhow::Result<()> {
    socket.send(Message::Text(event.to_string().into())).await?;
    Ok(())
}

async fn delegate(agent: &Agent, prompt: String) -> anyhow::Result<String> {
    let mut session = Session::new(SessionId::new(format!("live:{}", Uuid::new_v4())));
    let input = UserMessage {
        content: prompt,
        browser_client_id: None,
        browser_context: None,
        files: Vec::new(),
        images: Vec::new(),
    };
    Ok(agent.run(&mut session, input, None, None).await?.content)
}

fn profile(owner: Option<u64>) -> anyhow::Result<Vec<String>> {
    let root = crate::config::data_dir()?;
    let data = match owner {
        Some(id) => crate::spaces::personal(&root, id),
        None => {
            anyhow::ensure!(crate::spaces::owner_root_claim(&root)?.is_none());
            root
        }
    };
    crate::agent::memory::MemoryStore::new(data.join("memories")).profile_entries()
}

async fn handle_call(
    socket: &mut WebSocket,
    agent: &Agent,
    owner: Option<u64>,
) -> anyhow::Result<()> {
    let mut desk = desktop::Desktop::default();
    type Operation = futures::future::BoxFuture<'static, anyhow::Result<(desktop::Desktop, Value)>>;
    let mut operations = futures::stream::FuturesUnordered::<Operation>::new();
    let mut ack = false;
    let mut listing = false;
    let mut grants = Grants::default();
    let mut call = Call::default();
    let mut work = futures::stream::FuturesUnordered::new();
    use futures::StreamExt;
    loop {
        let ready = call.deadline();
        let expiry = grants
            .pending
            .as_ref()
            .map(|(_, _, at)| *at + Duration::from_secs(30))
            .or_else(|| desk.expiry());
        tokio::select! {
            biased;
            _ = sleep_until(expiry.unwrap_or_else(Instant::now)), if expiry.is_some() => {
                desk.cancel();
                grants.reset_work();
                call.cancel();
                send(socket, json!({"type":"idle"})).await?;
            }
            incoming = socket.recv() => {
                let Some(message) = incoming else { break };
                let text = match message? {
                    Message::Text(text) => text,
                    Message::Close(_) => break,
                    _ => continue,
                };
                let event: Value = serde_json::from_str(&text)?;
                let kind = event["type"].as_str().unwrap_or_default();
                let interrupt=kind=="session.input_transcript.delta" && (expiry.is_some() || (!listing && !operations.is_empty()));
                if interrupt || matches!(kind,"window_list"|"window_select"|"window_stop"|"window_confirm"|"cancel"|"profile_preview"|"profile_select"|"mac_permission"|"mac_confirm") {
                    if interrupt {call.receive(&event);}
                    if !operations.is_empty(){send(socket,json!({"type":"window_reset"})).await?;}
                    call.cancel(); work.clear(); operations.clear(); listing=false;
                    if ack {send(socket,json!({"type":"idle","control":true})).await?;ack=false;}
                    if kind!="window_confirm" {desk.cancel();}
                    if kind!="mac_confirm" {grants.reset_work();}
                    match kind {
                        "window_stop"=>desk=desktop::Desktop::default(),
                        "window_list"|"window_confirm"=>{
                            let state=std::mem::take(&mut desk);
                            let index=serde_json::from_value(event["index"].clone()).unwrap_or(usize::MAX);
                            let id=event["id"].as_str().unwrap_or_default().to_owned();
                            ack=true;
                            if kind=="window_list" {listing=true;operations.push(Box::pin(desktop::Desktop::list()));}
                            else {operations.push(Box::pin(state.confirm(id,index)));}
                            continue;
                        }
                        "window_select"=>send(socket,desk.select(serde_json::from_value(event["index"].clone())?)?).await?,
                        "profile_preview" => {
                            grants.select(&json!([]))?;
                            grants.entries = tokio::task::spawn_blocking(move ||profile(owner)).await?.unwrap_or_default();
                            send(socket,json!({"type":"profile","entries":grants.entries})).await?;
                        }
                        "profile_select" => grants.select(&event["indices"])?,
                        "mac_permission" => grants.mac = cfg!(target_os="macos") && event["enabled"]==true,
                        "mac_confirm" => {
                            let action = grants.take(event["id"].as_str().unwrap_or_default());
                            if event["allow"]==true {
                                let ok = match action {Some(muted)=>grants::set_muted(muted).await,None=>false};
                                send(socket,json!({"type":"mac_result","ok":ok})).await?;
                            }
                        }
                        _=>{}
                    }
                    grants.reset_work();
                    send(socket, json!({"type":"idle","control":!interrupt})).await?;
                } else if let Some(reply) = call.receive(&event) {
                    send(socket,reply).await?;
                }
            }
            Some(result)=operations.next(),if !operations.is_empty()=>{
                listing=false;let control=std::mem::take(&mut ack);
                match result {
                    Ok((state,msg))=>{desk=state;send(socket,msg).await?;if desk.expiry().is_some(){continue;}}
                    Err(_)=>send(socket,json!({"type":"window_error"})).await?,
                }
                send(socket,json!({"type":"idle","control":control})).await?;
            }
            _ = sleep_until(ready.unwrap_or_else(Instant::now)), if ready.is_some() && work.is_empty() && expiry.is_none() && operations.is_empty() => {
                let Some(mut job) = call.take_ready() else {continue};
                job.prompt = job.prompt.map(|p|{
                    let p=grants.prompt(p)?;
                    if !desk.enabled(){return Ok::<_,anyhow::Error>(p)}
                    let mut data:Value=serde_json::from_str(&p)?;
                    data["window_confirmation_available"]=json!(true);Ok(data.to_string())
                }).transpose()?;
                work.push(job.run(|prompt| Box::pin(delegate(agent,prompt))));
            }
            Some((task_id,result)) = work.next(), if !work.is_empty() => {
                if result.trim().starts_with("WINDOW_") {
                    if let Some(action)=desktop::Action::parse(result.trim()).filter(|_|desk.enabled()){
                        send(socket,commentary(&task_id,"Local selection and confirmation required. Do not claim success.")).await?;
                        operations.push(Box::pin(std::mem::take(&mut desk).prepare(action)));
                        continue;
                    }
                    send(socket,commentary(&task_id,"Window action unavailable.")).await?;
                } else if matches!(result.trim(),"MAC_MUTE"|"MAC_UNMUTE") {
                    let muted = result.trim()=="MAC_MUTE";
                    if let Some(id) = grants.request(muted) {
                        send(socket,commentary(&task_id,"Waiting for local confirmation. Do not claim success.")).await?;
                        send(socket,json!({"type":"mac_request","id":id,"muted":muted})).await?;
                        continue;
                    }
                    send(socket,commentary(&task_id,"Mac audio control unavailable.")).await?;
                } else {send(socket,commentary(&task_id,&result)).await?;}
                if call.deadline().is_none() {
                    send(socket, json!({"type":"idle"})).await?;
                }
            }
        }
    }
    Ok(())
}

async fn connect(mut socket: WebSocket, app: Arc<App>) -> anyhow::Result<()> {
    let Some(Ok(Message::Text(text))) = timeout(Duration::from_secs(10), socket.recv()).await?
    else {
        return Ok(());
    };
    let offer: Value = serde_json::from_str(&text)?;
    if offer["token"].as_str() != Some(&app.token) {
        return send(&mut socket, json!({"error":403})).await;
    }
    let answer = match negotiate(
        &app,
        offer["sdp"].as_str().unwrap_or_default(),
        offer["video"] == true,
    )
    .await
    {
        Ok(sdp) => sdp,
        Err(status) => return send(&mut socket, json!({"error":status.as_u16()})).await,
    };
    send(
        &mut socket,
        json!({"sdp":answer,"usd_per_minute":app.live.rate,"mac":cfg!(target_os="macos")}),
    )
    .await?;
    handle_call(&mut socket, &app.agent, app.owner).await
}

async fn upgrade(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    ws: WebSocketUpgrade,
) -> Result<impl IntoResponse, StatusCode> {
    if headers
        .get("origin")
        .is_none_or(|v| v != app.origin.as_str())
        || headers
            .get("host")
            .is_none_or(|v| v != app.origin.trim_start_matches("http://"))
    {
        return Err(StatusCode::FORBIDDEN);
    }
    Ok(ws
        .max_message_size(64 * 1024)
        .on_upgrade(move |socket| async move {
            if Box::pin(connect(socket, app)).await.is_err() {
                log::warn!("Live connection interrupted");
            }
        }))
}

pub async fn run(config: &Config) -> anyhow::Result<()> {
    let live = Live::resolve(config)?;
    println!(
        "Live: {} ({})",
        live.model,
        live.endpoint.origin().ascii_serialization()
    );
    let agent = crate::bootstrap::build_live_agent(config)?;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    config.validate_owner()?;
    let app = App {
        owner: config.owner.as_ref().map(|o| o.user_id.get()),
        origin: format!("http://{}", listener.local_addr()?),
        token: Uuid::new_v4().to_string(),
        live,
        agent,
        client: reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(25))
            .build()?,
    };
    println!("KODRIK_LIVE_ENDPOINT {}/#{}", app.origin, app.token);
    let router = Router::new()
        .route("/live", get(upgrade))
        .with_state(Arc::new(app));
    axum::serve(listener, router).await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_client_delegation() {
        let offer = session_offer("offer", "voice-test");
        assert_eq!(offer["session"]["delegation"], json!({"type":"client"}));
        assert_eq!(offer["session"]["model"], "voice-test");
        assert_eq!(offer["transport"], json!({"type":"webrtc","sdp":"offer"}));
    }
}

#[cfg(test)]
#[tokio::test]
async fn live_delegates_once_without_granting_memory_access() -> anyhow::Result<()> {
    use axum::{Json, routing::post};
    use futures::{SinkExt, StreamExt};
    use tokio_tungstenite::tungstenite::Message as Frame;

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let config: Config = toml::from_str(&format!(
        "[gateway]\n[provider.primary]\ntype='openai'\nmodel='test'\napi_key='fixture'\napi_base='http://{addr}'"
    ))?;
    let agent = crate::bootstrap::build_live_agent(&config)?;
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let router = Router::new()
        .route("/live", get(move |ws: WebSocketUpgrade| async move {
            ws.on_upgrade(move |mut socket| async move {
                handle_call(&mut socket, &agent,None).await.unwrap();
            })
        }))
        .route("/responses", post(move |Json(body): Json<Value>| {
            tx.send(body.clone()).unwrap();
            async move {
                let item = if body["input"].to_string().contains("function_call_output") {
                    json!({"type":"message","content":[{"type":"output_text","text":"Not authorized."}]})
                } else {
                    json!({"type":"function_call","call_id":"mem","name":"memory","arguments":
                        json!({"action":"add","target":"user","content":"Likes tea","old_text":null}).to_string()})
                };
                Json(json!({"output":[item]}))
            }
        }));
    let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    let (mut client, _) = tokio_tungstenite::connect_async(format!("ws://{addr}/live")).await?;
    let task = json!({"type":"session.delegation.created","offset_ms":50,"delegation":{"id":"a","target":"client"}});
    let speech = json!({"type":"session.input_transcript.delta","start_ms":0,"end_ms":40,"delta":"Remember I like tea"});
    for event in [&task, &speech, &task] {
        client.send(Frame::Text(event.to_string().into())).await?;
    }
    for expected in [
        json!({"type":"working"}),
        commentary("a", "Not authorized."),
        json!({"type":"idle"}),
    ] {
        let frame = timeout(Duration::from_secs(8), client.next())
            .await?
            .unwrap()?;
        assert_eq!(serde_json::from_str::<Value>(frame.to_text()?)?, expected);
    }
    let body = rx.try_recv()?;
    assert!(body["input"].to_string().contains("Remember I like tea"));
    assert!(body["tools"].is_null() || body["tools"] == json!([]));
    let next = rx.try_recv()?;
    assert!(next["input"].to_string().contains("function_call_output"));
    assert!(
        next["input"]
            .to_string()
            .contains("unavailable in this conversation")
    );
    assert!(rx.try_recv().is_err());
    let task = json!({"type":"session.delegation.created","offset_ms":90,"delegation":{"id":"b","target":"client"}});
    for event in [
        json!({"type":"session.input_transcript.delta","start_ms":51,"end_ms":80,"delta":"second request"}),
        task,
        json!({"type":"cancel"}),
    ] {
        client.send(Frame::Text(event.to_string().into())).await?;
    }
    for expected in ["working", "idle"] {
        let frame = timeout(Duration::from_secs(5), client.next())
            .await?
            .unwrap()?;
        assert_eq!(
            serde_json::from_str::<Value>(frame.to_text()?)?["type"],
            expected
        );
    }
    assert!(
        timeout(Duration::from_millis(650), rx.recv())
            .await
            .is_err()
    );
    client.close(None).await?;
    server.abort();
    Ok(())
}

#[test]
fn reject_video_before_negotiation() {
    let voice = "v=0\r\nm=audio 9 UDP/TLS/RTP/SAVPF 111\r\nm=application 9 UDP/DTLS/SCTP webrtc-datachannel\r\n";
    assert!(voice_offer(voice, false));
    assert!(!voice_offer(
        &format!("{voice}m=video 9 UDP/TLS/RTP/SAVPF 96\r\n"),
        false
    ));
}

#[cfg(test)]
#[tokio::test]
async fn live_cancel_and_disconnect_drop_active_generation() -> anyhow::Result<()> {
    use crate::agent::{
        AgentEvent, ContextBuilder, LlmContext,
        llm::{Kodrik, LlmProvider},
        message::Message as AgentMessage,
        tools::{Tool, ToolRegistry},
    };
    use futures::{SinkExt, StreamExt};
    use tokio::sync::{mpsc, oneshot};
    use tokio_tungstenite::tungstenite::Message as Frame;

    struct Waiting(mpsc::UnboundedSender<oneshot::Receiver<()>>);
    #[async_trait::async_trait]
    impl LlmProvider<Kodrik> for Waiting {
        async fn generate(
            &self,
            _: &LlmContext<'_>,
            _: &[&dyn Tool],
            _: Option<&mpsc::Sender<AgentEvent>>,
        ) -> anyhow::Result<(Vec<AgentMessage>, Option<u64>)> {
            let (_guard, dropped) = oneshot::channel();
            self.0.send(dropped).unwrap();
            std::future::pending().await
        }
    }
    let (started, mut requests) = mpsc::unbounded_channel();
    let agent = Agent::new(
        Arc::new(Waiting(started)),
        ToolRegistry::default(),
        ContextBuilder::new("test"),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let router = Router::new().route(
        "/live",
        get(move |ws: WebSocketUpgrade| async move {
            ws.on_upgrade(move |mut socket| async move {
                handle_call(&mut socket, &agent, None).await.unwrap();
            })
        }),
    );
    let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    let (mut client, _) = tokio_tungstenite::connect_async(format!("ws://{addr}/live")).await?;
    let limit = Duration::from_secs(5);
    for offset in [50, 100, 150] {
        for event in [
            json!({"type":"session.input_transcript.delta","start_ms":offset-40,"end_ms":offset-10,"delta":"wait"}),
            json!({"type":"session.delegation.created","offset_ms":offset,"delegation":{"id":offset.to_string(),"target":"client"}}),
        ] {
            client.send(Frame::Text(event.to_string().into())).await?;
        }
        let frame = timeout(limit, client.next()).await?.unwrap()?;
        assert_eq!(
            serde_json::from_str::<Value>(frame.to_text()?)?["type"],
            "working"
        );
        let dropped = timeout(limit, requests.recv()).await?.unwrap();
        if offset != 150 {
            let control = if offset == 50 {
                json!({"type":"cancel"})
            } else {
                json!({"type":"profile_select","indices":[]})
            };
            client.send(Frame::Text(control.to_string().into())).await?;
            let frame = timeout(limit, client.next()).await?.unwrap()?;
            assert_eq!(
                serde_json::from_str::<Value>(frame.to_text()?)?,
                json!({"type":"idle","control":true})
            );
        } else {
            client.close(None).await?;
        }
        assert!(timeout(limit, dropped).await?.is_err());
    }
    server.abort();
    Ok(())
}

#[cfg(test)]
#[test]
fn live_grants_are_scoped_and_revocable() {
    let mut grants = Grants::default();
    let mut second = Grants::default();
    grants.entries = vec!["tea".into(), "private".into()];
    assert_eq!(grants.prompt("{}".into()).unwrap(), "{}");
    grants.select(&json!([0])).unwrap();
    assert_eq!(
        grants.prompt("{}".into()).unwrap(),
        r#"{"selected_profile":["tea"]}"#
    );
    assert!(second.select(&json!([0])).is_err());
    assert!(grants.select(&json!([1, 99])).is_err());
    assert_eq!(grants.prompt("{}".into()).unwrap(), "{}");
    grants.select(&json!([])).unwrap();
    assert_eq!(grants.prompt("{}".into()).unwrap(), "{}");
    assert!(grants.request(true).is_none());
    grants.mac = true;
    let id = grants.request(true).unwrap();
    assert!(second.take(&id).is_none());
    grants.reset_work();
    assert!(grants.take(&id).is_none());
    let fresh = grants.request(false).unwrap();
    assert_eq!(grants.take(&fresh), Some(false));
    assert!(grants.take(&fresh).is_none());
    let stale = grants.request(true).unwrap();
    grants.pending.as_mut().unwrap().2 -= Duration::from_secs(31);
    assert!(grants.take(&stale).is_none());
}

#[test]
fn window_actions_are_closed_and_bound() {
    use desktop::*;
    assert!(Action::parse("WINDOW_TYPE a\nb").is_none());
    assert!(Action::parse("WINDOW_CLICK 10 20").is_none());
    let action = Action::parse("WINDOW_TYPE hello").unwrap();
    let w = json!({"pid":3,"window_id":4,"app_name":"TextEdit","title":"Draft","layer":0,"is_on_screen":true});
    let mut frame = json!({"pid":3,"window_id":4,"elements":[{"role":"AXTextArea","element_token":"snap:2"},{"role":"AXTextField","subrole":"AXSecureTextField","element_token":"snap:3"}]});
    let items = action.items(&w, &frame).unwrap();
    assert_eq!(items.len(), 1);
    let (_, args) = action.command(&w, &items[0]);
    assert_eq!(
        args,
        json!({"target":{"kind":"window","pid":3,"window_id":4},"delivery_mode":"background","element_token":"snap:2","text":"hello"})
    );
    frame["window_id"] = json!(5);
    assert!(action.items(&w, &frame).is_err());
}

#[test]
fn live_provider_and_minute_rate() {
    let source = "[provider.shared]\ntype='openai'\napi_key='fixture'\napi_base='https://example.org/v1/'\n[model.smart]\nprovider='shared'\nmodel='classic'\n[model.live]\nmodel='voice'\n[model.live.rates]\nusd_per_minute=0.12";
    let config: Config = toml::from_str(source).unwrap();
    let live = Live::resolve(&config).unwrap();
    assert_eq!(
        live.endpoint.as_str(),
        "https://example.org/v1/live/sessions"
    );
    assert_eq!(live.key, "fixture");
    assert_eq!(live.rate, Some(0.12));
    assert_eq!(live.model, "voice");
    assert_eq!(config.model_profiles().unwrap().fast.model, "classic");
    for bad in ["-1", "nan", "inf"] {
        assert!(toml::from_str::<Config>(&source.replace("0.12", bad)).is_err())
    }
    let missing: Config =
        toml::from_str(&source.replace("[model.live]", "[model.live]\nprovider='missing'"))
            .unwrap();
    assert!(Live::resolve(&missing).is_err());
}
