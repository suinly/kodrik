use std::{
    collections::HashMap,
    fs,
    num::NonZeroU32,
    path::{Path, PathBuf},
    sync::OnceLock,
};

use anyhow::Context;
use serde::{Deserialize, Serialize};

use crate::billing::Rates;

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ReasoningEffort {
    None,
    Minimal,
    Low,
    #[default]
    Medium,
    High,
    Xhigh,
    Max,
}

pub(crate) const OPENAI_API_BASE: &str = "https://api.openai.com/v1";

pub(crate) fn openai_base(configured: Option<String>) -> String {
    configured
        .or_else(|| std::env::var("OPENAI_BASE_URL").ok())
        .unwrap_or_else(|| OPENAI_API_BASE.into())
}

pub(crate) const DEFAULT_CONTEXT_WINDOW_TOKENS: NonZeroU32 = NonZeroU32::new(250_000).unwrap();

fn default_context_window_tokens() -> NonZeroU32 {
    DEFAULT_CONTEXT_WINDOW_TOKENS
}

static DATA_DIR_OVERRIDE: OnceLock<PathBuf> = OnceLock::new();

/// Set the process-wide data directory at CLI startup.
pub fn set_data_dir(path: &Path) -> anyhow::Result<()> {
    let path = std::path::absolute(path).context("Cannot resolve --data-dir")?;
    DATA_DIR_OVERRIDE
        .set(path)
        .map_err(|_| anyhow::anyhow!("Kodrik data directory already set"))
}

pub(crate) fn data_dir_override() -> Option<&'static Path> {
    DATA_DIR_OVERRIDE.get().map(PathBuf::as_path)
}

pub(crate) fn data_dir() -> anyhow::Result<PathBuf> {
    if let Some(path) = data_dir_override() {
        return Ok(path.to_path_buf());
    }
    Ok(std::env::home_dir()
        .context("Cannot determine the home directory for ~/.kodrik")?
        .join(".kodrik"))
}

#[derive(Debug, Deserialize, Serialize, Clone)]
pub struct Config {
    pub owner: Option<OwnerConfig>,
    pub system_prompt: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skills: Option<Vec<String>>,
    #[serde(default)]
    pub web: WebConfig,
    #[serde(default)]
    pub companion: CompanionConfig,
    #[serde(default)]
    pub associative_memory: AssociativeMemoryConfig,
    #[serde(default)]
    pub sessions: SessionsConfig,
    #[serde(default)]
    pub research: ResearchConfig,
    #[serde(default)]
    pub mcp: HashMap<String, McpServerConfig>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) remote: Option<crate::remote::config::RemoteSettings>,
    #[serde(default)]
    pub gateway: HashMap<String, GatewayConfig>,
    #[serde(default)]
    pub provider: HashMap<String, ProviderConfig>,
    #[serde(default)]
    pub model: HashMap<String, ModelConfig>,
}

#[derive(Deserialize, Serialize, Clone)]
#[serde(tag = "type", rename_all = "lowercase", deny_unknown_fields)]
pub enum McpServerConfig {
    Http {
        url: String,
        #[serde(default)]
        headers: HashMap<String, String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        oauth: Option<McpOAuth>,
    },
}

#[derive(Deserialize, Serialize, Clone)]
#[serde(deny_unknown_fields)]
pub struct McpOAuth {
    #[serde(default)]
    pub client_id: String,
    pub hosted_base_url: Option<String>,
    pub issuer: Option<String>,
    #[serde(default)]
    pub scopes: Vec<String>,
    pub client_secret_env: Option<String>,
    #[serde(default = "oauth_port")]
    pub redirect_port: u16,
}

fn oauth_port() -> u16 {
    8765
}

impl std::fmt::Debug for McpServerConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("McpServerConfig").finish_non_exhaustive()
    }
}

#[derive(Debug, Deserialize, Serialize, Clone)]
#[serde(deny_unknown_fields)]
pub struct OwnerConfig {
    pub interface: String,
    pub user_id: std::num::NonZeroU64,
}

#[derive(Deserialize, Serialize, Clone)]
#[serde(default, deny_unknown_fields)]
pub struct AssociativeMemoryConfig {
    pub enabled: bool,
    #[serde(deserialize_with = "deserialize_associative_memory_url")]
    pub base_url: String,
    #[serde(deserialize_with = "deserialize_associative_memory_model")]
    pub model: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub api_key: Option<String>,
    pub shadow_followup: bool,
}

impl Default for AssociativeMemoryConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            base_url: "http://127.0.0.1:8091/v1".into(),
            model: "qwen3-embedding-0.6b".into(),
            api_key: None,
            shadow_followup: true,
        }
    }
}

impl std::fmt::Debug for AssociativeMemoryConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AssociativeMemoryConfig")
            .field("enabled", &self.enabled)
            .field("base_url", &self.base_url)
            .field("model", &self.model)
            .field("shadow_followup", &self.shadow_followup)
            .finish_non_exhaustive()
    }
}

fn deserialize_associative_memory_url<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<String, D::Error> {
    let raw = String::deserialize(deserializer)?;
    crate::agent::associative_memory::embedding_endpoint(raw.trim_end_matches('/'))
        .map_err(serde::de::Error::custom)?;
    Ok(raw)
}

fn deserialize_associative_memory_model<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<String, D::Error> {
    let model = String::deserialize(deserializer)?;
    if model.trim().is_empty() {
        return Err(serde::de::Error::custom(
            "associative_memory.model must not be empty",
        ));
    }
    Ok(model)
}

#[derive(Debug, Deserialize, Serialize, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum ResearchBackend {
    Auto,
    Provider,
    Searxng,
    Degoog,
}

#[derive(Debug, Deserialize, Serialize, Clone)]
#[serde(default, deny_unknown_fields)]
pub struct ResearchConfig {
    pub backend: Option<ResearchBackend>,
    pub searxng_url: Option<String>,
    pub degoog_url: Option<String>,
    pub obscura_path: PathBuf,
}

impl Default for ResearchConfig {
    fn default() -> Self {
        Self {
            backend: None,
            searxng_url: None,
            degoog_url: None,
            obscura_path: "obscura".into(),
        }
    }
}

impl ResearchConfig {
    pub(crate) fn search_endpoint(
        &self,
    ) -> anyhow::Result<Option<(ResearchBackend, reqwest::Url)>> {
        use ResearchBackend::*;
        anyhow::ensure!(
            !self.obscura_path.as_os_str().is_empty(),
            "research.obscura_path must not be empty"
        );
        let backend = match (
            self.backend.unwrap_or(Auto),
            &self.searxng_url,
            &self.degoog_url,
        ) {
            (Auto, Some(_), Some(_)) => anyhow::bail!(
                "Set research.backend when both research.searxng_url and research.degoog_url are configured"
            ),
            (Auto, Some(_), None) => Searxng,
            (Auto, None, Some(_)) => Degoog,
            (Auto, None, None) => Provider,
            (backend, _, _) => backend,
        };
        let searxng = self
            .searxng_url
            .as_deref()
            .map(|raw| Self::endpoint(raw, Searxng))
            .transpose()?;
        let degoog = self
            .degoog_url
            .as_deref()
            .map(|raw| Self::endpoint(raw, Degoog))
            .transpose()?;
        Ok(match backend {
            Provider => None,
            Auto => unreachable!("automatic backend already resolved"),
            Searxng => Some((
                Searxng,
                searxng.context("research.backend = 'searxng' requires research.searxng_url")?,
            )),
            Degoog => Some((
                Degoog,
                degoog.context("research.backend = 'degoog' requires research.degoog_url")?,
            )),
        })
    }

    fn endpoint(raw: &str, backend: ResearchBackend) -> anyhow::Result<reqwest::Url> {
        let mut url = reqwest::Url::parse(raw).context("Invalid research search URL")?;
        anyhow::ensure!(
            matches!(url.scheme(), "http" | "https")
                && url.host_str().is_some()
                && url.username().is_empty()
                && url.password().is_none()
                && url.query().is_none()
                && url.fragment().is_none(),
            "Research search URL must be an HTTP(S) base URL without credentials, query or fragment"
        );
        let mut path = url
            .path_segments_mut()
            .map_err(|_| anyhow::anyhow!("Invalid search base path"))?;
        path.pop_if_empty();
        if backend == ResearchBackend::Degoog {
            path.push("api");
        }
        path.push("search");
        drop(path);
        Ok(url)
    }
}

impl Config {
    pub(crate) fn model_profiles(&self) -> anyhow::Result<ModelProfiles<'_>> {
        let mut profiles = HashMap::new();
        for (role, model) in &self.model {
            anyhow::ensure!(
                matches!(role.as_str(), "fast" | "smart" | "deep" | "vision" | "live"),
                "Model role must be fast, smart, deep, vision, or live"
            );
            anyhow::ensure!(!model.model.trim().is_empty(), "Model ID must not be empty");
            if role == "live" {
                anyhow::ensure!(
                    model.provider.is_empty() || self.provider.contains_key(&model.provider),
                    "model.live must reference a configured provider"
                );
                anyhow::ensure!(
                    !matches!(model.rates, Some(ModelRates::Tokens(_))),
                    "Use model.live.rates.usd_per_minute"
                );
                continue;
            }
            let provider = self
                .provider
                .get(&model.provider)
                .with_context(|| format!("model.{role} must reference a configured provider"))?;
            profiles.insert(
                role.as_str(),
                ResolvedModel {
                    provider,
                    model: &model.model,
                    context_window_tokens: model.context_window_tokens,
                    reasoning_effort: model.reasoning_effort.as_ref(),
                    rates: match model.rates {
                        Some(ModelRates::Tokens(rates)) => Some(rates),
                        Some(ModelRates::Time { .. }) => {
                            anyhow::bail!("usd_per_minute requires model.live")
                        }
                        None => None,
                    },
                },
            );
        }
        let legacy = |name| {
            let provider = self.provider.get(name)?;
            let ProviderConfig::OpenAi {
                model,
                reasoning_effort,
                rates,
                ..
            } = provider;
            Some(ResolvedModel {
                provider,
                model: model.as_deref()?,
                context_window_tokens: DEFAULT_CONTEXT_WINDOW_TOKENS,
                reasoning_effort: reasoning_effort.as_ref(),
                rates: *rates,
            })
        };
        let smart = profiles
            .remove("smart")
            .or_else(|| legacy("smart").or_else(|| legacy("primary")));
        let fast = profiles.remove("fast")
            .or_else(|| legacy("fast").or_else(|| legacy("system_one")))
            .or(smart)
            .context("Configure model.fast or model.smart (legacy: provider.fast, provider.smart, provider.system_one or provider.primary)")?;
        Ok(ModelProfiles {
            fast,
            smart,
            deep: profiles.remove("deep"),
            vision: profiles.remove("vision"),
        })
    }

    pub(crate) fn validate_owner(&self) -> anyhow::Result<()> {
        if let Some(owner) = &self.owner {
            i64::try_from(owner.user_id.get())?;
            anyhow::ensure!(
                matches!(
                    self.gateway.get(&owner.interface),
                    Some(GatewayConfig::Telegram { .. })
                ),
                "owner must name a configured Telegram interface"
            );
        }
        Ok(())
    }
}

#[derive(Debug, Deserialize, Serialize, Clone)]
#[serde(default, deny_unknown_fields)]
pub struct WebConfig {
    #[serde(deserialize_with = "deserialize_max_event_streams_per_user")]
    pub max_event_streams_per_user: usize,
    pub trusted_proxies: Vec<std::net::IpAddr>,
    pub enabled: bool,
    pub listen: String,
    pub base_url: Option<String>,
}

impl Default for WebConfig {
    fn default() -> Self {
        Self {
            trusted_proxies: Vec::new(),
            max_event_streams_per_user: 4,
            enabled: false,
            listen: "0.0.0.0:8080".into(),
            base_url: None,
        }
    }
}

fn deserialize_max_event_streams_per_user<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<usize, D::Error> {
    let value = usize::deserialize(deserializer)?;
    if !(1..=64).contains(&value) {
        return Err(serde::de::Error::custom(
            "web.max_event_streams_per_user must be between 1 and 64",
        ));
    }
    Ok(value)
}

#[derive(Debug, Serialize, Clone)]
pub struct SessionsConfig {
    pub restart_limit: u32,
    pub compact_threshold_tokens: u64,
    pub compact_background_margin_tokens: u64,
}

impl Default for SessionsConfig {
    fn default() -> Self {
        Self {
            compact_threshold_tokens: 250_000,
            compact_background_margin_tokens: 50_000,
            restart_limit: 5,
        }
    }
}

impl<'de> Deserialize<'de> for SessionsConfig {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(default, deny_unknown_fields)]
        struct Fields {
            restart_limit: u32,
            // Accepted only for compatibility with older configurations.
            #[serde(rename = "auto_switch")]
            _auto_switch: Option<bool>,
            #[serde(rename = "idle_minutes")]
            _idle_minutes: Option<u32>,
            #[serde(deserialize_with = "deserialize_compact_threshold")]
            compact_threshold_tokens: u64,
            compact_background_margin_tokens: u64,
        }
        impl Default for Fields {
            fn default() -> Self {
                let v = SessionsConfig::default();
                Self {
                    restart_limit: v.restart_limit,
                    _auto_switch: None,
                    _idle_minutes: None,
                    compact_threshold_tokens: v.compact_threshold_tokens,
                    compact_background_margin_tokens: v.compact_background_margin_tokens,
                }
            }
        }
        let v = Fields::deserialize(deserializer)?;
        if v.compact_threshold_tokens != 0
            && v.compact_background_margin_tokens >= v.compact_threshold_tokens
        {
            return Err(serde::de::Error::custom(
                "compact_background_margin_tokens must be smaller than compact_threshold_tokens (or 0 to disable background)",
            ));
        }
        Ok(Self {
            restart_limit: v.restart_limit,
            compact_threshold_tokens: v.compact_threshold_tokens,
            compact_background_margin_tokens: v.compact_background_margin_tokens,
        })
    }
}

fn deserialize_compact_threshold<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<u64, D::Error> {
    let value = u64::deserialize(deserializer)?;
    if value != 0 && value < 4096 {
        return Err(serde::de::Error::custom(
            "compact_threshold_tokens must be 0 (disabled) or at least 4096",
        ));
    }
    Ok(value)
}

#[derive(Debug, Deserialize, Serialize, Clone)]
#[serde(default, deny_unknown_fields)]
pub struct CompanionConfig {
    pub learning_enabled: bool,
    pub proactive_enabled: bool,
    pub interface: Option<String>,
    pub chat_id: Option<i64>,
    pub timezone: String,
    pub proactive_hour: u32,
    pub quiet_start: u32,
    pub quiet_end: u32,
}

impl Default for CompanionConfig {
    fn default() -> Self {
        Self {
            learning_enabled: true,
            proactive_enabled: true,
            interface: None,
            chat_id: None,
            timezone: "Europe/Moscow".into(),
            proactive_hour: 12,
            quiet_start: 22,
            quiet_end: 9,
        }
    }
}

impl CompanionConfig {
    pub(crate) fn quiet_at(&self, now: chrono::DateTime<chrono::Utc>) -> anyhow::Result<bool> {
        use chrono::Timelike;
        let hour = now
            .with_timezone(&self.timezone.parse::<chrono_tz::Tz>()?)
            .hour();
        Ok(if self.quiet_start > self.quiet_end {
            hour >= self.quiet_start || hour < self.quiet_end
        } else {
            hour >= self.quiet_start && hour < self.quiet_end
        })
    }

    pub(crate) fn validate(&self) -> anyhow::Result<()> {
        self.timezone
            .parse::<chrono_tz::Tz>()
            .context("Invalid companion timezone")?;
        anyhow::ensure!(
            self.proactive_hour < 24 && self.quiet_start < 24 && self.quiet_end < 24,
            "Companion hours must be between 0 and 23"
        );
        anyhow::ensure!(
            self.quiet_start != self.quiet_end,
            "Companion quiet_start and quiet_end must differ"
        );
        anyhow::ensure!(
            self.interface.is_some() == self.chat_id.is_some(),
            "Set both companion.interface and companion.chat_id"
        );
        Ok(())
    }

    pub(crate) fn recipient(
        &self,
        gateways: &HashMap<String, GatewayConfig>,
        owner: Option<&OwnerConfig>,
    ) -> anyhow::Result<Option<(String, String)>> {
        if !self.proactive_enabled {
            return Ok(None);
        }
        if let (Some(interface), Some(chat)) = (&self.interface, self.chat_id) {
            let Some(GatewayConfig::Telegram { .. }) = gateways.get(interface) else {
                anyhow::bail!("Unknown proactive Telegram interface");
            };
            anyhow::ensure!(
                chat > 0,
                "Proactive recipient must be a private Telegram chat"
            );
            return Ok(Some((format!("telegram:{interface}"), chat.to_string())));
        }
        if let Some(owner) = owner {
            anyhow::ensure!(
                gateways.contains_key(&owner.interface),
                "Unknown owner Telegram interface"
            );
            let chat = i64::try_from(owner.user_id.get())?;
            return Ok(Some((
                format!("telegram:{}", owner.interface),
                chat.to_string(),
            )));
        }
        Ok(None)
    }
}

impl Config {
    pub(crate) fn resolve_mcp_web_base(&mut self) -> anyhow::Result<()> {
        resolve_mcp_web_base(&mut self.mcp, &self.web)
    }

    pub fn load() -> anyhow::Result<Self> {
        let path = data_dir()?.join("config.toml");
        let content = fs::read_to_string(&path)
            .with_context(|| format!("Cannot read config at {}", path.display()))?;
        let mut config: Self = toml::from_str(&content)?;
        config.resolve_mcp_web_base()?;

        Ok(config)
    }
}

pub(crate) fn resolve_mcp_web_base(
    servers: &mut HashMap<String, McpServerConfig>,
    web: &WebConfig,
) -> anyhow::Result<()> {
    for McpServerConfig::Http { oauth, .. } in servers.values_mut() {
        let Some(oauth) = oauth else { continue };
        if oauth.hosted_base_url.as_deref() != Some("web") {
            continue;
        }
        let settings = crate::web::Settings::from_config(web)?
            .filter(|settings| settings.secure())
            .context("hosted_base_url = 'web' requires web.enabled and an HTTPS web.base_url")?;
        oauth.hosted_base_url = Some(settings.url("oauth/mcp")?);
    }
    Ok(())
}

#[derive(Debug, Deserialize, Serialize, Clone)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum GatewayConfig {
    Telegram {
        token: String,
        #[serde(default = "default_true")]
        stream: bool,
    },
}

pub(crate) fn default_true() -> bool {
    true
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum OpenAiProtocol {
    #[default]
    Responses,
    Websocket,
    ChatCompletions,
}

#[derive(Debug, Deserialize, Serialize, Clone)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum ProviderConfig {
    OpenAi {
        api_key: String,
        api_base: Option<String>,
        #[serde(default)]
        tool_discovery: crate::agent::llm::ToolDiscovery,
        #[serde(default)]
        protocol: OpenAiProtocol,
        // Legacy combined connection and model settings.
        model: Option<String>,
        reasoning_effort: Option<ReasoningEffort>,
        #[serde(default, deserialize_with = "deserialize_rates")]
        rates: Option<Rates>,
    },
}

#[derive(Debug, Deserialize, Serialize, Clone)]
#[serde(deny_unknown_fields)]
pub struct ModelConfig {
    #[serde(default)]
    pub provider: String,
    pub model: String,
    #[serde(default = "default_context_window_tokens")]
    pub context_window_tokens: NonZeroU32,
    pub reasoning_effort: Option<ReasoningEffort>,
    #[serde(default)]
    pub rates: Option<ModelRates>,
}

#[derive(Debug, Deserialize, Serialize, Clone, Copy)]
#[serde(untagged, deny_unknown_fields)]
pub enum ModelRates {
    Time {
        #[serde(deserialize_with = "minute_rate")]
        usd_per_minute: f64,
    },
    Tokens(#[serde(deserialize_with = "token_rates")] Rates),
}
fn minute_rate<'de, D: serde::Deserializer<'de>>(d: D) -> Result<f64, D::Error> {
    let rate = f64::deserialize(d)?;
    if rate.is_finite() && rate >= 0.0 {
        Ok(rate)
    } else {
        Err(serde::de::Error::custom("Invalid minute rate"))
    }
}
#[derive(Clone, Copy)]
pub(crate) struct ResolvedModel<'a> {
    pub provider: &'a ProviderConfig,
    pub model: &'a str,
    pub context_window_tokens: NonZeroU32,
    pub reasoning_effort: Option<&'a ReasoningEffort>,
    pub rates: Option<Rates>,
}

pub(crate) struct ModelProfiles<'a> {
    pub fast: ResolvedModel<'a>,
    pub smart: Option<ResolvedModel<'a>>,
    pub deep: Option<ResolvedModel<'a>>,
    pub vision: Option<ResolvedModel<'a>>,
}

fn deserialize_rates<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<Rates>, D::Error> {
    Option::<Rates>::deserialize(deserializer)?
        .map(validate_rates)
        .transpose()
}
fn token_rates<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<Rates, D::Error> {
    validate_rates(Rates::deserialize(deserializer)?)
}
fn validate_rates<E: serde::de::Error>(rates: Rates) -> Result<Rates, E> {
    if [
        rates.input_usd_per_million,
        rates.cached_input_usd_per_million,
        rates.output_usd_per_million,
    ]
    .into_iter()
    .flatten()
    .any(|rate| !rate.is_finite() || rate < 0.0)
    {
        return Err(serde::de::Error::custom(
            "Token rates must be finite and nonnegative",
        ));
    }
    Ok(rates)
}

#[cfg(test)]
mod tests {
    #[test]
    fn associative_memory_defaults_and_partial_config() {
        for source in ["", "[associative_memory]\n"] {
            let config: super::Config = toml::from_str(source).unwrap();
            let memory = config.associative_memory;
            assert!(!memory.enabled);
            assert_eq!(memory.base_url, "http://127.0.0.1:8091/v1");
            assert_eq!(memory.model, "qwen3-embedding-0.6b");
            assert_eq!(memory.api_key, None);
            assert!(memory.shadow_followup);
        }
        let fixture = "memory-key-fixture";
        let memory: super::AssociativeMemoryConfig =
            toml::from_str(&format!("enabled=true\napi_key={fixture:?}")).unwrap();
        assert!(memory.enabled && memory.shadow_followup);
        assert_eq!(memory.api_key.as_deref(), Some(fixture));
        assert!(!format!("{memory:?}").contains(fixture));
        assert!(toml::from_str::<super::AssociativeMemoryConfig>("typo=true").is_err());
    }

    #[test]
    fn associative_memory_url_requires_a_literal_loopback_ip_even_when_disabled() {
        for url in [
            "http://127.0.0.1:8091/v1",
            "https://127.2.3.4/v1/",
            "http://[::1]:8091/v1",
            "HTTPS://[0:0:0:0:0:0:0:1]/v1",
        ] {
            let config: super::Config =
                toml::from_str(&format!("[associative_memory]\nbase_url={url:?}")).unwrap();
            assert_eq!(config.associative_memory.base_url, url);
        }
        for url in [
            "127.0.0.1:8091/v1",
            "ftp://127.0.0.1/v1",
            "http:///127.0.0.1/v1",
            "http://localhost/v1",
            "http://local.example/v1",
            "http://0.0.0.0/v1",
            "http://192.168.1.1/v1",
            "http://[::]/v1",
            "http://[2001:db8::1]/v1",
            "http://127.1/v1",
            "http://0x7f000001/v1",
            "http://%31%32%37.0.0.1/v1",
            "http://127.0.0.1:99999/v1",
            "http://user:pass@127.0.0.1/v1",
            "http://@127.0.0.1/v1",
            "http://127.0.0.1/v1?",
            "http://127.0.0.1/v1#",
        ] {
            let err =
                toml::from_str::<super::Config>(&format!("[associative_memory]\nbase_url={url:?}"))
                    .unwrap_err();
            assert!(
                err.message().contains("literal loopback IP"),
                "{url}: {err}"
            );
        }
    }

    #[test]
    fn provider_tool_discovery_defaults_to_compatible_and_roundtrips_native() {
        for (setting, expected) in [("", "compatible"), ("tool_discovery='native'", "native")] {
            let provider: super::ProviderConfig =
                toml::from_str(&format!("type='openai'\napi_key='fixture'\n{setting}\n")).unwrap();
            let value = serde_json::to_value(&provider).unwrap();
            assert_eq!(value["tool_discovery"], expected);
            let restored: super::ProviderConfig = serde_json::from_value(value.clone()).unwrap();
            assert_eq!(serde_json::to_value(restored).unwrap(), value);
        }
    }

    #[test]
    fn provider_tool_discovery_rejects_unknown_protocols() {
        assert!(
            toml::from_str::<super::ProviderConfig>(
                "type='openai'\napi_key='fixture'\ntool_discovery='automatic'\n"
            )
            .is_err()
        );
    }

    #[test]
    fn model_routing_resolves_new_and_legacy_provider_keys() {
        use super::{Config, ProviderConfig};

        for (keys, fast, smart) in [
            (
                &["fast", "smart", "system_one", "primary"][..],
                "fast",
                Some("smart"),
            ),
            (
                &["system_one", "primary"][..],
                "system_one",
                Some("primary"),
            ),
            (&["system_one", "smart"][..], "system_one", Some("smart")),
            (&["fast", "primary"][..], "fast", Some("primary")),
            (&["smart"][..], "smart", Some("smart")),
            (&["primary"][..], "primary", Some("primary")),
            (&["fast"][..], "fast", None),
            (&["system_one"][..], "system_one", None),
        ] {
            let mut input = String::from("[gateway]\n");
            for key in keys {
                input.push_str(&format!(
                    "[provider.{key}]\ntype='openai'\nmodel='{key}'\napi_key='{key}-key'\n"
                ));
            }
            let config: Config = toml::from_str(&input).unwrap();
            let profiles = config.model_profiles().unwrap();
            let ProviderConfig::OpenAi { api_key, .. } = profiles.fast.provider;
            assert_eq!(profiles.fast.model, fast, "{keys:?}");
            assert_eq!(api_key.as_str(), format!("{fast}-key"), "{keys:?}");
            assert_eq!(
                profiles.smart.map(|profile| profile.model),
                smart,
                "{keys:?}"
            );
        }
    }

    #[test]
    fn model_profiles_override_legacy_and_smart_fills_missing_fast() {
        let source = "[gateway]\n[provider.shared]\ntype='openai'\napi_key='fixture'\n\
                      [provider.primary]\ntype='openai'\napi_key='legacy'\nmodel='legacy-smart'\n\
                      [model.smart]\nprovider='shared'\nmodel='new-smart'\nreasoning_effort='medium'\n";
        let config: super::Config = toml::from_str(source).unwrap();
        let profiles = config.model_profiles().unwrap();
        assert_eq!(profiles.fast.model, "new-smart");
        assert_eq!(profiles.smart.unwrap().model, "new-smart");
        assert!(std::ptr::eq(
            profiles.fast.provider,
            &config.provider["shared"]
        ));
        assert_eq!(
            profiles.fast.reasoning_effort,
            Some(&super::ReasoningEffort::Medium)
        );

        let config: super::Config = toml::from_str(&format!(
            "{source}\n[provider.fast]\ntype='openai'\napi_key='legacy'\nmodel='legacy-fast'\n"
        ))
        .unwrap();
        assert_eq!(config.model_profiles().unwrap().fast.model, "legacy-fast");
    }

    #[test]
    fn web_event_stream_limit_defaults_and_custom_value() {
        let config: super::Config = toml::from_str("[gateway]\n[provider]").unwrap();
        assert_eq!(config.web.max_event_streams_per_user, 4);
        let web: super::WebConfig = toml::from_str("max_event_streams_per_user = 2").unwrap();
        assert_eq!(web.max_event_streams_per_user, 2);
    }

    #[test]
    fn web_event_stream_limit_rejects_invalid_values() {
        for value in ["0", "-1", "65", "9223372036854775807", "1.5", "'2'"] {
            assert!(
                toml::from_str::<super::WebConfig>(&format!(
                    "max_event_streams_per_user = {value}"
                ))
                .is_err(),
                "{value}"
            );
        }
        for value in [1, 64] {
            assert!(
                toml::from_str::<super::WebConfig>(&format!(
                    "max_event_streams_per_user = {value}"
                ))
                .is_ok()
            );
        }
    }

    #[test]
    fn mcp_rejects_unsupported_transport_and_missing_url() {
        for server in [
            "type = 'stdio'\nurl = 'https://example.com/mcp'",
            "type = 'http'",
            "url = 'https://example.com/mcp'",
        ] {
            let input = format!("[gateway]\n[provider]\n[mcp.rustrak]\n{server}");
            assert!(toml::from_str::<super::Config>(&input).is_err(), "{server}");
        }
    }

    #[test]
    fn research_can_switch_between_configured_backends() {
        let urls = "degoog_url = 'https://degoog.example/proxy'\nsearxng_url = 'https://searxng.example/proxy'";
        for (backend, expected) in [
            ("degoog", Some("https://degoog.example/proxy/api/search")),
            ("searxng", Some("https://searxng.example/proxy/search")),
            ("provider", None),
        ] {
            let research: super::ResearchConfig =
                toml::from_str(&format!("{urls}\nbackend = '{backend}'")).unwrap();
            let endpoint = research.search_endpoint().unwrap();
            assert_eq!(endpoint.as_ref().map(|(_, url)| url.as_str()), expected);
        }
        for backend in ["degoog", "searxng"] {
            let research: super::ResearchConfig =
                toml::from_str(&format!("backend = '{backend}'")).unwrap();
            assert!(research.search_endpoint().is_err());
        }
        assert!(toml::from_str::<super::ResearchConfig>("backend = 'unknown'").is_err());
    }

    #[test]
    fn research_legacy_degoog_endpoint_and_ambiguous_auto_selection() {
        let research: super::ResearchConfig =
            toml::from_str("degoog_url = 'http://127.0.0.1:4444/prefix/'").unwrap();
        assert_eq!(
            research.search_endpoint().unwrap().unwrap().1.as_str(),
            "http://127.0.0.1:4444/prefix/api/search"
        );
        let both: super::ResearchConfig =
            toml::from_str("degoog_url = 'https://host/'\nsearxng_url = 'https://other/'").unwrap();
        assert!(both.search_endpoint().is_err());
        for raw in [
            "",
            "file:///tmp",
            "https://u:p@host/",
            "https://host/?q=x",
            "https://host/#x",
        ] {
            let research: super::ResearchConfig =
                toml::from_str(&format!("degoog_url = '{raw}'")).unwrap();
            assert!(research.search_endpoint().is_err(), "{raw}");
        }
    }

    #[test]
    fn research_defaults_and_prefixed_endpoint() {
        let config: super::Config = toml::from_str(
            "[gateway]\n[provider.primary]\ntype = 'openai'\nmodel = 'test'\napi_key = 'test'",
        )
        .unwrap();
        assert!(config.research.search_endpoint().unwrap().is_none());
        assert_eq!(
            config.research.obscura_path,
            std::path::PathBuf::from("obscura")
        );
        let research: super::ResearchConfig = toml::from_str(
            "searxng_url = 'http://127.0.0.1:8080/prefix'\nobscura_path = '/opt/obscura'",
        )
        .unwrap();
        assert_eq!(
            research.search_endpoint().unwrap().unwrap().1.as_str(),
            "http://127.0.0.1:8080/prefix/search"
        );
        for raw in [
            "",
            "file:///tmp/search",
            "https://u:p@host/",
            "https://host/?q=x",
            "https://host/#fragment",
        ] {
            let settings = super::ResearchConfig {
                searxng_url: Some(raw.into()),
                ..Default::default()
            };
            assert!(settings.search_endpoint().is_err(), "{raw}");
        }
        let settings = super::ResearchConfig {
            searxng_url: Some("https://host/".into()),
            obscura_path: "".into(),
            ..Default::default()
        };
        assert!(settings.search_endpoint().is_err());
    }

    #[test]
    fn owner_must_be_an_explicit_positive_telegram_user() {
        for id in ["-42", "0"] {
            let config =
                format!("[gateway]\n[provider]\n[owner]\ninterface = 'main'\nuser_id = {id}\n");
            assert!(toml::from_str::<super::Config>(&config).is_err());
        }
    }

    #[test]
    fn telegram_stream_can_be_disabled() {
        let default: GatewayConfig = toml::from_str("type = 'telegram'\ntoken = 'test'").unwrap();
        let disabled: GatewayConfig =
            toml::from_str("type = 'telegram'\ntoken = 'test'\nstream = false").unwrap();
        assert!(matches!(
            default,
            GatewayConfig::Telegram { stream: true, .. }
        ));
        assert!(matches!(
            disabled,
            GatewayConfig::Telegram { stream: false, .. }
        ));
    }
    use super::*;

    #[test]
    fn proactive_recipient_accepts_any_explicit_private_chat() {
        let gateways = HashMap::from([(
            "main".into(),
            GatewayConfig::Telegram {
                token: "test".into(),
                stream: true,
            },
        )]);
        let config = CompanionConfig {
            interface: Some("main".into()),
            chat_id: Some(7),
            ..Default::default()
        };
        assert_eq!(
            config.recipient(&gateways, None).unwrap(),
            Some(("telegram:main".into(), "7".into()))
        );
    }

    #[test]
    fn compaction_background_margin_validates_with_threshold() {
        let defaults = toml::from_str::<super::SessionsConfig>("").unwrap();
        assert_eq!(defaults.compact_threshold_tokens, 250_000);
        assert_eq!(defaults.compact_background_margin_tokens, 50_000);
        for config in [
            "compact_threshold_tokens=0",
            "compact_background_margin_tokens=0",
            "compact_threshold_tokens=8000\ncompact_background_margin_tokens=2000",
        ] {
            assert!(toml::from_str::<super::SessionsConfig>(config).is_ok());
        }
        for config in [
            "compact_threshold_tokens=50000",
            "compact_threshold_tokens=8000",
            "compact_background_margin_tokens=250000",
        ] {
            assert!(toml::from_str::<super::SessionsConfig>(config).is_err());
        }
    }

    #[test]
    fn compaction_threshold_accepts_override_and_zero_but_rejects_tiny_budgets() {
        assert!(
            toml::from_str::<SessionsConfig>(
                "compact_threshold_tokens = 12000\ncompact_background_margin_tokens = 0"
            )
            .is_ok()
        );
        assert!(toml::from_str::<SessionsConfig>("compact_threshold_tokens = 0").is_ok());
        for value in ["-1", "1", "4095"] {
            assert!(
                toml::from_str::<SessionsConfig>(&format!("compact_threshold_tokens = {value}"))
                    .is_err()
            );
        }
    }

    #[test]
    fn legacy_topic_routing_settings_remain_parseable_but_are_ignored() {
        let config =
            toml::from_str::<SessionsConfig>("auto_switch = true\nidle_minutes = 0").unwrap();
        assert_eq!(config.restart_limit, 5);
        assert!(toml::from_str::<SessionsConfig>("auto_switch = false\nidle_minutes = 30").is_ok());
    }

    #[test]
    fn companion_defaults_validate_and_recipient_is_never_ambiguous_or_public() {
        let config: CompanionConfig = toml::from_str("").unwrap();
        config.validate().unwrap();
        assert_eq!(config.timezone, "Europe/Moscow");
        let mut gateways = HashMap::new();
        let telegram = || GatewayConfig::Telegram {
            token: "test".into(),
            stream: true,
        };
        gateways.insert("telegram".into(), telegram());
        let owner = OwnerConfig {
            interface: "telegram".into(),
            user_id: std::num::NonZeroU64::new(123).unwrap(),
        };
        use crate::Interface;
        let actual_id = crate::interfaces::TelegramInterface::new(
            "telegram",
            "test",
            std::path::PathBuf::new(),
        )
        .id();
        assert!(config.recipient(&gateways, None).unwrap().is_none());
        assert_eq!(
            config
                .recipient(&gateways, Some(&owner))
                .unwrap()
                .unwrap()
                .0,
            actual_id.0
        );
        assert_eq!(
            config.recipient(&gateways, Some(&owner)).unwrap(),
            Some(("telegram:telegram".into(), "123".into()))
        );
        gateways.insert("second".into(), telegram());
        assert!(config.recipient(&gateways, None).unwrap().is_none());
        let explicit = CompanionConfig {
            interface: Some("telegram".into()),
            chat_id: Some(123),
            ..config.clone()
        };
        assert!(
            explicit
                .recipient(&gateways, Some(&owner))
                .unwrap()
                .is_some()
        );
        for chat_id in [-999, 0] {
            assert!(
                CompanionConfig {
                    chat_id: Some(chat_id),
                    ..explicit.clone()
                }
                .recipient(&gateways, Some(&owner))
                .is_err()
            );
        }
        assert!(
            CompanionConfig {
                quiet_start: 24,
                ..config.clone()
            }
            .validate()
            .is_err()
        );
        assert!(
            CompanionConfig {
                timezone: "Bad/Zone".into(),
                ..config.clone()
            }
            .validate()
            .is_err()
        );
        assert!(
            CompanionConfig {
                interface: Some("telegram".into()),
                ..config.clone()
            }
            .validate()
            .is_err()
        );
        assert!(
            CompanionConfig {
                proactive_enabled: false,
                ..explicit
            }
            .recipient(&gateways, Some(&owner))
            .unwrap()
            .is_none()
        );
    }
}

#[cfg(test)]
#[test]
fn config_restart_limit_defaults_and_rejects_negative() {
    assert_eq!(
        toml::from_str::<SessionsConfig>("").unwrap().restart_limit,
        5
    );
    assert_eq!(
        toml::from_str::<SessionsConfig>("restart_limit=0")
            .unwrap()
            .restart_limit,
        0
    );
    assert!(toml::from_str::<SessionsConfig>("restart_limit=-1").is_err());
}
