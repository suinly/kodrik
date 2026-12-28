use super::*;

#[derive(Default)]
pub(super) struct Grants {
    pub entries: Vec<String>,
    selected: Vec<String>,
    pub mac: bool,
    pub pending: Option<(String, bool, Instant)>,
}

impl Grants {
    pub fn select(&mut self, indices: &Value) -> anyhow::Result<()> {
        self.selected.clear();
        let ids: Vec<usize> = serde_json::from_value(indices.clone())?;
        anyhow::ensure!(ids.len() <= self.entries.len());
        let mut selected = Vec::with_capacity(ids.len());
        for i in ids {
            let entry = self
                .entries
                .get(i)
                .ok_or_else(|| anyhow::anyhow!("Unknown entry"))?;
            anyhow::ensure!(!selected.contains(entry));
            selected.push(entry.clone());
        }
        self.selected = selected;
        Ok(())
    }
    pub fn prompt(&self, input: String) -> anyhow::Result<String> {
        if self.selected.is_empty() && !self.mac {
            return Ok(input);
        }
        let mut data: Value = serde_json::from_str(&input)?;
        if !self.selected.is_empty() {
            data["selected_profile"] = json!(self.selected);
        }
        if self.mac {
            data["mac_audio_confirmation_available"] = json!(true);
        }
        Ok(data.to_string())
    }
    pub fn reset_work(&mut self) {
        self.pending = None;
    }
    pub fn request(&mut self, muted: bool) -> Option<String> {
        if !self.mac || self.pending.is_some() {
            return None;
        }
        let id = Uuid::new_v4().to_string();
        self.pending = Some((id.clone(), muted, Instant::now()));
        Some(id)
    }
    pub fn take(&mut self, id: &str) -> Option<bool> {
        let (expected, muted, at) = self.pending.take()?;
        (self.mac && id == expected && at.elapsed() < Duration::from_secs(30)).then_some(muted)
    }
}

// Only fixed operations on the local default output. Never queue a delayed change.
pub(super) static BUSY: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
pub(super) async fn set_muted(muted: bool) -> bool {
    let Ok(_lock) = BUSY.try_lock() else {
        return false;
    };
    if !cfg!(target_os = "macos") || cfg!(test) {
        return false;
    }
    let script = if muted {
        "set volume with output muted"
    } else {
        "set volume without output muted"
    };
    let mut cmd = tokio::process::Command::new("/usr/bin/osascript");
    cmd.args(["-e", script]).kill_on_drop(true);
    matches!(timeout(Duration::from_secs(2),cmd.output()).await,Ok(Ok(result)) if result.status.success())
}
