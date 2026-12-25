use super::*;
use reqwest::{
    StatusCode,
    header::{self, HeaderMap, HeaderValue},
};
use std::time::Duration;

pub(super) fn headers(key: String) -> Result<HeaderMap, header::InvalidHeaderValue> {
    let mut headers = HeaderMap::new();
    let mut auth = HeaderValue::from_str(&format!("Bearer {key}"))?;
    auth.set_sensitive(true);
    headers.insert(header::AUTHORIZATION, auth);
    for (variable, name) in [
        ("OPENAI_ORG_ID", "openai-organization"),
        ("OPENAI_PROJECT_ID", "openai-project"),
    ] {
        if let Ok(value) = std::env::var(variable)
            && !value.is_empty()
        {
            headers.insert(name, HeaderValue::from_str(&value)?);
        }
    }
    Ok(headers)
}

#[derive(Debug)]
pub(super) struct TransientFailure {
    message: String,
    retry_after: Option<Duration>,
}

impl std::fmt::Display for TransientFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}
impl std::error::Error for TransientFailure {}

pub(super) fn delay(error: &anyhow::Error) -> Option<Duration> {
    error.downcast_ref::<TransientFailure>()?.retry_after
}

pub(super) fn rejection(
    status: StatusCode,
    body: &Value,
    retry_after: Option<Duration>,
) -> anyhow::Error {
    let error = &body["error"];
    let code = error["code"].as_str().or_else(|| error["type"].as_str());
    if is_overflow_code(code) {
        return super::super::ContextOverflow.into();
    }
    let detail = error["message"]
        .as_str()
        .or_else(|| error.as_str())
        .unwrap_or("provider request failed");
    let message = format!("HTTP {status}: {detail}");
    if (status.is_server_error()
        || matches!(
            status,
            StatusCode::TOO_MANY_REQUESTS | StatusCode::REQUEST_TIMEOUT
        ))
        && code != Some("insufficient_quota")
    {
        TransientFailure {
            message,
            retry_after,
        }
        .into()
    } else {
        PermanentFailure(message).into()
    }
}

impl OpenAiLlm {
    pub(super) fn headers(&self) -> anyhow::Result<&HeaderMap> {
        self.headers
            .as_ref()
            .ok_or_else(|| PermanentFailure("Invalid OpenAI credential header".into()).into())
    }

    pub(super) async fn send(
        &self,
        path: &str,
        body: Option<&Value>,
    ) -> anyhow::Result<reqwest::Response> {
        let url = format!("{}/{path}", self.base);
        let request = match body {
            Some(data) => self.client.post(url).json(data),
            None => self.client.get(url),
        };
        let request = if body.is_some_and(|data| data["stream"] == true) {
            request.header(header::ACCEPT, "text/event-stream")
        } else {
            request
        };
        let response = request.headers(self.headers()?.clone()).send().await?;
        let status = response.status();
        if status.is_success() {
            return Ok(response);
        }
        let delay = response
            .headers()
            .get(header::RETRY_AFTER)
            .and_then(|v| v.to_str().ok())
            .and_then(retry_after);
        let error = response.json().await.unwrap_or_default();
        Err(rejection(status, &error, delay))
    }

    pub(super) async fn stream<T: serde::de::DeserializeOwned>(
        &self,
        path: &str,
        body: &Value,
    ) -> anyhow::Result<impl futures::Stream<Item = anyhow::Result<T>> + Unpin> {
        let response = self.send(path, Some(body)).await?;
        let events = sse_stream::SseStream::from_bytes_stream(response.bytes_stream());
        Ok(events
            .filter_map(|event| {
                std::future::ready(match event {
                    Ok(event) => event.data.filter(|s| !s.trim().is_empty()).map(Ok),
                    Err(error) => Some(Err(error)),
                })
            })
            .take_while(|data| {
                std::future::ready(!matches!(data, Ok(text) if text.trim()=="[DONE]"))
            })
            .map(|data| Ok(serde_json::from_str(&data?)?)))
    }
}
