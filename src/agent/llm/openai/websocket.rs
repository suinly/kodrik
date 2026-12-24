use super::*;
use futures::SinkExt;
use tokio::time::{Duration, timeout};
use tokio_tungstenite::{
    MaybeTlsStream, WebSocketStream, connect_async,
    tungstenite::{Message as Frame, client::IntoClientRequest},
};

pub(super) struct Connection {
    socket: WebSocketStream<MaybeTlsStream<tokio::net::TcpStream>>,
    previous: Option<(String, usize, [u8; 32])>,
}

// Retain a fingerprint, never a second copy of the conversation or files.
fn fingerprint(body: &Value, input: &[Value]) -> Sha256 {
    let mut hash = Sha256::new();
    for (key, value) in body.as_object().unwrap() {
        if key != "input" {
            serde_json::to_writer(&mut hash, &(key, value)).unwrap();
        }
    }
    for item in input {
        serde_json::to_writer(&mut hash, item).unwrap();
    }
    hash
}

fn continuation(body: &Value, response: &ResponseOutput) -> Option<(String, usize, [u8; 32])> {
    let id = response.id.clone()?;
    if body["prompt_cache_key"].is_null() || response.validate().is_err() {
        return None;
    }
    let input = body["input"].as_array()?;
    let mut hash = fingerprint(body, input);
    let mut calls = false;
    for item in &response.output {
        let projected = match item {
            ResponseItem::Reasoning {
                id,
                encrypted_content: Some(data),
            } => {
                json!({"type":"reasoning","id":id,"summary":[],"encrypted_content":data})
            }
            ResponseItem::FunctionCall {
                call_id,
                name,
                namespace: None,
                arguments,
            } => {
                calls = true;
                let arguments: Value = serde_json::from_str(arguments).ok()?;
                json!({"type":"function_call","call_id":call_id,"name":name,"arguments":arguments.to_string()})
            }
            ResponseItem::Message { content, .. } => {
                let mut text = String::new();
                for part in content {
                    let ResponseContent::OutputText { text: delta } = part else {
                        return None;
                    };
                    text.push_str(delta);
                }
                json!({"type":"message","role":"assistant","content":text})
            }
            _ => return None,
        };
        serde_json::to_writer(&mut hash, &projected).ok()?;
    }
    if !calls
        && response
            .output
            .iter()
            .any(|v| matches!(v, ResponseItem::Reasoning { .. }))
    {
        return None;
    }
    Some((
        id,
        input.len() + response.output.len(),
        hash.finalize().into(),
    ))
}

impl OpenAiLlm {
    pub(super) async fn websocket(
        &self,
        body: &Value,
        tx: Option<&mpsc::Sender<AgentEvent>>,
    ) -> anyhow::Result<Option<ResponseOutput>> {
        // Taking ownership ensures cancellation drops a socket with an outstanding response.
        let cached = self.socket.lock().await.take();
        let mut connection = if let Some(c) = cached {
            c
        } else {
            let url = format!("{}/responses", self.base).replacen("http", "ws", 1);
            let mut handshake = url.into_client_request()?;
            handshake.headers_mut().extend(self.headers()?.clone());
            let Ok(Ok((socket, _))) =
                timeout(Duration::from_secs(10), connect_async(handshake)).await
            else {
                return Ok(None);
            };
            Connection {
                socket,
                previous: None,
            }
        };
        let mut request = body.clone();
        request["type"] = json!("response.create");
        let input = body["input"]
            .as_array()
            .context("Missing responses input")?;
        if let Some((id, n, hash)) = connection.previous.take()
            && n < input.len()
            && fingerprint(body, &input[..n]).finalize()[..] == hash
        {
            request["previous_response_id"] = json!(id);
            request["input"] = json!(&input[n..]);
        }
        let socket = &mut connection.socket;
        if socket
            .send(Frame::Text(request.to_string().into()))
            .await
            .is_err()
        {
            return Ok(None);
        }
        let mut started = false;
        loop {
            let frame = timeout(Duration::from_secs(180), socket.next())
                .await
                .context("WebSocket response timed out")?
                .context("WebSocket ended before completion")??;
            let data = match frame {
                Frame::Text(text) => text,
                Frame::Close(_) => anyhow::bail!("WebSocket closed before completion"),
                _ => continue,
            };
            let event: StreamEvent = serde_json::from_str(&data)?;
            if !started
                && request.get("previous_response_id").is_some()
                && event.error_code() == Some("previous_response_not_found")
            {
                return Ok(None);
            }
            started |= !matches!(event, StreamEvent::Other);
            if let Some(response) = event.accept(tx).await? {
                connection.previous = continuation(body, &response);
                if connection.previous.is_some() {
                    *self.socket.lock().await = Some(connection);
                }
                return Ok(Some(response));
            }
        }
    }
}
