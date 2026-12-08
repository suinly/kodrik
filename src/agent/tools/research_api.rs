use anyhow::{Context, ensure};
use reqwest::{Client, Url};
use serde::de::DeserializeOwned;
use serde_json::Value;
use std::time::Duration;

const MAX_BODY_BYTES: usize = 1024 * 1024;

pub(crate) fn client(timeout: Duration) -> anyhow::Result<Client> {
    Ok(Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .retry(reqwest::retry::never())
        .timeout(timeout)
        .user_agent(concat!("Kodrik/", env!("CARGO_PKG_VERSION")))
        .build()?)
}

#[derive(Clone)]
pub(crate) struct ResearchApi {
    base: Url,
    api_key: String,
    client: Client,
}

impl ResearchApi {
    pub(crate) fn new(base: &str, api_key: &str) -> anyhow::Result<Self> {
        let mut base =
            Url::parse(base).map_err(|_| anyhow::anyhow!("Invalid provider API base URL"))?;
        ensure!(
            matches!(base.scheme(), "http" | "https")
                && base.host_str().is_some()
                && base.username().is_empty()
                && base.password().is_none()
                && base.query().is_none()
                && base.fragment().is_none(),
            "Provider API base must be an HTTP(S) URL without credentials, query or fragment"
        );
        let has_version = base.path().trim_end_matches('/').ends_with("/v1");
        let mut path = base
            .path_segments_mut()
            .map_err(|_| anyhow::anyhow!("Invalid provider API path"))?;
        path.pop_if_empty();
        if !has_version {
            path.push("v1");
        }
        drop(path);
        Ok(Self {
            base,
            api_key: api_key.into(),
            client: client(Duration::from_secs(30))?,
        })
    }

    pub(crate) async fn post<T: DeserializeOwned>(
        &self,
        route: &[&str],
        body: Value,
    ) -> anyhow::Result<T> {
        let mut url = self.base.clone();
        url.path_segments_mut()
            .expect("validated HTTP base")
            .extend(route.iter().copied());
        let label = format!("Default provider /v1/{}", route.join("/"));
        let response = self
            .client
            .post(url)
            .bearer_auth(&self.api_key)
            .json(&body)
            .send()
            .await
            .map_err(|e| e.without_url())
            .with_context(|| format!("{label} request failed"))?;
        ensure!(
            response.status().is_success(),
            "{label} returned HTTP {}",
            response.status()
        );
        let body = bounded_body(response, &label).await?;
        serde_json::from_slice(&body).with_context(|| format!("Invalid {label} JSON response"))
    }
}

pub(crate) async fn bounded_body(
    mut response: reqwest::Response,
    provider: &str,
) -> anyhow::Result<Vec<u8>> {
    ensure!(
        response
            .content_length()
            .is_none_or(|n| n <= MAX_BODY_BYTES as u64),
        "{provider} response exceeds 1 MiB"
    );
    let mut body = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|e| e.without_url())
        .with_context(|| format!("Could not read {provider} response"))?
    {
        ensure!(
            body.len() + chunk.len() <= MAX_BODY_BYTES,
            "{provider} response exceeds 1 MiB"
        );
        body.extend_from_slice(&chunk);
    }
    Ok(body)
}
