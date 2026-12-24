use anyhow::{Result, anyhow, ensure};
use reqwest::{Client, StatusCode, Url, header::WWW_AUTHENTICATE};
use serde::{Deserialize, de::DeserializeOwned};

pub(super) struct Metadata {
    pub issuer: String,
    pub cimd: bool,
    pub registration: Option<Url>,
    pub authorization_endpoint: Url,
    pub token_endpoint: Url,
    pub scopes: Vec<String>,
    pub auth_methods: Vec<String>,
}

#[derive(Deserialize)]
struct ProtectedResource {
    resource: String,
    authorization_servers: Vec<String>,
    #[serde(default)]
    scopes_supported: Vec<String>,
}

#[derive(Deserialize)]
struct AuthorizationServer {
    issuer: String,
    authorization_endpoint: String,
    token_endpoint: String,
    code_challenge_methods_supported: Vec<String>,
    #[serde(default)]
    client_id_metadata_document_supported: bool,
    registration_endpoint: Option<String>,
    #[serde(default)]
    token_endpoint_auth_methods_supported: Vec<String>,
}

pub(super) async fn discover(
    http: &Client,
    resource: &Url,
    issuer: Option<&str>,
) -> Result<Metadata> {
    super::validate_url(resource).map_err(|_| anyhow!("Invalid OAuth resource URL"))?;
    let response = http
        .post(resource.clone())
        .header(
            reqwest::header::ACCEPT,
            "application/json, text/event-stream",
        )
        .json(&serde_json::json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": {
                "protocolVersion": "2025-11-25",
                "capabilities": {},
                "clientInfo": { "name": "kodrik", "version": env!("CARGO_PKG_VERSION") }
            }
        }))
        .send()
        .await
        .map_err(|_| anyhow!("OAuth resource probe failed"))?;
    let challenge = if response.status() == StatusCode::UNAUTHORIZED {
        bearer(
            response
                .headers()
                .get_all(WWW_AUTHENTICATE)
                .iter()
                .map(|h| h.as_bytes()),
        )?
        .unwrap_or_default()
    } else {
        Challenge::default()
    };
    drop(response);
    discover_with(http, resource, issuer, challenge).await
}

pub(super) async fn discover_challenge(
    http: &Client,
    resource: &Url,
    issuer: Option<&str>,
    header: &str,
) -> Result<Metadata> {
    super::validate_url(resource).map_err(|_| anyhow!("Invalid OAuth resource URL"))?;
    discover_with(http, resource, issuer, parse_challenge(header)?).await
}

pub(super) fn challenge_scopes(header: &str) -> Result<Vec<String>> {
    Ok(parse_challenge(header)?.scopes)
}

fn parse_challenge(header: &str) -> Result<Challenge> {
    bearer(std::iter::once(header.as_bytes()))?.ok_or_else(|| anyhow!("Missing Bearer challenge"))
}

async fn discover_with(
    http: &Client,
    resource: &Url,
    issuer: Option<&str>,
    challenge: Challenge,
) -> Result<Metadata> {
    let locations = match challenge.metadata {
        Some(location) => vec![checked_url(&location)?],
        None => resource_locations(resource),
    };
    let protected: ProtectedResource = fetch(http, locations).await?;
    let selected = protected.select(resource, issuer)?;
    authorization_server(http, selected, protected.scopes(challenge.scopes)).await
}

pub(super) async fn authorization_server(
    http: &Client,
    issuer: &str,
    scopes: Vec<String>,
) -> Result<Metadata> {
    let server: AuthorizationServer = fetch(http, server_locations(issuer)?).await?;
    server.finish(issuer, scopes)
}

fn checked_url(value: &str) -> Result<Url> {
    let url = Url::parse(value).map_err(|_| anyhow!("Invalid OAuth URL"))?;
    super::validate_url(&url).map_err(|_| anyhow!("Invalid OAuth URL"))?;
    Ok(url)
}

fn server_url(value: &str) -> Result<Url> {
    let url = checked_url(value)?;
    // checked_url already limits HTTP to loopback IPs for local test fixtures.
    ensure!(
        cfg!(test) || url.scheme() == "https",
        "OAuth server URL must use HTTPS"
    );
    Ok(url)
}

impl ProtectedResource {
    fn scopes(&self, challenge: Vec<String>) -> Vec<String> {
        if challenge.is_empty() {
            self.scopes_supported.clone()
        } else {
            challenge
        }
    }

    fn select<'a>(&'a self, resource: &Url, configured: Option<&str>) -> Result<&'a str> {
        ensure!(
            self.resource == resource.as_str(),
            "OAuth resource mismatch"
        );
        self.authorization_servers
            .iter()
            .find(|s| configured.is_none_or(|i| i == s.as_str()))
            .map(String::as_str)
            .ok_or_else(|| anyhow!("No matching advertised OAuth issuer"))
    }
}

impl AuthorizationServer {
    fn finish(self, issuer: &str, scopes: Vec<String>) -> Result<Metadata> {
        ensure!(self.issuer == issuer, "OAuth issuer mismatch");
        ensure!(
            self.code_challenge_methods_supported
                .iter()
                .any(|m| m == "S256"),
            "OAuth server does not advertise S256 PKCE"
        );
        Ok(Metadata {
            issuer: self.issuer,
            cimd: self.client_id_metadata_document_supported,
            registration: self
                .registration_endpoint
                .as_deref()
                .map(server_url)
                .transpose()?,
            authorization_endpoint: server_url(&self.authorization_endpoint)?,
            token_endpoint: server_url(&self.token_endpoint)?,
            scopes,
            auth_methods: self.token_endpoint_auth_methods_supported,
        })
    }
}

fn at_path(base: &Url, path: &str) -> Url {
    let mut url = base.clone();
    url.set_query(None);
    url.set_path(path);
    url
}

fn resource_locations(resource: &Url) -> Vec<Url> {
    const ROOT: &str = "/.well-known/oauth-protected-resource";
    let mut urls = Vec::new();
    if resource.path() != "/" {
        urls.push(at_path(resource, &format!("{ROOT}{}", resource.path())));
    }
    urls.push(at_path(resource, ROOT));
    urls
}

fn server_locations(issuer: &str) -> Result<Vec<Url>> {
    let base = server_url(issuer)?;
    ensure!(base.query().is_none(), "OAuth issuer must not have a query");
    let path = base.path().trim_end_matches('/');
    let mut urls = vec![at_path(
        &base,
        &format!("/.well-known/oauth-authorization-server{path}"),
    )];
    if !path.is_empty() {
        urls.push(at_path(
            &base,
            &format!("/.well-known/openid-configuration{path}"),
        ));
    }
    urls.push(at_path(
        &base,
        &format!("{path}/.well-known/openid-configuration"),
    ));
    Ok(urls)
}

async fn fetch<T: DeserializeOwned>(http: &Client, urls: Vec<Url>) -> Result<T> {
    const LIMIT: usize = 256 * 1024;
    for url in urls {
        let mut response = http
            .get(url)
            .send()
            .await
            .map_err(|_| anyhow!("OAuth metadata request failed"))?;
        // Never bypass a malformed or mismatched document by trying another location.
        if response.status().is_client_error() {
            continue;
        }
        ensure!(
            response.status() == StatusCode::OK,
            "OAuth metadata request failed"
        );
        ensure!(
            response.content_length().unwrap_or(0) <= LIMIT as u64,
            "OAuth metadata too large"
        );
        let mut body = Vec::new();
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(|_| anyhow!("OAuth metadata read failed"))?
        {
            ensure!(
                chunk.len() <= LIMIT - body.len(),
                "OAuth metadata too large"
            );
            body.extend_from_slice(&chunk);
        }
        return serde_json::from_slice(&body).map_err(|_| anyhow!("Invalid OAuth metadata"));
    }
    Err(anyhow!("OAuth metadata unavailable"))
}

#[derive(Default)]
struct Challenge {
    metadata: Option<String>,
    scopes: Vec<String>,
}

// Commas separate both challenges and parameters, except inside quoted strings.
fn bearer<'a>(headers: impl Iterator<Item = &'a [u8]>) -> Result<Option<Challenge>> {
    let mut first = None;
    for header in headers {
        let Ok(value) = std::str::from_utf8(header) else {
            continue;
        };
        let mut current: Option<Challenge> = None;
        let mut quoted = false;
        let mut escaped = false;
        let mut start = 0;
        for (i, ch) in value.char_indices().chain([(value.len(), ',')]) {
            if escaped {
                escaped = false;
            } else if quoted && ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                quoted = !quoted;
            } else if ch == ',' && !quoted {
                let mut part = value[start..i].trim();
                start = i + 1;
                let end = part.find([' ', '\t', '=']).unwrap_or(part.len());
                let rest = part[end..].trim_start();
                if part.is_empty() {
                    continue;
                }
                if !rest.starts_with('=') {
                    if let Some(challenge) = current.take() {
                        if challenge.metadata.is_some() {
                            return Ok(Some(challenge));
                        }
                        first.get_or_insert(challenge);
                    }
                    current = part[..end]
                        .eq_ignore_ascii_case("Bearer")
                        .then(Challenge::default);
                    part = rest;
                }
                if let Some(challenge) = &mut current {
                    challenge.parameter(part)?;
                }
            }
        }
        ensure!(!quoted, "Invalid OAuth challenge");
        if let Some(challenge) = current {
            if challenge.metadata.is_some() {
                return Ok(Some(challenge));
            }
            first.get_or_insert(challenge);
        }
    }
    Ok(first)
}

impl Challenge {
    fn parameter(&mut self, part: &str) -> Result<()> {
        let Some((name, raw)) = part.split_once('=') else {
            return Ok(());
        };
        let name = name.trim();
        let raw = raw.trim();
        let value = if let Some(inner) = raw.strip_prefix('"').and_then(|v| v.strip_suffix('"')) {
            let mut chars = inner.chars();
            let mut value = String::new();
            while let Some(ch) = chars.next() {
                if ch == '\\' {
                    value.push(
                        chars
                            .next()
                            .ok_or_else(|| anyhow!("Invalid OAuth challenge"))?,
                    );
                } else {
                    ensure!(ch != '"', "Invalid OAuth challenge");
                    value.push(ch);
                }
            }
            value
        } else {
            raw.to_owned()
        };
        if name.eq_ignore_ascii_case("resource_metadata") {
            ensure!(self.metadata.is_none(), "Duplicate OAuth metadata location");
            self.metadata = Some(value);
        } else if name.eq_ignore_ascii_case("scope") {
            ensure!(self.scopes.is_empty(), "Duplicate OAuth scope");
            self.scopes = value.split_ascii_whitespace().map(str::to_owned).collect();
            ensure!(!self.scopes.is_empty(), "Empty OAuth scope");
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn challenge_requires_bearer_and_keeps_scope_order() {
        assert!(challenge_scopes("Basic realm=example").is_err());
        assert!(challenge_scopes("Bearer scope=\"\", scope=other").is_err());
        assert!(
            challenge_scopes("Bearer error=invalid_token")
                .unwrap()
                .is_empty()
        );
        assert_eq!(
            challenge_scopes(
                r#"Basic realm="a,b", Bearer error="insufficient_scope", scope="write read""#
            )
            .unwrap(),
            ["write", "read"]
        );
    }

    #[tokio::test]
    async fn initialize_probe_and_direct_challenge_use_resource_scopes() {
        use axum::{
            Json, Router,
            http::HeaderMap,
            routing::{get, post},
        };
        use std::sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        };

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let resource = Url::parse(&format!("{base}/mcp")).unwrap();
        let protected = serde_json::json!({
            "resource": resource.as_str(),
            "authorization_servers": [&base],
            "scopes_supported": ["resource"]
        });
        let server = serde_json::json!({
            "issuer": &base,
            "authorization_endpoint": format!("{base}/authorize"),
            "token_endpoint": format!("{base}/token"),
            "registration_endpoint": format!("{base}/register"),
            "client_id_metadata_document_supported": true,
            "code_challenge_methods_supported": ["S256"],
            "scopes_supported": ["ignored"]
        });
        let probes = Arc::new(AtomicUsize::new(0));
        let count = probes.clone();
        let location = format!("Bearer resource_metadata=\"{base}/metadata\"");
        let app = Router::new()
            .route(
                "/mcp",
                post(
                    move |headers: HeaderMap, Json(body): Json<serde_json::Value>| {
                        let location = location.clone();
                        let count = count.clone();
                        async move {
                            count.fetch_add(1, Ordering::SeqCst);
                            assert_eq!(headers["accept"], "application/json, text/event-stream");
                            assert_eq!(body["method"], "initialize");
                            assert_eq!(body["params"]["protocolVersion"], "2025-11-25");
                            (StatusCode::UNAUTHORIZED, [(WWW_AUTHENTICATE, location)])
                        }
                    },
                ),
            )
            .route(
                "/metadata",
                get(move || std::future::ready(Json(protected))),
            )
            .route(
                "/.well-known/oauth-authorization-server",
                get(move || std::future::ready(Json(server))),
            );
        let task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let http = Client::builder().no_proxy().build().unwrap();
        let metadata = discover(&http, &resource, None).await.unwrap();
        assert_eq!(metadata.scopes, ["resource"]);
        assert_eq!(metadata.issuer, base);
        assert!(metadata.cimd);
        assert_eq!(metadata.registration.unwrap().path(), "/register");
        let header = format!("Bearer resource_metadata=\"{base}/metadata\", scope=\"read write\"");
        let metadata = discover_challenge(&http, &resource, Some(&base), &header)
            .await
            .unwrap();
        assert_eq!(metadata.scopes, ["read", "write"]);
        assert_eq!(probes.load(Ordering::SeqCst), 1);
        task.abort();
    }

    #[test]
    fn selects_one_bearer_challenge_without_mixing_parameters() {
        let headers = [
            br#"Basic realm="a,b", Bearer scope="old""#.as_slice(),
            br#"bEaReR realm="a\",b", SCOPE = "read write", resource_metadata="https://example.org/a,b?x=y", Basic scope="other""#,
        ];
        let challenge = bearer(headers.into_iter()).unwrap().unwrap();
        assert_eq!(
            challenge.metadata.as_deref(),
            Some("https://example.org/a,b?x=y")
        );
        assert_eq!(challenge.scopes, ["read", "write"]);
        assert!(bearer([b"Bearer scope=one, scope=two".as_slice()].into_iter()).is_err());
    }

    #[test]
    fn well_known_order_preserves_encoded_paths() {
        let resource = Url::parse("https://example.org/a%2Fb/mcp?x=1").unwrap();
        assert_eq!(
            resource_locations(&resource)
                .iter()
                .map(Url::as_str)
                .collect::<Vec<_>>(),
            [
                "https://example.org/.well-known/oauth-protected-resource/a%2Fb/mcp",
                "https://example.org/.well-known/oauth-protected-resource",
            ]
        );
        assert_eq!(
            server_locations("https://example.org/tenant/")
                .unwrap()
                .iter()
                .map(Url::as_str)
                .collect::<Vec<_>>(),
            [
                "https://example.org/.well-known/oauth-authorization-server/tenant",
                "https://example.org/.well-known/openid-configuration/tenant",
                "https://example.org/tenant/.well-known/openid-configuration",
            ]
        );
        assert_eq!(server_locations("https://example.org").unwrap().len(), 2);
        assert_eq!(
            resource_locations(&Url::parse("https://example.org").unwrap()).len(),
            1
        );
    }

    #[test]
    fn exact_resource_and_advertised_issuer_only() {
        let resource = Url::parse("https://example.org/mcp").unwrap();
        let mut protected = ProtectedResource {
            resource: resource.to_string(),
            authorization_servers: vec!["https://a.example".into(), "https://b.example".into()],
            scopes_supported: vec![],
        };
        assert_eq!(
            protected.select(&resource, None).unwrap(),
            "https://a.example"
        );
        assert_eq!(
            protected
                .select(&resource, Some("https://b.example"))
                .unwrap(),
            "https://b.example"
        );
        assert!(
            protected
                .select(&resource, Some("https://a.example/"))
                .is_err()
        );
        protected.resource.push('/');
        assert!(protected.select(&resource, None).is_err());
    }

    fn server() -> AuthorizationServer {
        serde_json::from_str(
            r#"{
            "issuer":"https://example.org",
            "authorization_endpoint":"https://example.org/authorize",
            "token_endpoint":"https://example.org/token",
            "code_challenge_methods_supported":["S256"],
            "scopes_supported":["default"]
        }"#,
        )
        .unwrap()
    }

    #[test]
    fn validates_server_and_ignores_server_scopes() {
        let issuer = "https://example.org";
        let metadata = server().finish(issuer, vec![]).unwrap();
        assert!(metadata.scopes.is_empty());
        assert_eq!(metadata.issuer, issuer);
        assert!(!metadata.cimd);
        assert!(metadata.registration.is_none());
        assert!(metadata.auth_methods.is_empty());
        let mut input = server();
        input
            .token_endpoint_auth_methods_supported
            .push("none".into());
        let metadata = input.finish(issuer, vec!["read".into()]).unwrap();
        assert_eq!(metadata.scopes, ["read"]);
        assert_eq!(metadata.auth_methods, ["none"]);
        assert!(server().finish("https://example.org/", vec![]).is_err());
        let mut input = server();
        input.code_challenge_methods_supported = vec!["plain".into()];
        assert!(input.finish(issuer, vec![]).is_err());
        let mut input = server();
        input.token_endpoint = "http://example.org/token".into();
        assert!(input.finish(issuer, vec![]).is_err());
        let mut input = server();
        input.registration_endpoint = Some("http://example.org/register".into());
        assert!(input.finish(issuer, vec![]).is_err());
        assert!(server_locations("http://example.org").is_err());
    }
}
