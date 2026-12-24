use super::{McpOAuth, Result, Store, Url};
use futures::stream::BoxStream;
use reqwest::header::{HeaderName, HeaderValue};
use rmcp::{
    model::ClientJsonRpcMessage,
    transport::streamable_http_client::{
        SseError, StreamableHttpClient, StreamableHttpError, StreamableHttpPostResponse,
    },
};
use std::{collections::HashMap, sync::Arc};
type Headers = HashMap<HeaderName, HeaderValue>;
type Error = StreamableHttpError<reqwest::Error>;
type Stream = BoxStream<'static, Result<sse_stream::Sse, SseError>>;
#[derive(Clone)]
pub(crate) struct Client {
    http: reqwest::Client,
    oauth: Option<Arc<(Store, reqwest::Client, tokio::sync::Mutex<()>)>>,
}
impl Client {
    pub(crate) fn new(
        http: reqwest::Client,
        server: &str,
        url: &Url,
        oauth: Option<&McpOAuth>,
        remote: Option<&str>,
    ) -> Result<Self> {
        let oauth = if let Some(config) = oauth {
            let mut store = Store::new(server, url, config, remote)?;
            store.pinned = Some(store.load()?.login_id);
            Some(Arc::new((
                store,
                super::http()?,
                tokio::sync::Mutex::new(()),
            )))
        } else {
            None
        };
        Ok(Self { http, oauth })
    }
    async fn auth(&self, uri: &str) -> Result<Option<String>, Error> {
        let Some(inner) = &self.oauth else {
            return Ok(None);
        };
        let (store, http, mutex) = inner.as_ref();
        if uri != store.resource {
            return Err(Error::UnexpectedServerResponse(
                "MCP OAuth resource mismatch".into(),
            ));
        }
        let _guard = mutex.lock().await;
        store.token(http).await.map(Some).map_err(|_| {
            Error::UnexpectedServerResponse(
                "MCP OAuth credentials unavailable; check configuration or log in again".into(),
            )
        })
    }

    fn transport_error(&self, error: Error) -> Error {
        let Some(inner) = &self.oauth else {
            return error;
        };
        login_error(error, |header| inner.0.record_challenge(header))
    }
}

fn login_error(error: Error, record: impl FnOnce(&str) -> Result<()>) -> Error {
    let header = match &error {
        Error::AuthRequired(e) => Some(e.www_authenticate_header.as_str()),
        Error::InsufficientScope(e) => Some(e.www_authenticate_header.as_str()),
        Error::Client(e) if e.status() == Some(reqwest::StatusCode::UNAUTHORIZED) => None,
        _ => return error,
    };
    let saved = header.is_some_and(|header| {
        header.len() <= 8192
            && super::discovery::challenge_scopes(header).is_ok()
            && record(header).is_ok()
    });
    // Never expose the challenge or storage error, or replay the rejected request.
    Error::UnexpectedServerResponse(if saved {
        "MCP OAuth authorization required; run kodrik mcp login for this server, then restart Kodrik".into()
    } else {
        "MCP OAuth authorization required; no challenge saved. Run kodrik mcp login for this server, then restart Kodrik".into()
    })
}
impl StreamableHttpClient for Client {
    type Error = reqwest::Error;
    async fn post_message(
        &self,
        uri: Arc<str>,
        message: ClientJsonRpcMessage,
        session: Option<Arc<str>>,
        _: Option<String>,
        headers: Headers,
    ) -> Result<StreamableHttpPostResponse, Error> {
        let auth = self.auth(&uri).await?;
        self.http
            .post_message(uri, message, session, auth, headers)
            .await
            .map_err(|e| self.transport_error(e))
    }
    async fn post_message_with_max_sse_event_size(
        &self,
        uri: Arc<str>,
        message: ClientJsonRpcMessage,
        session: Option<Arc<str>>,
        _: Option<String>,
        headers: Headers,
        max: usize,
    ) -> Result<StreamableHttpPostResponse, Error> {
        let auth = self.auth(&uri).await?;
        self.http
            .post_message_with_max_sse_event_size(uri, message, session, auth, headers, max)
            .await
            .map_err(|e| self.transport_error(e))
    }
    async fn get_stream(
        &self,
        uri: Arc<str>,
        session: Option<Arc<str>>,
        last: Option<String>,
        _: Option<String>,
        headers: Headers,
    ) -> Result<Stream, Error> {
        let auth = self.auth(&uri).await?;
        self.http
            .get_stream(uri, session, last, auth, headers)
            .await
            .map_err(|e| self.transport_error(e))
    }
    async fn get_stream_with_max_sse_event_size(
        &self,
        uri: Arc<str>,
        session: Option<Arc<str>>,
        last: Option<String>,
        _: Option<String>,
        headers: Headers,
        max: usize,
    ) -> Result<Stream, Error> {
        let auth = self.auth(&uri).await?;
        self.http
            .get_stream_with_max_sse_event_size(uri, session, last, auth, headers, max)
            .await
            .map_err(|e| self.transport_error(e))
    }
    async fn delete_session(
        &self,
        uri: Arc<str>,
        session: Arc<str>,
        _: Option<String>,
        headers: Headers,
    ) -> Result<(), Error> {
        let auth = self.auth(&uri).await?;
        self.http
            .delete_session(uri, session, auth, headers)
            .await
            .map_err(|e| self.transport_error(e))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rmcp::transport::streamable_http_client::{AuthRequiredError, InsufficientScopeError};

    #[test]
    fn saves_exact_challenge_without_exposing_it() {
        let header = r#"Bearer error="insufficient_scope", scope="read write""#;
        for error in [
            Error::AuthRequired(AuthRequiredError::new(header.into())),
            Error::InsufficientScope(InsufficientScopeError::new(header.into(), None)),
        ] {
            let mut saved = None;
            let error = login_error(error, |value| {
                saved = Some(value.to_owned());
                Ok(())
            });
            assert_eq!(saved.as_deref(), Some(header));
            assert!(error.to_string().contains("kodrik mcp login"));
            assert!(!format!("{error:?}").contains("read write"));
        }
    }

    #[test]
    fn rejects_invalid_and_oversized_challenges() {
        for header in [
            "Basic realm=example".to_owned(),
            "Bearer scope=\"unfinished".to_owned(),
            format!("Bearer scope={}", "x".repeat(8192)),
        ] {
            let error = Error::AuthRequired(AuthRequiredError::new(header));
            let error = login_error(error, |_| panic!("unexpected challenge write"));
            assert!(error.to_string().contains("no challenge saved"));
        }
    }
}
