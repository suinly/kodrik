use axum::{Json, Router, http::HeaderMap, response::IntoResponse, routing::post};
use serde_json::{Value, json};
use std::{fs, time::Duration};
use tokio::{sync::mpsc, time::timeout};

// run_once creates fresh IDs. recovery_tests separately reuses the same session and call IDs.
#[tokio::test]
async fn stopping_one_installation_does_not_affect_its_peer() -> anyhow::Result<()> {
    let (tx, mut requests) = mpsc::channel(4);
    let router = Router::new().route(
        "/responses",
        post(move |headers: HeaderMap, Json(body): Json<Value>| {
            let tx = tx.clone();
            async move {
                // Deferred schemas are not evidence of permission. Try the same read on both hosts.
                let (reply, rx) = tokio::sync::oneshot::channel::<Value>();
                tx.send((headers, body.clone(), reply)).await.unwrap();
                let Ok(item) = rx.await else {
                    return axum::http::StatusCode::GONE.into_response();
                };
                let response = json!({"output":[item]});
                if body["stream"] == true {
                    let event = json!({"type":"response.completed","response":response});
                    (
                        [("content-type", "text/event-stream")],
                        format!("data: {event}\n\ndata: [DONE]\n\n"),
                    )
                        .into_response()
                } else {
                    Json(response).into_response()
                }
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let endpoint = listener.local_addr()?;
    let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    let root = tempfile::tempdir()?;
    let launch = |name: &str, web: bool| -> anyhow::Result<_> {
        let data = root.path().join(name);
        fs::create_dir_all(data.join("memories"))?;
        fs::write(data.join("memories/USER.md"), format!("fact-{name}"))?;
        fs::write(
            data.join("config.toml"),
            format!(
                r#"
[gateway]
[companion]
learning_enabled=false
proactive_enabled=false
[provider.primary]
type='openai'
model='{name}'
api_key='fixture-{name}'
api_base='http://{endpoint}'
[web]
enabled={web}
listen='127.0.0.1:8080'
base_url='http://127.0.0.1:8080/'
"#
            ),
        )?;
        Ok(tokio::process::Command::new(env!("CARGO_BIN_EXE_kodrik"))
            .current_dir(&data)
            .env("HOME", &data)
            .env("LANG", "en_US.UTF-8")
            .env("LC_ALL", "C")
            .stderr(std::process::Stdio::piped())
            .arg("--data-dir")
            .arg(&data)
            .args(["ask", &format!("prompt-{name}")])
            .kill_on_drop(true)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .spawn()?)
    };
    let mut left = launch("left", true)?;
    let right = launch("right", false)?;
    let mut replies = std::collections::HashMap::new();
    for _ in 0..2 {
        let (headers, body, reply) = timeout(Duration::from_secs(30), requests.recv())
            .await?
            .unwrap();
        let name = body["model"].as_str().unwrap();
        let other = match name {
            "left" => "right",
            "right" => "left",
            _ => panic!("unexpected model"),
        };
        assert_eq!(headers["authorization"], format!("Bearer fixture-{name}"));
        for prefix in ["prompt-", "fact-"] {
            assert!(
                body.to_string().contains(&format!("{prefix}{name}")),
                "missing {prefix}{name}"
            );
            assert!(!body.to_string().contains(&format!("{prefix}{other}")));
        }
        assert!(replies.insert(name.to_owned(), reply).is_none());
    }
    for reply in replies.into_values() {
        reply
            .send(
                json!({"type":"function_call", "name":"webhooks", "call_id":"same-call",
            "arguments":json!({"action":"list"}).to_string()}),
            )
            .unwrap();
    }
    // Hold the permitted host at its audit boundary. Its peer must reject the
    // unavailable tool without ever requesting an audit, in either arrival order.
    let mut pending = std::collections::HashMap::new();
    for _ in 0..2 {
        let (headers, body, reply) = timeout(Duration::from_secs(30), requests.recv())
            .await?
            .unwrap();
        let name = body["model"].as_str().unwrap().to_owned();
        assert_eq!(headers["authorization"], format!("Bearer fixture-{name}"));
        assert!(pending.insert(name, (body, reply)).is_none());
    }
    let (audit, _hold) = pending.remove("left").unwrap();
    assert!(audit.to_string().contains("webhooks"));
    assert!(!audit.to_string().contains("fact-right"));
    left.kill().await?;
    let (body, reply) = pending.remove("right").unwrap();
    let result = body["input"]
        .as_array()
        .unwrap()
        .iter()
        .find(|v| v["type"] == "function_call_output")
        .unwrap();
    assert_eq!(result["call_id"], "same-call");
    assert!(
        result["output"]
            .to_string()
            .contains("unavailable in this conversation"),
        "{result}"
    );
    reply
        .send(json!({"type":"message","content":[{"type":"output_text","text":"peer-finished"}]}))
        .unwrap();
    let output = timeout(Duration::from_secs(30), right.wait_with_output()).await??;
    assert!(output.status.success());
    assert_eq!(String::from_utf8(output.stdout)?.trim(), "peer-finished");
    server.abort();
    Ok(())
}
