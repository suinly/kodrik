mod discovery;
mod transport;
use crate::config::{McpOAuth, McpServerConfig};
use anyhow::{Context, Result, ensure};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use reqwest::Url;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{collections::HashMap, path::PathBuf, time::Duration};
use subtle::ConstantTimeEq;
pub(crate) use transport::Client;

#[derive(clap::Args)]
pub struct Args {
    #[command(subcommand)]
    action: Action,
    /// Use [remote.mcp] instead of [mcp]
    #[arg(long, global = true)]
    remote: bool,
    /// Custom file containing [remote.mcp]
    #[arg(long, global = true, requires = "remote")]
    remote_config: Option<PathBuf>,
}
#[derive(clap::Subcommand)]
enum Action {
    /// Authorize a configured server in a browser
    Login {
        server: String,
        /// Paste the redirect URL instead of opening a local listener
        #[arg(long)]
        manual: bool,
    },
    /// Forget local tokens (does not revoke them at the issuer)
    Logout { server: String },
}

fn validate_url(url: &Url) -> Result<()> {
    ensure!(
        (url.scheme() == "https"
            || (url.scheme() == "http" && matches!(url.host_str(), Some("127.0.0.1" | "[::1]"))))
            && url.host_str().is_some()
            && url.username().is_empty()
            && url.password().is_none()
            && url.fragment().is_none(),
        "OAuth requires HTTPS or loopback HTTP without credentials or fragments"
    );
    Ok(())
}
pub(crate) fn validate(
    oauth: &McpOAuth,
    resource: &Url,
    headers: &HashMap<String, String>,
) -> Result<()> {
    validate_url(resource)?;
    ensure!(
        !headers
            .keys()
            .any(|k| k.eq_ignore_ascii_case("authorization") || k.eq_ignore_ascii_case("host")),
        "OAuth conflicts with custom Authorization or Host headers"
    );
    ensure!(
        (oauth.client_id.is_empty() || !oauth.client_id.trim().is_empty())
            && !oauth.client_id.chars().any(char::is_control)
            && oauth.redirect_port > 0
            && oauth.scopes.iter().all(|s| !s.is_empty()
                && s.bytes()
                    .all(|b| b.is_ascii_graphic() && b != b'"' && b != b'\\')),
        "Invalid MCP OAuth client, port or scopes"
    );
    if let Some(base) = &oauth.hosted_base_url {
        let url = Url::parse(base).context("Invalid hosted_base_url")?;
        validate_url(&url)?;
        ensure!(
            url.scheme() == "https"
                && url.query().is_none()
                && url.as_str().trim_end_matches('/') == base.trim_end_matches('/')
                && !base.contains('@')
                && oauth.redirect_port >= 1024,
            "hosted_base_url requires a canonical HTTPS URL without credentials, query or fragment and redirect_port >= 1024"
        );
    }
    if let Some(issuer) = &oauth.issuer {
        validate_url(&Url::parse(issuer)?)?;
    }
    if let Some(env) = &oauth.client_secret_env {
        ensure!(
            oauth.issuer.is_some()
                && !oauth.client_id.is_empty()
                && oauth.hosted_base_url.is_none()
                && !env.is_empty()
                && env.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_'),
            "client_secret_env requires an explicit issuer and an environment variable name"
        );
    }
    Ok(())
}

pub async fn run(args: Args) -> Result<()> {
    let (server, login, manual) = match args.action {
        Action::Login { server, manual } => (server, true, manual),
        Action::Logout { server } => (server, false, false),
    };
    let (servers, profile) = if args.remote {
        let path = args
            .remote_config
            .unwrap_or(crate::config::data_dir()?.join("config.toml"));
        let config = crate::remote::config::RemoteConfig::load(&path)?;
        let profile = config.oauth_profile()?;
        (config.mcp, Some(profile))
    } else {
        (
            crate::config::Config::load()
                .map_err(|_| anyhow::anyhow!("Cannot read config.toml"))?
                .mcp,
            None,
        )
    };
    let McpServerConfig::Http {
        url,
        headers,
        oauth,
    } = servers.get(&server).context("Unknown MCP server")?;
    let oauth = oauth.as_ref().context("MCP OAuth is not configured")?;
    let resource = Url::parse(url)?;
    validate(oauth, &resource, headers)?;
    let store = Store::new(&server, &resource, oauth, profile.as_deref())?;
    if !login {
        let _lock = store.lock()?;
        ensure!(
            !super::setup::missing(&store.path)?,
            "No matching OAuth credentials"
        );
        std::fs::remove_file(&store.path)?;
        eprintln!("Local MCP credentials removed. Restart Kodrik.");
        return Ok(());
    }
    let http = http()?;
    let previous = if super::setup::missing(&store.path)? {
        None
    } else {
        Some(store.load()?)
    };
    let issuer = oauth.issuer.as_deref();
    let metadata = match previous.as_ref().and_then(|s| s.challenge.as_deref()) {
        Some(header) => discovery::discover_challenge(&http, &resource, issuer, header).await?,
        None => discovery::discover(&http, &resource, issuer).await?,
    };
    let grant = Grant::resolve(
        &http,
        &resource,
        oauth,
        metadata,
        previous.as_ref().map(|s| &s.grant),
    )
    .await?;
    let listener = if manual {
        None
    } else {
        Some(
            tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, oauth.redirect_port))
                .await
                .context("Cannot bind OAuth callback port; try --manual")?,
        )
    };
    let state = if manual {
        random()?
    } else {
        grant.state(oauth.redirect_port)?
    };
    let verifier = random()?;
    let url = grant.authorization(&state, &verifier);
    eprintln!("Open this URL in a browser to authorize the MCP server:\n{url}");
    let code = if let Some(listener) = listener {
        tokio::time::timeout(Duration::from_secs(300), callback(listener, &state))
            .await
            .context("OAuth login expired")??
    } else {
        let start = std::time::Instant::now();
        let input = rpassword::prompt_password("Paste the full redirect URL (hidden): ")?;
        ensure!(
            start.elapsed() < Duration::from_secs(300),
            "OAuth login expired"
        );
        manual_callback(&input, &grant.redirect, &state)?
    };
    let _lock = store.lock()?;
    let tokens = grant
        .exchange(
            &http,
            oauth,
            &[
                ("grant_type", "authorization_code"),
                ("code", &code),
                ("code_verifier", &verifier),
                ("redirect_uri", &grant.redirect),
            ],
        )
        .await?;
    store.save(&Session {
        login_id: uuid::Uuid::new_v4(),
        challenge: None,
        grant,
        tokens,
    })?;
    eprintln!("MCP login complete. Restart Kodrik.");
    Ok(())
}
fn http() -> Result<reqwest::Client> {
    Ok(reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .retry(reqwest::retry::never())
        .timeout(Duration::from_secs(15))
        .build()?)
}
fn random() -> Result<String> {
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes).map_err(|_| anyhow::anyhow!("Cannot generate OAuth randomness"))?;
    Ok(URL_SAFE_NO_PAD.encode(bytes))
}

async fn callback(listener: tokio::net::TcpListener, state: &str) -> Result<String> {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let host = listener.local_addr()?.to_string();
    loop {
        let (mut socket, _) = listener.accept().await?;
        let mut bytes = Vec::new();
        let read = tokio::time::timeout(Duration::from_secs(5), async {
            let mut chunk = [0; 1024];
            while bytes.len() < 8192 && !bytes.windows(4).any(|w| w == b"\r\n\r\n") {
                let n = socket.read(&mut chunk).await?;
                if n == 0 {
                    break;
                }
                bytes.extend_from_slice(&chunk[..n]);
            }
            Ok::<_, std::io::Error>(())
        })
        .await;
        let result = if matches!(read, Ok(Ok(()))) {
            parse_callback(&bytes, &host, state)
        } else {
            None
        };
        let status = if matches!(result, Some(Ok(_))) {
            "200 OK"
        } else {
            "400 Bad Request"
        };
        let reply = format!(
            "HTTP/1.1 {status}\r\nCache-Control: no-store\r\nReferrer-Policy: no-referrer\r\nConnection: close\r\nContent-Type: text/plain\r\n\r\nReturn to Kodrik."
        );
        let _ = socket.write_all(reply.as_bytes()).await;
        if let Some(result) = result {
            return result;
        }
    }
}
fn parse_callback(bytes: &[u8], host: &str, state: &str) -> Option<Result<String>> {
    let (head, _) = std::str::from_utf8(bytes).ok()?.split_once("\r\n\r\n")?;
    let mut lines = head.split("\r\n");
    let target = lines
        .next()?
        .strip_prefix("GET ")?
        .strip_suffix(" HTTP/1.1")?;
    if !target.starts_with("/callback?")
        || lines
            .filter_map(|l| l.split_once(':'))
            .filter(|(k, _)| k.eq_ignore_ascii_case("host"))
            .map(|(_, v)| v.trim())
            .collect::<Vec<_>>()
            != [host]
    {
        return None;
    }
    let url = Url::parse(&format!("http://{host}{target}")).ok()?;
    callback_code(&url, state)
}
fn manual_callback(input: &str, redirect: &str, state: &str) -> Result<String> {
    let input = input.trim();
    ensure!(
        input.len() <= 8192
            && input
                .split_once('?')
                .is_some_and(|(base, _)| base == redirect),
        "Invalid redirect URL"
    );
    let url = Url::parse(input).map_err(|_| anyhow::anyhow!("Invalid redirect URL"))?;
    callback_code(&url, state).context("Invalid OAuth response or state")?
}
fn callback_code(url: &Url, state: &str) -> Option<Result<String>> {
    if url.fragment().is_some() {
        return None;
    }
    let mut params = HashMap::new();
    for (key, value) in url.query_pairs() {
        if params.insert(key, value).is_some() {
            return None;
        }
    }
    if !bool::from(params.get("state")?.as_bytes().ct_eq(state.as_bytes())) {
        return None;
    }
    if params.contains_key("error") {
        return Some(Err(anyhow::anyhow!("OAuth authorization denied")));
    }
    Some(
        params
            .remove("code")
            .filter(|c| !c.trim().is_empty() && !c.chars().any(char::is_control))
            .map(|c| c.into_owned())
            .context("Missing authorization code"),
    )
}

#[derive(Serialize, Deserialize)]
struct Grant {
    #[serde(default)]
    client_id: String,
    #[serde(default)]
    issuer: String,
    resource: String,
    authorization: String,
    endpoint: String,
    redirect: String,
    scope: String,
    basic: bool,
}
impl Grant {
    async fn resolve(
        http: &reqwest::Client,
        resource: &Url,
        oauth: &McpOAuth,
        metadata: discovery::Metadata,
        previous: Option<&Grant>,
    ) -> Result<Self> {
        let cimd = metadata.cimd;
        let registration = metadata.registration.clone();
        let mut grant = Self::new(resource, oauth, metadata)?;
        if !oauth.client_id.is_empty() {
            return Ok(grant);
        }
        let client = oauth
            .hosted_base_url
            .as_deref()
            .map(|base| format!("{}/client.json", base.trim_end_matches('/')));
        if cimd && let Some(id) = &client {
            grant.client_id = id.clone();
        } else if let Some(old) = previous.filter(|old| {
            old.issuer == grant.issuer
                && old.redirect == grant.redirect
                && !old.client_id.is_empty()
                && client.as_deref() != Some(old.client_id.as_str())
        }) {
            grant.client_id = old.client_id.clone();
        } else {
            let endpoint = registration.context(if cimd {
                "Set hosted_base_url for client metadata or provide a registered client_id"
            } else {
                "Server requires a registered client_id"
            })?;
            let mut request = serde_json::json!({"client_name":"Kodrik", "redirect_uris":[grant.redirect], "token_endpoint_auth_method":"none", "grant_types":["authorization_code","refresh_token"], "response_types":["code"]});
            if !grant.scope.is_empty() {
                request["scope"] = grant.scope.clone().into();
            }
            let response = http
                .post(endpoint)
                .json(&request)
                .send()
                .await
                .map_err(|_| anyhow::anyhow!("OAuth registration failed"))?;
            ensure!(
                response.status() == reqwest::StatusCode::CREATED,
                "OAuth registration rejected ({})",
                response.status()
            );
            let data: serde_json::Value = serde_json::from_slice(&response_body(response).await?)
                .context("Invalid registration response")?;
            ensure!(
                data["token_endpoint_auth_method"] == "none"
                    && data["redirect_uris"] == request["redirect_uris"]
                    && data["client_secret"].is_null(),
                "Expected public OAuth client registration with the requested redirect URI"
            );
            grant.client_id = data["client_id"]
                .as_str()
                .filter(|v| !v.trim().is_empty() && !v.chars().any(char::is_control))
                .context("Missing or invalid registered client ID")?
                .to_owned();
        }
        Ok(grant)
    }
    fn state(&self, port: u16) -> Result<String> {
        let mut state = random()?;
        if self.redirect.starts_with("https://") {
            ensure!(
                port >= 1024,
                "Hosted callback requires redirect_port >= 1024"
            );
            state.push_str(&format!(".{port}"));
        }
        Ok(state)
    }
    fn new(resource: &Url, oauth: &McpOAuth, metadata: discovery::Metadata) -> Result<Self> {
        let methods = metadata.auth_methods;
        let supports = |name: &str| methods.iter().any(|m| m == name);
        let basic = oauth.client_secret_env.is_some()
            && (methods.is_empty() || supports("client_secret_basic"));
        ensure!(
            methods.is_empty()
                || if oauth.client_secret_env.is_some() {
                    basic || supports("client_secret_post")
                } else {
                    supports("none")
                },
            "Unsupported OAuth client authentication method"
        );
        if oauth.client_secret_env.is_some() {
            let issuer = Url::parse(oauth.issuer.as_deref().context("Missing issuer")?)?;
            ensure!(
                metadata.token_endpoint.origin() == issuer.origin(),
                "Client secret requires a token endpoint on the issuer origin"
            );
        }
        ensure!(
            !metadata
                .authorization_endpoint
                .query_pairs()
                .any(|(key, _)| matches!(
                    key.as_ref(),
                    "state"
                        | "client_id"
                        | "redirect_uri"
                        | "response_type"
                        | "scope"
                        | "resource"
                        | "code_challenge"
                        | "code_challenge_method"
                )),
            "Conflicting OAuth authorization parameters"
        );
        Ok(Self {
            client_id: oauth.client_id.clone(),
            issuer: metadata.issuer,
            resource: resource.to_string(),
            authorization: metadata.authorization_endpoint.to_string(),
            endpoint: metadata.token_endpoint.to_string(),
            redirect: if let Some(base) = &oauth.hosted_base_url {
                format!("{}/callback", base.trim_end_matches('/'))
            } else {
                format!("http://127.0.0.1:{}/callback", oauth.redirect_port)
            },
            scope: if !metadata.scopes.is_empty() {
                metadata.scopes.join(" ")
            } else {
                oauth.scopes.join(" ")
            },
            basic,
        })
    }
    fn authorization(&self, state: &str, verifier: &str) -> Url {
        let mut url = Url::parse(&self.authorization).expect("validated authorization endpoint");
        let mut pairs = url.query_pairs_mut();
        pairs
            .append_pair("client_id", &self.client_id)
            .append_pair("response_type", "code")
            .append_pair("redirect_uri", &self.redirect)
            .append_pair("state", state)
            .append_pair("resource", &self.resource)
            .append_pair("code_challenge_method", "S256")
            .append_pair(
                "code_challenge",
                &URL_SAFE_NO_PAD.encode(Sha256::digest(verifier)),
            );
        if !self.scope.is_empty() {
            pairs.append_pair("scope", &self.scope);
        }
        drop(pairs);
        url
    }
    async fn exchange(
        &self,
        http: &reqwest::Client,
        oauth: &McpOAuth,
        params: &[(&str, &str)],
    ) -> Result<Tokens> {
        let endpoint = Url::parse(&self.endpoint)?;
        validate_url(&endpoint)?;
        let mut request = http.post(endpoint.clone());
        let mut fields = params.to_vec();
        fields.push(("resource", &self.resource));
        let secret = oauth
            .client_secret_env
            .as_ref()
            .map(|name| {
                std::env::var(name)
                    .ok()
                    .filter(|s| !s.is_empty())
                    .context("Missing MCP OAuth client secret environment variable")
            })
            .transpose()?;
        if let Some(secret) = &secret {
            let issuer = Url::parse(oauth.issuer.as_deref().context("Missing issuer")?)?;
            ensure!(
                issuer.origin() == endpoint.origin(),
                "Invalid OAuth token endpoint origin"
            );
            if self.basic {
                let encode = |value: &str| {
                    let mut u = Url::parse("https://example.invalid/").unwrap();
                    u.query_pairs_mut().append_pair("", value);
                    u.query().unwrap()[1..].to_string()
                };
                request = request.basic_auth(encode(&oauth.client_id), Some(encode(secret)));
            } else {
                fields.push(("client_secret", secret));
            }
        }
        if !self.basic {
            fields.push((
                "client_id",
                if self.client_id.is_empty() {
                    &oauth.client_id
                } else {
                    &self.client_id
                },
            ));
        }
        let response = request
            .form(&fields)
            .send()
            .await
            .map_err(|_| anyhow::anyhow!("OAuth token request failed"))?;
        ensure!(
            response.status().is_success(),
            "OAuth token exchange rejected ({})",
            response.status()
        );
        let body = response_body(response).await?;
        let mut tokens: Tokens = serde_json::from_slice(&body)
            .map_err(|_| anyhow::anyhow!("Invalid OAuth token response"))?;
        ensure!(
            tokens.token_type.eq_ignore_ascii_case("bearer")
                && !tokens.access_token.is_empty()
                && tokens.access_token.bytes().all(|b| b.is_ascii_graphic())
                && tokens.refresh_token.as_ref().is_none_or(|t| !t.is_empty()),
            "Invalid OAuth bearer token"
        );
        tokens.expires_at = tokens
            .expires_in
            .map(|n| now().saturating_add(n))
            .unwrap_or(u64::MAX);
        Ok(tokens)
    }
}
async fn response_body(mut response: reqwest::Response) -> Result<Vec<u8>> {
    let mut body = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| anyhow::anyhow!("Cannot read OAuth token response"))?
    {
        ensure!(
            chunk.len() <= 65536 - body.len(),
            "OAuth response too large"
        );
        body.extend_from_slice(&chunk);
    }
    Ok(body)
}
fn now() -> u64 {
    chrono::Utc::now().timestamp().max(0) as u64
}
#[derive(Deserialize, Serialize)]
struct Tokens {
    access_token: String,
    token_type: String,
    refresh_token: Option<String>,
    expires_in: Option<u64>,
    #[serde(default)]
    expires_at: u64,
}
impl Tokens {
    fn valid(&self) -> bool {
        self.expires_at > now().saturating_add(if self.refresh_token.is_some() { 30 } else { 0 })
    }
}
pub(crate) fn login_id(
    name: &str,
    url: &str,
    oauth: &McpOAuth,
    profile: &str,
) -> Result<Option<uuid::Uuid>> {
    let store = Store::new(name, &Url::parse(url)?, oauth, Some(profile))?;
    if super::setup::missing(&store.path)? {
        return Ok(None);
    }
    Ok(Some(store.load()?.login_id))
}
#[derive(Deserialize, Serialize)]
struct Session {
    #[serde(default)]
    challenge: Option<String>,
    login_id: uuid::Uuid,
    grant: Grant,
    tokens: Tokens,
}
#[derive(Clone)]
struct Store {
    path: PathBuf,
    resource: String,
    oauth: McpOAuth,
    pinned: Option<uuid::Uuid>,
}
impl Store {
    fn new(server: &str, resource: &Url, oauth: &McpOAuth, remote: Option<&str>) -> Result<Self> {
        let dir = crate::config::data_dir()?.join("mcp-oauth");
        crate::remote::client::private_directory(&dir)?;
        let key = Sha256::digest(serde_json::to_vec(&(
            remote,
            server,
            resource.as_str(),
            oauth,
        ))?);
        Ok(Self {
            path: dir.join(format!("{key:x}.json")),
            resource: resource.to_string(),
            oauth: oauth.clone(),
            pinned: None,
        })
    }
    fn lock(&self) -> Result<std::fs::File> {
        let f = crate::platform::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .no_follow()
            .mode(0o600)
            .open(self.path.with_extension("lock"))?;
        ensure!(
            f.metadata()?.is_file() && crate::platform::is_private(&f)?,
            "Invalid OAuth lock file"
        );
        f.try_lock()
            .map_err(|_| anyhow::anyhow!("MCP OAuth credentials busy; retry later"))?;
        Ok(f)
    }
    fn load(&self) -> Result<Session> {
        use std::io::Read;
        let f = crate::platform::OpenOptions::new()
            .read(true)
            .no_follow()
            .open(&self.path)
            .context("Missing credentials; run kodrik mcp login for this server")?;
        ensure!(
            f.metadata()?.is_file() && crate::platform::is_private(&f)?,
            "MCP OAuth file must be private"
        );
        let mut bytes = Vec::new();
        f.take(131073).read_to_end(&mut bytes)?;
        ensure!(bytes.len() <= 131072, "OAuth file too large");
        let session: Session = serde_json::from_slice(&bytes)
            .map_err(|_| anyhow::anyhow!("Invalid OAuth credentials"))?;
        ensure!(
            session.grant.resource == self.resource,
            "MCP OAuth resource mismatch"
        );
        ensure!(
            self.pinned.is_none_or(|id| id == session.login_id),
            "MCP OAuth account changed; reconnect"
        );
        Ok(session)
    }
    fn save(&self, session: &Session) -> Result<()> {
        let contents = serde_json::to_string(session)?;
        ensure!(contents.len() <= 131072, "OAuth credentials too large");
        let original = if super::setup::missing(&self.path)? {
            None
        } else {
            self.load()?;
            Some(std::fs::read_to_string(&self.path)?)
        };
        super::setup::save_config(&self.path, original.as_deref(), &contents)
    }
    fn record_challenge(&self, header: &str) -> Result<()> {
        let _lock = self.lock()?;
        let mut session = self.load()?;
        session.challenge = Some(header.to_owned());
        self.save(&session)
    }
    async fn token(&self, http: &reqwest::Client) -> Result<String> {
        let mut session = self.load()?;
        if session.tokens.valid() {
            return Ok(session.tokens.access_token);
        }
        let _lock = self.lock()?;
        session = self.load()?;
        if !session.tokens.valid() {
            let old = session
                .tokens
                .refresh_token
                .as_deref()
                .context("OAuth token expired; run kodrik mcp login again")?;
            let grant = &session.grant;
            ensure!(
                self.oauth
                    .issuer
                    .as_ref()
                    .is_none_or(|issuer| issuer == &grant.issuer),
                "OAuth issuer changed; log in again"
            );
            let metadata = discovery::authorization_server(http, &grant.issuer, Vec::new()).await?;
            ensure!(
                metadata.token_endpoint.as_str() == grant.endpoint,
                "OAuth token endpoint changed; log in again"
            );
            let mut tokens = session
                .grant
                .exchange(
                    http,
                    &self.oauth,
                    &[("grant_type", "refresh_token"), ("refresh_token", old)],
                )
                .await?;
            if tokens.refresh_token.is_none() {
                std::mem::swap(&mut tokens.refresh_token, &mut session.tokens.refresh_token);
            }
            session.tokens = tokens;
            self.save(&session)?;
        }
        Ok(session.tokens.access_token)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn mcp_auto_client_prefers_cimd_and_uses_hosted_redirect() {
        let oauth: McpOAuth =
            toml::from_str("hosted_base_url='https://login.example.test/custom/'").unwrap();
        let resource = Url::parse("https://example.test/mcp").unwrap();
        let metadata = discovery::Metadata {
            issuer: "https://example.test".into(),
            cimd: true,
            registration: Some(resource.clone()),
            authorization_endpoint: resource.clone(),
            token_endpoint: resource.clone(),
            scopes: vec![],
            auth_methods: vec!["none".into()],
        };
        let grant = Grant::resolve(&http().unwrap(), &resource, &oauth, metadata, None)
            .await
            .unwrap();
        let auth = grant.authorization("state", "verifier");
        let params = auth.query_pairs().collect::<HashMap<_, _>>();
        assert_eq!(
            params["client_id"],
            "https://login.example.test/custom/client.json"
        );
        assert_eq!(
            params["redirect_uri"],
            "https://login.example.test/custom/callback"
        );
        assert!(grant.state(8765).unwrap().ends_with(".8765"));
    }

    #[test]
    fn mcp_web_base_preserves_prefix_and_requires_https() {
        let source = "[provider.primary]\ntype='openai'\nmodel='test'\napi_key='test'\n[web]\nenabled=true\nbase_url='https://site.test/app/'\n[mcp.docs]\ntype='http'\nurl='https://docs.test/mcp'\n[mcp.docs.oauth]\nhosted_base_url='web'";
        let config = crate::web::configuration::validate_source(source).unwrap();
        let McpServerConfig::Http { oauth, .. } = &config.mcp["docs"];
        assert_eq!(
            oauth.as_ref().unwrap().hosted_base_url.as_deref(),
            Some("https://site.test/app/oauth/mcp")
        );
        for invalid in [
            source.replace("enabled=true", "enabled=false"),
            source.replace("https://site.test", "http://127.0.0.1"),
            source.replace("https://site.test/app/", "https://site.test/?a"),
        ] {
            assert!(crate::web::configuration::validate_source(&invalid).is_err());
        }
    }

    #[test]
    fn mcp_hosted_base_requires_clean_https() {
        let resource = Url::parse("https://example.test/mcp").unwrap();
        for base in [
            "http://127.0.0.1",
            "https://a.test?x",
            "https://a.test/#x",
            "https://user@a.test",
            "https://a.test/path/../x",
        ] {
            let oauth: McpOAuth = toml::from_str(&format!("hosted_base_url='{base}'")).unwrap();
            assert!(
                validate(&oauth, &resource, &HashMap::new()).is_err(),
                "{base}"
            );
        }
    }

    #[test]
    fn mcp_manual_callback_checks_redirect_and_state() {
        let parse = |url: &str| {
            manual_callback(
                url,
                "https://login.example.test/oauth/mcp/callback",
                "expected",
            )
        };
        assert_eq!(
            parse("https://login.example.test/oauth/mcp/callback?state=expected&code=a%2Bb")
                .unwrap(),
            "a+b"
        );
        for invalid in [
            "https://other.test/oauth/mcp/callback?state=expected&code=a",
            "https://login.example.test/oauth/mcp/callback?state=wrong&code=a",
            "https://login.example.test/oauth/mcp/callback?state=expected&code=a&code=b",
            "https://login.example.test/oauth/mcp/callback?state=expected&code=a#x",
        ] {
            assert!(parse(invalid).is_err());
        }
    }

    #[test]
    fn mcp_callback_requires_expected_host_and_unique_state() {
        let parse = |query: &str| {
            parse_callback(
                format!("GET /callback?{query} HTTP/1.1\r\nHost: 127.0.0.1:8765\r\n\r\n")
                    .as_bytes(),
                "127.0.0.1:8765",
                "expected",
            )
        };
        assert!(parse("state=wrong&code=a").is_none());
        assert!(parse("state=expected&state=expected&code=a").is_none());
        assert!(
            parse("state=expected&error=access_denied")
                .unwrap()
                .is_err()
        );
        assert_eq!(parse("state=expected&code=a%2Bb").unwrap().unwrap(), "a+b");
        assert!(
            parse_callback(
                b"GET /callback?state=expected&code=a HTTP/1.1\r\nHost: other\r\n\r\n",
                "127.0.0.1:8765",
                "expected"
            )
            .is_none()
        );
    }

    #[tokio::test]
    async fn mcp_oauth_exchange_and_refresh_use_resource_and_keep_rotated_credentials() {
        use axum::{Form, Json, Router, routing::post};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let resource = Url::parse(&format!("{base}/mcp")).unwrap();
        let expected = resource.to_string();
        let issuer = base.clone();
        let app=Router::new().route("/.well-known/oauth-authorization-server", axum::routing::get(move || async move {
            Json(serde_json::json!({"issuer":issuer,"authorization_endpoint":format!("{issuer}/authorize"),"token_endpoint":format!("{issuer}/token"),"code_challenge_methods_supported":["S256"],"token_endpoint_auth_methods_supported":["none"]}))
        })).route("/token",post(move |Form(fields):Form<HashMap<String,String>>| {
            let expected=expected.clone();
            async move {
                assert_eq!(fields["resource"],expected);
                assert_eq!(fields["client_id"],"test-client");
                assert!(!fields.contains_key("client_secret"));
                if fields["grant_type"]=="authorization_code" {
                    assert_eq!(fields["code_verifier"],"dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk");
                    Json(serde_json::json!({"token_type":"Bearer","access_token":"first","refresh_token":"initial","expires_in":1}))
                }else{
                    assert_eq!(fields["grant_type"],"refresh_token");
                    assert_eq!(fields["refresh_token"],"initial");
                    Json(serde_json::json!({"token_type":"Bearer","access_token":"second","refresh_token":"rotated","expires_in":3600}))
                }
            }
        }));
        let task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let oauth: McpOAuth = toml::from_str("client_id='test-client'\nscopes=['other']").unwrap();
        let grant = Grant::new(
            &resource,
            &oauth,
            discovery::Metadata {
                issuer: base.clone(),
                cimd: false,
                registration: None,
                authorization_endpoint: Url::parse(&format!("{base}/authorize")).unwrap(),
                token_endpoint: Url::parse(&format!("{base}/token")).unwrap(),
                scopes: vec!["read".into()],
                auth_methods: vec!["none".into()],
            },
        )
        .unwrap();
        let verifier = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk";
        let auth = grant.authorization("state", verifier);
        let query = auth.query_pairs().collect::<HashMap<_, _>>();
        assert_eq!(
            query["code_challenge"],
            "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"
        );
        assert_eq!(query["code_challenge_method"], "S256");
        assert_eq!(query["resource"], resource.as_str());
        assert_eq!(query["scope"], "read");
        assert_eq!(query["redirect_uri"], "http://127.0.0.1:8765/callback");
        let http = http().unwrap();
        let tokens = grant
            .exchange(
                &http,
                &oauth,
                &[
                    ("grant_type", "authorization_code"),
                    ("code", "test-code"),
                    ("code_verifier", verifier),
                    ("redirect_uri", &grant.redirect),
                ],
            )
            .await
            .unwrap();
        let dir = tempfile::tempdir().unwrap();
        let store = Store {
            path: dir.path().join("token.json"),
            resource: resource.to_string(),
            oauth,
            pinned: None,
        };
        store
            .save(&Session {
                login_id: uuid::Uuid::new_v4(),
                challenge: None,
                grant,
                tokens,
            })
            .unwrap();
        let header = r#"Bearer error="insufficient_scope", scope="write""#;
        store.record_challenge(header).unwrap();
        assert_eq!(store.load().unwrap().challenge.as_deref(), Some(header));
        let mut changed = store.load().unwrap();
        changed.grant.endpoint = format!("{base}/other");
        store.save(&changed).unwrap();
        let err = store.token(&http).await.unwrap_err();
        assert!(
            err.to_string().contains("OAuth token endpoint changed"),
            "{err}"
        );
        changed.grant.endpoint = format!("{base}/token");
        store.save(&changed).unwrap();
        assert_eq!(store.token(&http).await.unwrap(), "second");
        assert_eq!(
            store.load().unwrap().tokens.refresh_token.as_deref(),
            Some("rotated")
        );
        task.abort();
        assert_eq!(store.token(&http).await.unwrap(), "second");
    }
}
