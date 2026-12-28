//! The model proposes a verb, never a target. Window metadata stays on loopback.
use super::*;
use anyhow::{Context, Result, ensure};
use rmcp::{
    RoleClient, ServiceExt,
    model::{
        CallToolRequestParams, CallToolResponse, ClientCapabilities, ClientConfig, Implementation,
    },
    service::RunningService,
};
use std::process::Stdio;

struct Driver {
    client: RunningService<RoleClient, ClientConfig>,
    _process: tokio::process::Child,
}
impl Driver {
    async fn connect() -> Result<Self> {
        ensure!(cfg!(target_os = "macos") && !cfg!(test));
        let mut process =
            tokio::process::Command::new("/Applications/CuaDriver.app/Contents/MacOS/cua-driver")
                .arg("mcp")
                .env_clear()
                .env("HOME", std::env::var_os("HOME").context("home")?)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .kill_on_drop(true)
                .spawn()?;
        let client = ClientConfig::new(
            ClientCapabilities::default(),
            Implementation::new("kodrik", env!("CARGO_PKG_VERSION")),
        )
        .serve((
            process.stdout.take().unwrap(),
            process.stdin.take().unwrap(),
        ))
        .await?;
        Ok(Self {
            client,
            _process: process,
        })
    }
    async fn call(&self, name: &'static str, args: Value) -> Result<Value> {
        let request =
            CallToolRequestParams::new(name).with_arguments(args.as_object().unwrap().clone());
        let CallToolResponse::Complete(result) = self.client.call_tool_once(request).await? else {
            anyhow::bail!("incomplete")
        };
        ensure!(result.is_error != Some(true));
        Ok(result.structured_content.unwrap_or_default())
    }
    async fn windows(&self) -> Result<Vec<Value>> {
        let list = self.call("list_windows", json!({})).await?;
        Ok(list["windows"]
            .as_array()
            .context("windows")?
            .iter()
            .filter(|w| eligible(w))
            .take(64)
            .cloned()
            .collect())
    }
    async fn snapshot(&self, w: &Value) -> Result<Value> {
        ensure!(self.windows().await?.iter().any(|v| {
            ["pid", "window_id", "app_name", "title"]
                .iter()
                .all(|k| v[*k] == w[*k])
        }));
        let frame=self.call("get_window_state",json!({"pid":w["pid"],"window_id":w["window_id"],"include_screenshot":false,"tree_format":"elements","max_elements":250})).await?;
        ensure!(frame["window_title"] == w["title"] && frame["app_name"] == w["app_name"]);
        Ok(frame)
    }
}
fn plain(s: &str) -> bool {
    !s.trim().is_empty()
        && s.len() <= 512
        && !s
            .chars()
            .any(|c| c.is_control() || matches!(c,'\u{2028}'..='\u{202e}'|'\u{2066}'..='\u{2069}'))
}
fn eligible(w: &Value) -> bool {
    // Do not let the driver operate its own approval UI, a terminal or system dialogs.
    matches!(
        w["app_name"].as_str(),
        Some("TextEdit" | "Notes" | "Заметки" | "Calculator" | "Калькулятор")
    ) && w["is_on_screen"] == true
        && w["layer"] == 0
        && w["kind"] != "window_sharing_indicator"
        && w["title"].as_str().is_some_and(plain)
        && ["pid", "window_id"]
            .iter()
            .all(|k| w[*k].as_u64().is_some_and(|n| n > 0))
}
fn title(w: &Value) -> String {
    format!(
        "{} — {} (#{} )",
        w["app_name"].as_str().unwrap(),
        w["title"].as_str().unwrap(),
        w["window_id"]
    )
}

pub(super) enum Action {
    Click,
    Type(String),
    Scroll(&'static str),
}
impl Action {
    pub(super) fn parse(text: &str) -> Option<Self> {
        Some(match text {
            "WINDOW_CLICK" => Self::Click,
            "WINDOW_UP" => Self::Scroll("up"),
            "WINDOW_DOWN" => Self::Scroll("down"),
            _ => {
                let s = text.strip_prefix("WINDOW_TYPE ")?;
                if !plain(s) {
                    return None;
                }
                Self::Type(s.into())
            }
        })
    }
    fn description(&self) -> String {
        match self {
            Self::Click => "Нажать".into(),
            Self::Type(t) => format!("Ввести: {t:?}"),
            Self::Scroll("up") => "Прокрутить вверх".into(),
            Self::Scroll(_) => "Прокрутить вниз".into(),
        }
    }
    pub(super) fn items(&self, w: &Value, f: &Value) -> Result<Vec<Value>> {
        ensure!(eligible(w) && w["pid"] == f["pid"] && w["window_id"] == f["window_id"]);
        let mut rows = vec![];
        for e in f["elements"].as_array().context("tree")? {
            let role = e["role"].as_str().unwrap_or_default();
            if role == "AXMenuBar" {
                break;
            }
            if e["enabled"] == false
                || e["subrole"] == "AXSecureTextField"
                || !e["element_token"].as_str().is_some_and(plain)
            {
                continue;
            }
            let ok = match self {
                Self::Click => {
                    matches!(role, "AXButton" | "AXCheckBox" | "AXRadioButton")
                        && e["label"].as_str().is_some_and(plain)
                }
                Self::Type(_) => matches!(role, "AXTextArea" | "AXSearchField"),
                Self::Scroll(_) => role == "AXScrollArea",
            };
            if ok {
                rows.push(e.clone())
            }
        }
        Ok(rows)
    }
    pub(super) fn command(&self, w: &Value, e: &Value) -> (&'static str, Value) {
        let mut args = json!({"target":{"kind":"window","pid":w["pid"],"window_id":w["window_id"]},"delivery_mode":"background","element_token":e["element_token"]});
        let name = match self {
            Self::Click => "click",
            Self::Type(t) => {
                args["text"] = json!(t);
                "type_text"
            }
            Self::Scroll(d) => {
                args["direction"] = json!(d);
                args["amount"] = json!(1);
                "scroll"
            }
        };
        (name, args)
    }
}
fn label(e: &Value) -> String {
    format!(
        "{} · {}",
        e["role"].as_str().unwrap(),
        e["label"]
            .as_str()
            .filter(|s| plain(s))
            .unwrap_or("без названия")
    )
}
struct Pending {
    id: String,
    expires: Instant,
    action: Action,
    items: Vec<Value>,
}
#[derive(Default)]
pub(super) struct Desktop {
    windows: Vec<Value>,
    selected: Option<Value>,
    pending: Option<Pending>,
}
impl Desktop {
    pub fn enabled(&self) -> bool {
        self.selected.is_some()
    }
    pub fn expiry(&self) -> Option<Instant> {
        self.pending.as_ref().map(|p| p.expires)
    }
    pub fn cancel(&mut self) {
        self.pending = None;
    }
    pub fn select(&mut self, index: usize) -> Result<Value> {
        let w = std::mem::take(&mut self.windows)
            .into_iter()
            .nth(index)
            .context("selection")?;
        let msg = json!({"type":"window_selected","title":title(&w)});
        self.selected = Some(w);
        Ok(msg)
    }
    pub async fn list() -> Result<(Self, Value)> {
        let windows = Driver::connect().await?.windows().await?;
        let msg = json!({"type":"windows","titles":windows.iter().map(title).collect::<Vec<_>>()});
        Ok((
            Self {
                windows,
                ..Self::default()
            },
            msg,
        ))
    }
    pub async fn prepare(mut self, action: Action) -> Result<(Self, Value)> {
        let w = self.selected.as_ref().context("grant")?;
        let frame = Driver::connect().await?.snapshot(w).await?;
        let items = action.items(w, &frame)?;
        ensure!(!items.is_empty());
        let id = Uuid::new_v4().to_string();
        let msg = json!({"type":"window_request","id":id,"action":action.description(),"choices":items.iter().map(label).collect::<Vec<_>>()});
        self.pending = Some(Pending {
            id,
            expires: Instant::now() + Duration::from_secs(30),
            action,
            items,
        });
        Ok((self, msg))
    }
    pub async fn confirm(mut self, id: String, index: usize) -> Result<(Self, Value)> {
        let p = self.pending.take().context("no approval")?;
        ensure!(p.id == id && Instant::now() < p.expires);
        let w = self.selected.as_ref().context("grant")?;
        let _lock = super::grants::BUSY.try_lock()?;
        let driver = Driver::connect().await?;
        let fresh = p.action.items(w, &driver.snapshot(w).await?)?;
        let e = p.checked(index, &fresh)?;
        let (name, args) = p.action.command(w, e);
        ensure!(Instant::now() < p.expires);
        let _response = driver.call(name, args).await?;
        Ok((
            self,
            json!({"type":"window_result","message":"Запрос передан. Проверьте результат в окне перед повтором."}),
        ))
    }
}
impl Pending {
    fn checked<'a>(&self, index: usize, fresh: &'a [Value]) -> Result<&'a Value> {
        let old = self.items.get(index).context("choice")?;
        let e = fresh.get(index).context("missing")?;
        ensure!(
            ["role", "subrole", "label", "frame", "value", "identifier"]
                .iter()
                .all(|k| old[*k] == e[*k])
        );
        ensure!(
            [&self.items[..], fresh].iter().all(|list| list
                .iter()
                .filter(|item| label(item) == label(e))
                .count()
                == 1)
        );
        Ok(e)
    }
}
#[test]
fn approval_requires_unique_unchanged_control_and_uses_fresh_token() {
    let mut button = json!({"role":"AXButton","label":"OK","element_token":"before"});
    let p = Pending {
        id: "one".into(),
        expires: Instant::now() + Duration::from_secs(30),
        action: Action::Click,
        items: vec![button.clone()],
    };
    button["element_token"] = json!("after");
    assert_eq!(
        p.checked(0, std::slice::from_ref(&button)).unwrap()["element_token"],
        "after"
    );
    assert!(p.checked(0, &[button.clone(), button.clone()]).is_err());
    button["label"] = json!("Delete");
    assert!(p.checked(0, &[button]).is_err());
    let mut desk = Desktop {
        pending: Some(p),
        ..Desktop::default()
    };
    desk.cancel();
    assert!(desk.expiry().is_none());
}
