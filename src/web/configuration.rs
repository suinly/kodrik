use super::{
    Settings,
    auth::{AuthStore, request_token},
    server::valid_origin,
};
use crate::{
    agent::skills,
    config::{Config, McpServerConfig, OwnerConfig, ProviderConfig},
};
use axum::{
    Json, Router,
    extract::{DefaultBodyLimit, FromRequest, Request, State, rejection::JsonRejection},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::get,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    io::Write,
    path::{Path, PathBuf},
    sync::Mutex,
};

// Serializes read/check/backup/replace across every router instance in this process.
static CONFIG_LOCK: Mutex<()> = Mutex::new(());

/// Decode into a fixed data schema and validate offline before saving. Parsing
/// does not activate providers, gateways or tools. Do not return raw parser
/// diagnostics: they can contain submitted secrets.
pub(crate) fn validate_source(source: &str) -> anyhow::Result<Config> {
    // Typed decoding also enforces the associative memory loopback constraint,
    // just as it does when loading configuration outside the web interface.
    let mut config: Config = toml::from_str(source).map_err(|error: toml::de::Error| {
        let line = error.span().map(|span| {
            source.as_bytes()[..span.start.min(source.len())]
                .iter()
                .filter(|&&b| b == b'\n')
                .count()
                + 1
        });
        match line {
            Some(line) => anyhow::anyhow!("Invalid TOML or configuration value at line {line}"),
            None => anyhow::anyhow!("Invalid TOML or configuration value"),
        }
    })?;
    config
        .validate_owner()
        .map_err(|_| anyhow::anyhow!("Invalid owner configuration"))?;
    Settings::from_config(&config.web).map_err(|_| anyhow::anyhow!("Invalid web configuration"))?;
    config
        .resolve_mcp_web_base()
        .map_err(|_| anyhow::anyhow!("Invalid MCP OAuth web base"))?;
    config
        .research
        .search_endpoint()
        .map_err(|_| anyhow::anyhow!("Invalid research configuration"))?;
    config
        .companion
        .validate()
        .and_then(|_| {
            config
                .companion
                .recipient(&config.gateway, config.owner.as_ref())
                .map(|_| ())
        })
        .map_err(|_| anyhow::anyhow!("Invalid companion configuration"))?;
    config.model_profiles()?;
    for (name, provider) in &config.provider {
        let ProviderConfig::OpenAi {
            api_key,
            model,
            api_base,
            ..
        } = provider;
        anyhow::ensure!(
            !name.trim().is_empty()
                && !api_key.trim().is_empty()
                && model.as_ref().is_none_or(|model| !model.trim().is_empty()),
            "Provider name, API key and any legacy model ID must not be empty"
        );
        if let Some(raw) = api_base {
            anyhow::ensure!(
                reqwest::Url::parse(raw).is_ok_and(|url| matches!(url.scheme(), "http" | "https")
                    && url.host_str().is_some()
                    && url.username().is_empty()
                    && url.password().is_none()
                    && url.fragment().is_none()),
                "Invalid provider API base URL"
            );
        }
    }
    for (name, server) in &config.mcp {
        let McpServerConfig::Http {
            url,
            headers,
            oauth,
        } = server;
        anyhow::ensure!(
            !name.trim().is_empty()
                && reqwest::Url::parse(url).is_ok_and(|url| matches!(
                    url.scheme(),
                    "http" | "https"
                ) && url.host_str().is_some()
                    && url.username().is_empty()
                    && url.password().is_none()
                    && url.fragment().is_none()),
            "Invalid MCP configuration"
        );
        if let Some(oauth) = oauth {
            crate::commands::mcp::validate(oauth, &reqwest::Url::parse(url)?, headers)?;
        }
        let mut names = std::collections::HashSet::new();
        for (name, value) in headers {
            anyhow::ensure!(
                names.insert(name.to_ascii_lowercase()),
                "Duplicate MCP header name"
            );
            anyhow::ensure!(
                axum::http::HeaderName::try_from(name).is_ok()
                    && axum::http::HeaderValue::try_from(value).is_ok(),
                "Invalid MCP header configuration"
            );
        }
    }
    Ok(config)
}

#[derive(Clone)]
struct ConfigurationState {
    settings: Settings,
    auth: AuthStore,
    path: PathBuf,
}

pub(super) fn routes(settings: Settings, data: &Path, auth: AuthStore) -> Router {
    Router::new()
        .route("/api/config", get(read).put(update))
        .route("/api/config/form", get(read_form).put(update_form))
        .route("/api/config/skills", get(read_skills).put(update_skills))
        .layer(DefaultBodyLimit::max(256 * 1024))
        .with_state(ConfigurationState {
            settings,
            auth,
            path: data.join("config.toml"),
        })
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Document {
    config: String,
    revision: String,
}

fn revision(source: &str) -> String {
    format!("{:x}", Sha256::digest(source.as_bytes()))
}

fn document(config: String) -> Document {
    let revision = revision(&config);
    Document { config, revision }
}

fn failure(status: StatusCode, message: &str) -> Response {
    (status, Json(serde_json::json!({"error": message}))).into_response()
}

fn owner(state: &ConfigurationState, headers: &HeaderMap) -> Result<(), Response> {
    let token = request_token(headers)
        .ok_or_else(|| failure(StatusCode::UNAUTHORIZED, "Authentication required"))?;
    match state.auth.profile(&token, chrono::Utc::now().timestamp()) {
        Ok(Some(profile)) if profile.owner => Ok(()),
        Ok(Some(_)) => Err(failure(StatusCode::FORBIDDEN, "Owner access required")),
        Ok(None) => Err(failure(StatusCode::UNAUTHORIZED, "Authentication required")),
        Err(_) => Err(failure(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Cannot authenticate request",
        )),
    }
}

async fn read(State(state): State<ConfigurationState>, headers: HeaderMap) -> Response {
    if let Err(response) = owner(&state, &headers) {
        return response;
    }
    run(move || {
        let _lock = CONFIG_LOCK
            .lock()
            .map_err(|_| anyhow::anyhow!("Configuration lock unavailable"))?;
        Ok(Json(document(std::fs::read_to_string(&state.path)?)).into_response())
    })
    .await
}

async fn update(State(state): State<ConfigurationState>, request: Request) -> Response {
    let input: Document = match authorized_update(&state, request).await {
        Ok(input) => input,
        Err(response) => return response,
    };
    run(move || {
        if let Err(error) = validate_source(&input.config) {
            return Ok(failure(StatusCode::BAD_REQUEST, &error.to_string()));
        }
        update_current(&state.path, &input.revision, |current| {
            save_with_backup(&state.path, current, &input.config)?;
            Ok(Json(document(input.config)).into_response())
        })
    })
    .await
}

async fn authorized_update<T: serde::de::DeserializeOwned>(
    state: &ConfigurationState,
    request: Request,
) -> Result<T, Response> {
    owner(state, request.headers())?;
    if !valid_origin(&state.settings, request.headers()) {
        return Err(failure(StatusCode::FORBIDDEN, "Invalid origin"));
    }
    // Use Axum's normal extractor with the router's body limit, but only
    // after owner and origin checks have passed.
    Json::<T>::from_request(request, &())
        .await
        .map(|Json(input)| input)
        .map_err(|error: JsonRejection| {
            failure(
                if error.status() == StatusCode::PAYLOAD_TOO_LARGE {
                    StatusCode::PAYLOAD_TOO_LARGE
                } else {
                    StatusCode::BAD_REQUEST
                },
                "Invalid configuration request",
            )
        })
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct FormDocument {
    values: serde_json::Value,
    revision: String,
}

fn form_document(source: &str) -> anyhow::Result<FormDocument> {
    let config = validate_source(source)?;
    let mut values = serde_json::to_value(config)?;
    // Keep unrecognized legacy/extension keys in the form roundtrip as well.
    let original: toml::Value = toml::from_str(source)?;
    fn merge(target: &mut serde_json::Value, original: serde_json::Value) {
        if let (Some(target), serde_json::Value::Object(original)) =
            (target.as_object_mut(), original)
        {
            for (key, value) in original {
                if let Some(current) = target.get_mut(&key) {
                    if current.is_object() && value.is_object() {
                        merge(current, value);
                    } else {
                        *current = value;
                    }
                } else {
                    target.insert(key, value);
                }
            }
        }
    }
    merge(&mut values, serde_json::to_value(original)?);
    Ok(FormDocument {
        values,
        revision: revision(source),
    })
}

async fn read_form(State(state): State<ConfigurationState>, headers: HeaderMap) -> Response {
    if let Err(response) = owner(&state, &headers) {
        return response;
    }
    run(move || {
        let _lock = CONFIG_LOCK
            .lock()
            .map_err(|_| anyhow::anyhow!("Configuration lock unavailable"))?;
        let source = std::fs::read_to_string(&state.path)?;
        match form_document(&source) {
            Ok(form) => Ok(Json(form).into_response()),
            Err(_) => Ok(failure(
                StatusCode::UNPROCESSABLE_ENTITY,
                "Invalid saved configuration",
            )),
        }
    })
    .await
}

async fn update_form(State(state): State<ConfigurationState>, request: Request) -> Response {
    let mut input: FormDocument = match authorized_update(&state, request).await {
        Ok(input) => input,
        Err(response) => return response,
    };
    run(move || {
        // TOML has no null; nullable form fields mean an absent optional value.
        fn omit_nulls(value: &mut serde_json::Value) {
            match value {
                serde_json::Value::Object(fields) => {
                    fields.retain(|_, value| !value.is_null());
                    for value in fields.values_mut() {
                        omit_nulls(value);
                    }
                }
                serde_json::Value::Array(values) => {
                    for value in values {
                        omit_nulls(value);
                    }
                }
                _ => {}
            }
        }
        omit_nulls(&mut input.values);
        // This is a data-only JSON-to-TOML conversion; the result still needs
        // the same typed configuration validation as a raw TOML submission.
        let source = match serde_json::from_value::<toml::Table>(input.values)
            .map_err(anyhow::Error::from)
            .and_then(|value| toml::to_string_pretty(&value).map_err(Into::into))
        {
            Ok(source) => source,
            Err(_) => {
                return Ok(failure(
                    StatusCode::BAD_REQUEST,
                    "Invalid configuration values",
                ));
            }
        };
        if let Err(error) = validate_source(&source) {
            return Ok(failure(StatusCode::BAD_REQUEST, &error.to_string()));
        }
        update_current(&state.path, &input.revision, |current| {
            let saved = form_document(&source)?;
            save_with_backup(&state.path, current, &source)?;
            Ok(Json(saved).into_response())
        })
    })
    .await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SkillsUpdate {
    // Require the field: explicitly sending null restores all skills.
    #[serde(deserialize_with = "Option::deserialize")]
    selected: Option<Vec<String>>,
    revision: String,
}

#[derive(Serialize)]
struct SkillsDocument {
    skills: Vec<SkillMetadata>,
    selected: Option<Vec<String>>,
    revision: String,
}

#[derive(Serialize)]
struct SkillMetadata {
    name: String,
    description: String,
}

fn skills_root(data: &Path, source: &str) -> anyhow::Result<PathBuf> {
    // Only the owner matters here. Do not interpret or validate unrelated
    // settings (including the independent remote skill selection).
    #[derive(Deserialize)]
    struct OwnerSection {
        owner: Option<OwnerConfig>,
    }
    let section: OwnerSection = toml::from_str(source)?;
    let space = section.owner.map_or_else(
        || data.to_path_buf(),
        |owner| crate::spaces::personal(data, owner.user_id.get()),
    );
    Ok(space.join("skills"))
}

fn skills_document(
    root: &Path,
    source: &str,
    selected: Option<Vec<String>>,
) -> anyhow::Result<SkillsDocument> {
    let shared = skills::shared_directory(std::env::home_dir());
    let skills = skills::catalog(root, shared.as_deref())?
        .into_iter()
        .map(|(name, entry)| {
            let description = entry["description"]
                .as_str()
                .ok_or_else(|| anyhow::anyhow!("Missing skill description"))?
                .to_owned();
            Ok(SkillMetadata { name, description })
        })
        .collect::<anyhow::Result<_>>()?;
    Ok(SkillsDocument {
        skills,
        selected,
        revision: revision(source),
    })
}

fn saved_skills(path: &Path, source: &str) -> Result<(PathBuf, Option<Vec<String>>), Response> {
    let invalid = |_| {
        failure(
            StatusCode::UNPROCESSABLE_ENTITY,
            "Invalid saved configuration",
        )
    };
    let data = path.parent().ok_or_else(|| {
        failure(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Missing configuration directory",
        )
    })?;
    let root = skills_root(data, source).map_err(invalid)?;
    let selected = skills::read_selection(source).map_err(invalid)?;
    Ok((root, selected))
}

async fn read_skills(State(state): State<ConfigurationState>, headers: HeaderMap) -> Response {
    if let Err(response) = owner(&state, &headers) {
        return response;
    }
    run(move || {
        let _lock = CONFIG_LOCK
            .lock()
            .map_err(|_| anyhow::anyhow!("Configuration lock unavailable"))?;
        let source = std::fs::read_to_string(&state.path)?;
        let (root, selected) = match saved_skills(&state.path, &source) {
            Ok(saved) => saved,
            Err(response) => return Ok(response),
        };
        Ok(Json(skills_document(&root, &source, selected)?).into_response())
    })
    .await
}

async fn update_skills(State(state): State<ConfigurationState>, request: Request) -> Response {
    let input: SkillsUpdate = match authorized_update(&state, request).await {
        Ok(input) => input,
        Err(response) => return response,
    };
    run(move || {
        update_current(&state.path, &input.revision, |current| {
            let (root, _) = match saved_skills(&state.path, current) {
                Ok(saved) => saved,
                Err(response) => return Ok(response),
            };
            let source = match skills::edit_selection(current, input.selected.as_deref()) {
                Ok(source) => source,
                Err(_) => return Ok(failure(StatusCode::BAD_REQUEST, "Invalid skill selection")),
            };
            let saved = skills_document(&root, &source, skills::read_selection(&source)?)?;
            if source != current {
                save_with_backup(&state.path, current, &source)?;
            }
            Ok(Json(saved).into_response())
        })
    })
    .await
}

fn update_current(
    path: &Path,
    expected_revision: &str,
    update: impl FnOnce(&str) -> anyhow::Result<Response>,
) -> anyhow::Result<Response> {
    let _lock = CONFIG_LOCK
        .lock()
        .map_err(|_| anyhow::anyhow!("Configuration lock unavailable"))?;
    if std::fs::symlink_metadata(path)?.is_symlink() {
        return Ok(failure(
            StatusCode::BAD_REQUEST,
            "Configuration is a managed symlink; edit its target on the host",
        ));
    }
    let current = std::fs::read_to_string(path)?;
    if revision(&current) != expected_revision {
        return Ok(failure(
            StatusCode::CONFLICT,
            "Configuration changed; reload before saving",
        ));
    }
    update(&current)
}

fn save_with_backup(path: &Path, current: &str, source: &str) -> anyhow::Result<()> {
    persist(&path.with_extension("toml.bak"), current.as_bytes())?;
    persist(path, source.as_bytes())
}

fn persist(path: &Path, bytes: &[u8]) -> anyhow::Result<()> {
    let parent = path
        .parent()
        .ok_or_else(|| anyhow::anyhow!("Missing configuration directory"))?;
    let mut file = tempfile::NamedTempFile::new_in(parent)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        file.as_file()
            .set_permissions(std::fs::Permissions::from_mode(0o600))?;
    }
    file.write_all(bytes)?;
    file.as_file().sync_all()?;
    file.persist(path)?;
    crate::platform::sync_directory(parent)?;
    Ok(())
}

async fn run(work: impl FnOnce() -> anyhow::Result<Response> + Send + 'static) -> Response {
    match tokio::task::spawn_blocking(work).await {
        Ok(Ok(response)) => response,
        _ => failure(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Cannot access configuration file",
        ),
    }
}

#[cfg(test)]
mod tests {
    use crate::web::{
        Settings,
        auth::{AuthStore, Identity},
        server::router,
    };
    use axum::{
        Router,
        body::{Body, to_bytes},
        http::{Request, StatusCode},
    };
    use serde_json::{Value, json};
    use tower::ServiceExt;

    const SOURCE: &str = "# keep this comment\n[gateway]\n[provider.primary]\ntype='openai'\nmodel='test'\napi_key='PRIVATE_KEY'\n";

    fn fixture() -> (tempfile::TempDir, Router, String, String) {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("config.toml"), SOURCE).unwrap();
        let auth = AuthStore::new(dir.path());
        auth.configure_owner(Some(42)).unwrap();
        auth.grant_test_user(7).unwrap();
        let now = chrono::Utc::now().timestamp();
        let owner = auth
            .test_session(Identity::Telegram(42), now)
            .unwrap()
            .unwrap();
        let guest = auth
            .test_session(Identity::Telegram(7), now)
            .unwrap()
            .unwrap();
        let settings = Settings {
            trusted_proxies: vec![],
            listen: "127.0.0.1:0".parse().unwrap(),
            base_url: "http://127.0.0.1/".parse().unwrap(),
        };
        let app = router(settings, dir.path());
        (dir, app, owner, guest)
    }

    async fn request_at(
        path: &str,
        app: &Router,
        token: &str,
        input: Option<Value>,
        origin: Option<&str>,
    ) -> (StatusCode, Value) {
        let mut req =
            Request::builder()
                .uri(path)
                .method(if input.is_some() { "PUT" } else { "GET" });
        if !token.is_empty() {
            req = req.header("cookie", format!("kodrik_web_session={token}"));
        }
        if let Some(origin) = origin {
            req = req.header("origin", origin);
        }
        let response = app
            .clone()
            .oneshot(
                req.header("content-type", "application/json")
                    .body(Body::from(input.map(|v| v.to_string()).unwrap_or_default()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.headers().get("cache-control").unwrap(), "no-store");
        let status = response.status();
        let bytes = to_bytes(response.into_body(), 1024 * 1024).await.unwrap();
        let value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
        (status, value)
    }

    async fn request(
        app: &Router,
        token: &str,
        input: Option<Value>,
        origin: Option<&str>,
    ) -> (StatusCode, Value) {
        request_at("/api/config", app, token, input, origin).await
    }

    #[tokio::test]
    async fn configuration_checks_access_before_reading_update_bodies() {
        let (_dir, app, owner, guest) = fixture();
        for path in ["/api/config", "/api/config/form", "/api/config/skills"] {
            for (token, origin, expected) in [
                (&guest, "http://127.0.0.1", StatusCode::FORBIDDEN),
                (&owner, "https://example.com", StatusCode::FORBIDDEN),
            ] {
                let body = Body::from_stream(futures::stream::poll_fn(
                    |_| -> std::task::Poll<Option<Result<&'static str, std::io::Error>>> {
                        panic!("configuration update must check access before reading its body")
                    },
                ));
                let response = app
                    .clone()
                    .oneshot(
                        Request::put(path)
                            .header("cookie", format!("kodrik_web_session={token}"))
                            .header("origin", origin)
                            .header("content-type", "application/json")
                            .body(body)
                            .unwrap(),
                    )
                    .await
                    .unwrap();
                assert_eq!(response.status(), expected);
            }
        }
    }

    const SKILLS_PATH: &str = "/api/config/skills";
    const ORIGIN: &str = "http://127.0.0.1";

    fn write_skill(space: &std::path::Path, name: &str) {
        let dir = space.join("skills").join(name);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("SKILL.md"),
            format!(
                "---\nname: {name}\ndescription: Test skill for {name}\n---\nPrivate instructions\n"
            ),
        )
        .unwrap();
    }

    #[tokio::test]
    async fn configuration_skills_requires_owner_and_update_origin() {
        let (dir, app, owner, guest) = fixture();
        for (token, expected) in [
            ("", StatusCode::UNAUTHORIZED),
            (guest.as_str(), StatusCode::FORBIDDEN),
        ] {
            for input in [None, Some(json!({"selected": null, "revision": ""}))] {
                assert_eq!(
                    request_at(SKILLS_PATH, &app, token, input, Some(ORIGIN))
                        .await
                        .0,
                    expected,
                );
            }
        }
        let (status, doc) = request_at(SKILLS_PATH, &app, &owner, None, None).await;
        assert_eq!(status, StatusCode::OK);
        for origin in [None, Some("https://example.com")] {
            let input = json!({"selected": [], "revision": doc["revision"]});
            assert_eq!(
                request_at(SKILLS_PATH, &app, &owner, Some(input), origin)
                    .await
                    .0,
                StatusCode::FORBIDDEN,
            );
        }
        for input in [
            json!({"revision": doc["revision"]}),
            json!({"selected": "not-an-array", "revision": doc["revision"]}),
            json!({"selected": ["../invalid"], "revision": doc["revision"]}),
        ] {
            assert_eq!(
                request_at(SKILLS_PATH, &app, &owner, Some(input), Some(ORIGIN))
                    .await
                    .0,
                StatusCode::BAD_REQUEST,
            );
        }
        assert_eq!(
            std::fs::read_to_string(dir.path().join("config.toml")).unwrap(),
            SOURCE
        );
        assert!(!dir.path().join("config.toml.bak").exists());
    }

    #[tokio::test]
    async fn configuration_skills_roundtrips_selection_preserving_unrelated_toml() {
        let (dir, app, owner, _) = fixture();
        let path = dir.path().join("config.toml");
        let backup = dir.path().join("config.toml.bak");
        let owner_section = "[owner]\ninterface='main'\nuser_id=42\n[gateway.main]\ntype='telegram'\ntoken='test'\n";
        let remote_section = "# remote comment\n[remote]\nserver = 'https://remote.example'\nskills = ['remote-only'] # not the ordinary selection\n";
        let custom_section = "[custom_section]\nvalue = 7 # keep this too\n";
        let source = format!("{SOURCE}{owner_section}{remote_section}{custom_section}");
        let personal_skill = "web-config-test-personal";
        let data_skill = "web-config-test-data";
        write_skill(&crate::spaces::personal(dir.path(), 42), personal_skill);
        write_skill(dir.path(), data_skill);

        let (status, root_doc) = request_at(SKILLS_PATH, &app, &owner, None, None).await;
        assert_eq!(status, StatusCode::OK);
        let root_skills = root_doc["skills"].as_array().unwrap();
        assert!(root_skills.iter().any(|skill| skill["name"] == data_skill));
        assert!(
            !root_skills
                .iter()
                .any(|skill| skill["name"] == personal_skill)
        );
        std::fs::write(&path, &source).unwrap();

        let (status, mut doc) = request_at(SKILLS_PATH, &app, &owner, None, None).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(doc["selected"], Value::Null);
        let (_, raw) = request(&app, &owner, None, None).await;
        assert_eq!(doc["revision"], raw["revision"]);
        let catalog = doc["skills"].clone();
        let entries = catalog.as_array().unwrap();
        assert!(entries.contains(&json!({"name": personal_skill, "description": format!("Test skill for {personal_skill}")})));
        assert!(!entries.iter().any(|skill| skill["name"] == data_skill));
        assert!(
            entries
                .iter()
                .all(|skill| skill.as_object().unwrap().len() == 2)
        );

        let mut previous_source = source.clone();
        for selection in [json!([personal_skill]), json!([]), Value::Null] {
            let payload = json!({"selected": selection, "revision": doc["revision"]});
            let (status, saved) = request_at(
                SKILLS_PATH,
                &app,
                &owner,
                Some(payload.clone()),
                Some(ORIGIN),
            )
            .await;
            assert_eq!(status, StatusCode::OK);
            assert_eq!(saved["selected"], selection);
            assert_eq!(saved["skills"], catalog);
            assert_ne!(saved["revision"], doc["revision"]);
            assert_eq!(std::fs::read_to_string(&backup).unwrap(), previous_source);
            let saved_source = std::fs::read_to_string(&path).unwrap();
            for section in [SOURCE, owner_section, remote_section, custom_section] {
                assert!(saved_source.contains(section), "section changed: {section}");
            }
            let mut unrelated: toml::Table = toml::from_str(&saved_source).unwrap();
            assert_eq!(unrelated.remove("skills").is_none(), selection.is_null());
            assert_eq!(unrelated, toml::from_str::<toml::Table>(&source).unwrap());
            assert_eq!(
                request_at(SKILLS_PATH, &app, &owner, Some(payload), Some(ORIGIN))
                    .await
                    .0,
                StatusCode::CONFLICT,
            );
            assert_eq!(std::fs::read_to_string(&path).unwrap(), saved_source);
            assert_eq!(std::fs::read_to_string(&backup).unwrap(), previous_source);
            assert_eq!(
                request_at(SKILLS_PATH, &app, &owner, None, None).await.1,
                saved
            );
            previous_source = saved_source;
            doc = saved;
        }
    }

    #[tokio::test]
    async fn associative_memory_validates_raw_and_form_updates() {
        const FORM: &str = "/api/config/form";
        let (dir, app, owner, _) = fixture();
        let origin = Some("http://127.0.0.1");
        let (_, mut form) = request_at(FORM, &app, &owner, None, None).await;
        assert_eq!(
            form["values"]["associative_memory"],
            json!({"enabled":false,"base_url":"http://127.0.0.1:8091/v1",
                   "model":"qwen3-embedding-0.6b","shadow_followup":true})
        );
        let fixture = "memory-key-fixture";
        let invalid_url = format!("http://{fixture}@127.0.0.1/v1");
        let raw = json!({"config": format!("{SOURCE}\n[associative_memory]\nbase_url={invalid_url:?}\n"),
                         "revision": form["revision"]});
        let (status, error) = request_at("/api/config", &app, &owner, Some(raw), origin).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert!(!error.to_string().contains(fixture));

        let memory = &mut form["values"]["associative_memory"];
        memory["enabled"] = json!(true);
        memory["base_url"] = json!("http://localhost/v1");
        memory["api_key"] = json!(fixture);
        memory["shadow_followup"] = json!(false);
        let (status, error) = request_at(FORM, &app, &owner, Some(form.clone()), origin).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert!(!error.to_string().contains(fixture));
        let path = dir.path().join("config.toml");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), SOURCE);

        form["values"]["associative_memory"]["base_url"] = json!("https://[::1]:8091/v1");
        let (status, mut saved) = request_at(FORM, &app, &owner, Some(form.clone()), origin).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(
            saved["values"]["associative_memory"],
            form["values"]["associative_memory"]
        );
        saved["values"]["associative_memory"]["api_key"] = Value::Null;
        let (status, saved) = request_at(FORM, &app, &owner, Some(saved), origin).await;
        assert_eq!(status, StatusCode::OK);
        assert!(
            saved["values"]["associative_memory"]
                .get("api_key")
                .is_none()
        );
        assert!(!std::fs::read_to_string(path).unwrap().contains(fixture));
    }

    #[tokio::test]
    async fn configuration_form_defaults_roundtrip_and_access() {
        let (dir, app, owner, guest) = fixture();
        assert_eq!(
            request_at("/api/config/form", &app, &guest, None, None)
                .await
                .0,
            StatusCode::FORBIDDEN
        );
        let (status, mut form) = request_at("/api/config/form", &app, &owner, None, None).await;
        assert_eq!(status, StatusCode::OK);
        assert!(form.get("config").is_none());
        assert_eq!(form["values"]["web"]["listen"], "0.0.0.0:8080");
        assert_eq!(form["values"]["companion"]["learning_enabled"], true);
        assert_eq!(
            form["values"]["provider"]["primary"]["api_key"],
            "PRIVATE_KEY"
        );
        form["values"]["web"]["listen"] = json!("127.0.0.1:9090");
        form["values"]["system_prompt"] = json!("Custom prompt");
        form["values"]["research"] = json!({
            "backend": "degoog", "degoog_url": "http://localhost:4444/",
            "searxng_url": "https://search.example/", "obscura_path": "obscura",
        });
        assert_eq!(
            request_at("/api/config/form", &app, &owner, Some(form.clone()), None)
                .await
                .0,
            StatusCode::FORBIDDEN
        );
        let (status, saved) = request_at(
            "/api/config/form",
            &app,
            &owner,
            Some(form.clone()),
            Some("http://127.0.0.1"),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(saved["values"]["web"]["listen"], "127.0.0.1:9090");
        let source = std::fs::read_to_string(dir.path().join("config.toml")).unwrap();
        let config = super::validate_source(&source).unwrap();
        assert_eq!(config.system_prompt.as_deref(), Some("Custom prompt"));
        assert_eq!(saved["values"]["research"], form["values"]["research"]);
        assert_eq!(
            config.research.search_endpoint().unwrap().unwrap().1.path(),
            "/api/search"
        );
        assert_eq!(
            std::fs::read_to_string(dir.path().join("config.toml.bak")).unwrap(),
            SOURCE
        );
        assert_eq!(
            request_at(
                "/api/config/form",
                &app,
                &owner,
                Some(form),
                Some("http://127.0.0.1")
            )
            .await
            .0,
            StatusCode::CONFLICT
        );
    }

    #[tokio::test]
    async fn configuration_form_keeps_unknown_keys_and_deletes_optional_values() {
        let (dir, app, owner, _) = fixture();
        let source = format!("{SOURCE}custom_provider_key='keep'\n[custom_section]\nflag=true\n");
        std::fs::write(dir.path().join("config.toml"), &source).unwrap();
        let (_, mut form) = request_at("/api/config/form", &app, &owner, None, None).await;
        assert_eq!(form["values"]["custom_section"]["flag"], true);
        form["values"]["provider"]["primary"]["api_base"] = json!("https://example.com/v1");
        form["values"]["system_prompt"] = json!("prompt");
        let (status, mut form) = request_at(
            "/api/config/form",
            &app,
            &owner,
            Some(form),
            Some("http://127.0.0.1"),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        form["values"]["provider"]["primary"]["api_base"] = Value::Null;
        form["values"]["system_prompt"] = Value::Null;
        let (status, form) = request_at(
            "/api/config/form",
            &app,
            &owner,
            Some(form),
            Some("http://127.0.0.1"),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert!(form["values"]["provider"]["primary"]["api_base"].is_null());
        assert!(form["values"]["system_prompt"].is_null());
        assert_eq!(
            form["values"]["provider"]["primary"]["custom_provider_key"],
            "keep"
        );
        assert_eq!(form["values"]["custom_section"]["flag"], true);
    }

    #[tokio::test]
    async fn configuration_form_rejects_invalid_without_secret_diagnostics() {
        let (dir, app, owner, _) = fixture();
        let (_, mut form) = request_at("/api/config/form", &app, &owner, None, None).await;
        form["values"] = json!({"provider":{"primary":{"type":"openai","model":"","api_key":"PRIVATE_KEY"}},"gateway":{}});
        let (status, error) = request_at(
            "/api/config/form",
            &app,
            &owner,
            Some(form),
            Some("http://127.0.0.1"),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert!(!error.to_string().contains("PRIVATE_KEY"));
        assert_eq!(
            std::fs::read_to_string(dir.path().join("config.toml")).unwrap(),
            SOURCE
        );
    }
    #[tokio::test]
    async fn configuration_owner_origin_and_revision() {
        let (dir, app, owner, guest) = fixture();
        assert_eq!(
            request(&app, "", None, None).await.0,
            StatusCode::UNAUTHORIZED
        );
        assert_eq!(
            request(&app, &guest, None, None).await.0,
            StatusCode::FORBIDDEN
        );
        let (status, original) = request(&app, &owner, None, None).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(original["config"], SOURCE);
        assert_eq!(original["revision"].as_str().unwrap().len(), 64);
        assert_eq!(
            request(&app, &owner, Some(original.clone()), None).await.0,
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            request(
                &app,
                &owner,
                Some(original.clone()),
                Some("https://evil.example")
            )
            .await
            .0,
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            request(
                &app,
                &guest,
                Some(original.clone()),
                Some("http://127.0.0.1")
            )
            .await
            .0,
            StatusCode::FORBIDDEN
        );
        let updated = format!("{SOURCE}# new comment\n");
        let payload = json!({"config": updated, "revision": original["revision"]});
        let (status, saved) = request(
            &app,
            &owner,
            Some(payload.clone()),
            Some("http://127.0.0.1"),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(saved["config"], updated);
        assert_ne!(saved["revision"], original["revision"]);
        assert_eq!(
            std::fs::read_to_string(dir.path().join("config.toml")).unwrap(),
            updated
        );
        assert_eq!(
            std::fs::read_to_string(dir.path().join("config.toml.bak")).unwrap(),
            SOURCE
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            for name in ["config.toml", "config.toml.bak"] {
                assert_eq!(
                    std::fs::metadata(dir.path().join(name))
                        .unwrap()
                        .permissions()
                        .mode()
                        & 0o777,
                    0o600
                );
            }
        }
        assert_eq!(
            request(&app, &owner, Some(payload), Some("http://127.0.0.1"))
                .await
                .0,
            StatusCode::CONFLICT
        );
        assert_eq!(
            std::fs::read_to_string(dir.path().join("config.toml.bak")).unwrap(),
            SOURCE
        );
    }

    #[tokio::test]
    async fn configuration_rejects_invalid_without_leaking_or_changing_files() {
        let (dir, app, owner, _) = fixture();
        let (_, original) = request(&app, &owner, None, None).await;
        for source in [
            "api_key='PRIVATE_KEY'\nBROKEN",
            "[gateway]\n[provider]",
            "[gateway]\n[provider.primary]\ntype='openai'\nmodel=''\napi_key='PRIVATE_KEY'",
        ] {
            let (status, error) = request(
                &app,
                &owner,
                Some(json!({"config":source,"revision":original["revision"]})),
                Some("http://127.0.0.1"),
            )
            .await;
            assert_eq!(status, StatusCode::BAD_REQUEST);
            assert!(!error.to_string().contains("PRIVATE_KEY"));
            assert_eq!(
                std::fs::read_to_string(dir.path().join("config.toml")).unwrap(),
                SOURCE
            );
            assert!(!dir.path().join("config.toml.bak").exists());
        }
    }
    #[test]
    fn named_models_share_a_provider_and_validate_references() {
        let source = "[gateway]\n[provider.shared]\ntype='openai'\napi_key='PRIVATE_KEY'\n\
                      [model.fast]\nprovider='shared'\nmodel='cheap'\nreasoning_effort='low'\n\
                      [model.deep]\nprovider='shared'\nmodel='strong'\nreasoning_effort='max'\ncontext_window_tokens=400000\n\
                      [model.deep.rates]\noutput_usd_per_million=40\n";
        let form = super::form_document(source).unwrap();
        assert_eq!(form.values["model"]["deep"]["provider"], json!("shared"));
        assert_eq!(
            form.values["model"]["fast"]["context_window_tokens"],
            json!(250000)
        );
        assert_eq!(
            form.values["model"]["deep"]["context_window_tokens"],
            json!(400000)
        );
        assert_eq!(
            form.values["model"]["deep"]["reasoning_effort"],
            json!("max")
        );
        assert_eq!(
            form.values["model"]["deep"]["rates"]["output_usd_per_million"],
            json!(40)
        );
        for invalid in [
            source.replace("provider='shared'", "provider='missing'"),
            source.replace("[model.deep]", "[model.unknown]"),
            source.replace("reasoning_effort='max'", "reasoning_effort='extra'"),
            source.replace("context_window_tokens=400000", "context_window_tokens=0"),
            source.replace("model='strong'", "model=''"),
        ] {
            let error = super::validate_source(&invalid).unwrap_err().to_string();
            assert!(!error.contains("PRIVATE_KEY"));
        }
    }

    #[test]
    fn configuration_accepts_new_provider_roles_without_legacy_primary() {
        for role in ["fast", "smart", "system_one"] {
            assert!(
                super::validate_source(
                    &SOURCE.replace("provider.primary", &format!("provider.{role}"))
                )
                .is_ok(),
                "{role}"
            );
        }
    }

    #[tokio::test]
    async fn tool_discovery_configuration_survives_form_editing() {
        let (_dir, app, owner, _) = fixture();
        let (_, mut form) = request_at("/api/config/form", &app, &owner, None, None).await;
        assert_eq!(
            form["values"]["provider"]["primary"]["tool_discovery"],
            "compatible"
        );
        form["values"]["provider"]["primary"]["tool_discovery"] = json!("native");
        let (status, form) = request_at(
            "/api/config/form",
            &app,
            &owner,
            Some(form),
            Some("http://127.0.0.1"),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(
            form["values"]["provider"]["primary"]["tool_discovery"],
            "native"
        );
    }

    #[test]
    fn configuration_form_roundtrips_fractional_rates_and_rejects_invalid_rates() {
        let source = format!(
            "{SOURCE}[provider.primary.rates]\ninput_usd_per_million=0.25\noutput_usd_per_million=0\n"
        );
        let form = super::form_document(&source).unwrap();
        let values = &form.values["provider"]["primary"]["rates"];
        assert_eq!(values["input_usd_per_million"], json!(0.25));
        assert_eq!(values["output_usd_per_million"], json!(0));
        assert!(values["cached_input_usd_per_million"].is_null());
        for invalid in ["-0.01", "inf", "nan"] {
            let invalid_source = source.replace("0.25", invalid);
            let error = super::validate_source(&invalid_source)
                .unwrap_err()
                .to_string();
            assert!(!error.contains("PRIVATE_KEY"));
        }
    }

    #[test]
    fn configuration_validation_is_offline_and_sanitized() {
        for suffix in [
            "[owner]\ninterface='missing'\nuser_id=42",
            "[research]\nsearxng_url='file:///PRIVATE_KEY'",
            "[research]\nobscura_path=''",
            "[companion]\ntimezone='PRIVATE_KEY'",
            "[companion]\ninterface='missing'\nchat_id=42",
            "[web]\nenabled=true\nbase_url='https://PRIVATE_KEY@example.com'",
            "[sessions]\ncompact_threshold_tokens=1",
            "[mcp.private]\ntype='http'\nurl='file:///PRIVATE_KEY'",
            "[mcp.private]\ntype='http'\nurl='https://example.com'\nheaders={Authorization='[REDACTED:auth_header]',authorization='other'}",
        ] {
            let error = super::validate_source(&format!("{SOURCE}{suffix}\n"))
                .unwrap_err()
                .to_string();
            assert!(!error.contains("PRIVATE_KEY"));
        }
        for source in [
            SOURCE.replace("api_key='PRIVATE_KEY'", "api_key=' '"),
            SOURCE.replace("provider.primary", "provider.secondary"),
            SOURCE.replace("provider.primary", "provider.\"\""),
        ] {
            assert!(super::validate_source(&source).is_err());
        }
        assert!(super::validate_source(SOURCE).is_ok());
        let error = super::validate_source("[gateway]\nPRIVATE_KEY=")
            .unwrap_err()
            .to_string();
        assert!(error.contains("line 2"));
        assert!(!error.contains("PRIVATE_KEY"));
    }

    #[tokio::test]
    async fn configuration_limits_body_and_serializes_concurrent_saves() {
        let (dir, app, owner, _) = fixture();
        let (_, original) = request(&app, &owner, None, None).await;
        let oversized = json!({"config": "X".repeat(256*1024), "revision": original["revision"]});
        assert_eq!(
            request(&app, &owner, Some(oversized), Some("http://127.0.0.1"))
                .await
                .0,
            StatusCode::PAYLOAD_TOO_LARGE
        );
        let payload =
            json!({"config": format!("{SOURCE}# update\n"), "revision": original["revision"]});
        let (a, b) = tokio::join!(
            request(
                &app,
                &owner,
                Some(payload.clone()),
                Some("http://127.0.0.1")
            ),
            request(&app, &owner, Some(payload), Some("http://127.0.0.1"))
        );
        assert!([a.0, b.0].contains(&StatusCode::OK));
        assert!([a.0, b.0].contains(&StatusCode::CONFLICT));
        assert_eq!(
            std::fs::read_to_string(dir.path().join("config.toml.bak")).unwrap(),
            SOURCE
        );
    }

    #[tokio::test]
    async fn configuration_endpoints_cannot_both_save_the_same_revision() {
        let (dir, app, owner, _) = fixture();
        let (status, mut form) = request_at("/api/config/form", &app, &owner, None, None).await;
        assert_eq!(status, StatusCode::OK);
        form["values"]["provider"]["primary"]["model"] = json!("form-model");
        let skills = json!({"selected": ["test-skill"], "revision": form["revision"]});

        let (form, skills) = tokio::join!(
            request_at("/api/config/form", &app, &owner, Some(form), Some(ORIGIN)),
            request_at(SKILLS_PATH, &app, &owner, Some(skills), Some(ORIGIN)),
        );
        let saved = std::fs::read_to_string(dir.path().join("config.toml")).unwrap();
        let values: toml::Table = toml::from_str(&saved).unwrap();
        match (form.0, skills.0) {
            (StatusCode::OK, StatusCode::CONFLICT) => {
                assert_eq!(
                    values["provider"]["primary"]["model"].as_str(),
                    Some("form-model")
                );
            }
            (StatusCode::CONFLICT, StatusCode::OK) => {
                assert_eq!(
                    values["skills"].as_array().unwrap()[0].as_str(),
                    Some("test-skill")
                );
                assert_eq!(
                    values["provider"]["primary"]["model"].as_str(),
                    Some("test")
                );
            }
            statuses => panic!("expected one successful save and one conflict, got {statuses:?}"),
        }
        assert_eq!(
            std::fs::read_to_string(dir.path().join("config.toml.bak")).unwrap(),
            SOURCE
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn configuration_save_preserves_managed_symlink() {
        let (dir, app, owner, _) = fixture();
        let path = dir.path().join("config.toml");
        let target = dir.path().join("managed.toml");
        std::fs::rename(&path, &target).unwrap();
        std::os::unix::fs::symlink(&target, &path).unwrap();
        let (_, original) = request(&app, &owner, None, None).await;
        let (status, _) = request(
            &app,
            &owner,
            Some(serde_json::json!({
                "config":format!("{SOURCE}# changed\n"), "revision":original["revision"]
            })),
            Some("http://127.0.0.1"),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert!(std::fs::symlink_metadata(path).unwrap().is_symlink());
        assert_eq!(std::fs::read_to_string(target).unwrap(), SOURCE);
    }
}
