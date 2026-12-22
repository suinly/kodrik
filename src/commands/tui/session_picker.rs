use super::{App, SessionId};
use crate::agent::session::picker::MAX_PAGE;
use std::{future::Future, time::Duration};
use tokio::task::JoinHandle;

#[derive(Default)]
pub(super) struct Entry {
    pub title: String,
    pub updated: Option<chrono::DateTime<chrono::Local>>,
    pub pinned: bool,
    pub preview: Option<String>,
}

impl Entry {
    pub fn new(title: String, updated: Option<&str>, pinned: bool) -> Self {
        Self {
            title,
            updated: updated
                .and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok())
                .map(Into::into),
            pinned,
            preview: None,
        }
    }

    pub fn date(&self, language: crate::i18n::Language, today: chrono::NaiveDate) -> String {
        if self.pinned {
            return language.pick("Pinned", "Закреплено").into();
        }
        let Some(time) = self.updated else {
            return String::new();
        };
        match (today - time.date_naive()).num_days() {
            0 => language.pick("Today", "Сегодня").into(),
            1 => language.pick("Yesterday", "Вчера").into(),
            _ => time.format("%d.%m.%Y").to_string(),
        }
    }
}

pub(super) type Rows = Vec<(SessionId, Entry)>;
type Result = anyhow::Result<Rows>;
pub(super) enum Update {
    Page(Result),
    Preview(String),
}

pub(super) const SEARCH_ROWS: u16 = 2;

#[derive(Default)]
pub(super) struct Pages {
    page: Option<(usize, JoinHandle<Result>)>,
    startup: bool,
    preview: Option<(SessionId, JoinHandle<String>)>,
}

impl Drop for Pages {
    fn drop(&mut self) {
        if let Some((_, task)) = &self.preview {
            task.abort();
        }
        if let Some((_, task)) = &self.page {
            task.abort();
        }
    }
}

impl Pages {
    pub(super) fn refresh<F>(&mut self, app: &mut App, load: impl FnOnce(String, usize, usize) -> F)
    where
        F: Future<Output = Result> + Send + 'static,
    {
        let keep = if self.startup {
            app.sessions.is_none() && app.recent.is_some() && app.messages.is_empty()
        } else {
            app.sessions.is_some() && app.sessions_loading
        };
        if !keep && let Some((_, task)) = self.page.take() {
            task.abort();
        }
        let Some(rows) = &app.sessions else {
            if app.messages.is_empty()
                && app.recent.is_none()
                && self.page.is_none()
                && app.remote_grant.is_none()
            {
                let request = load(String::new(), 3, 0);
                app.recent = Some(Vec::new());
                self.startup = true;
                self.page = Some((3, tokio::spawn(request)));
            }
            return;
        };
        if app.sessions_loading
            || app.sessions_error.is_some()
            || !app.sessions_more
            || app.session_index + 2 < rows.len()
        {
            return;
        }
        let limit = crossterm::terminal::size().map_or(1, |(_, height)| {
            usize::from(height.saturating_sub(2 + SEARCH_ROWS)).clamp(1, MAX_PAGE)
        });
        let offset = app.sessions_offset;
        let query = app.sessions_query.clone();
        let debounce = offset == 0 && !query.is_empty();
        let request = load(query, limit, offset);
        self.startup = false;
        app.sessions_loading = true;
        self.page = Some((
            limit,
            tokio::spawn(async move {
                if debounce {
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }
                request.await
            }),
        ));
    }

    pub fn preview<F>(&mut self, app: &App, load: impl FnOnce(SessionId) -> F)
    where
        F: Future<Output = Option<String>> + Send + 'static,
    {
        let target = app
            .sessions
            .as_ref()
            .and_then(|rows| rows.get(app.session_index))
            .filter(|(_, entry)| {
                entry.preview.is_none()
                    && crossterm::terminal::size().is_ok_and(|(w, h)| w >= 100 && h >= 12)
            })
            .map(|(id, _)| id);
        if self.preview.as_ref().map(|(id, _)| id) == target {
            return;
        }
        if let Some((_, task)) = self.preview.take() {
            task.abort();
        }
        if let Some(id) = target {
            let request = load(id.clone());
            self.preview = Some((
                id.clone(),
                tokio::spawn(async move {
                    tokio::time::sleep(Duration::from_millis(180)).await;
                    request
                        .await
                        .unwrap_or_default()
                        .chars()
                        .take(240)
                        .collect()
                }),
            ));
        }
    }

    async fn next_task<K, T>(
        slot: &mut Option<(K, JoinHandle<T>)>,
    ) -> std::result::Result<T, tokio::task::JoinError> {
        match slot {
            Some((_, task)) => task.await,
            None => std::future::pending().await,
        }
    }

    fn receive_preview(&mut self, app: &mut App, text: String) {
        if let Some((id, _)) = self.preview.take()
            && let Some((_, entry)) = app
                .sessions
                .as_mut()
                .and_then(|rows| rows.get_mut(app.session_index))
                .filter(|(key, _)| key == &id)
        {
            entry.preview = Some(text);
        }
    }

    pub(super) async fn next(&mut self) -> Update {
        tokio::select! {
            text = Self::next_task(&mut self.preview) => Update::Preview(text.unwrap_or_default()),
            page = Self::next_task(&mut self.page) => Update::Page(page.unwrap_or_else(|error|Err(error.into()))),
        }
    }

    pub(super) fn receive(&mut self, app: &mut App, result: Update) {
        let result = match result {
            Update::Page(page) => page,
            Update::Preview(text) => return self.receive_preview(app, text),
        };
        let Some((limit, _)) = self.page.take() else {
            return;
        };
        app.sessions_loading = false;
        let Some(rows) = app.sessions.as_mut() else {
            app.recent = Some(result.unwrap_or_default());
            return;
        };
        match result {
            Ok(page) => {
                app.sessions_offset += page.len();
                app.sessions_more = page.len() == limit;
                for row in page {
                    if !rows.iter().any(|(id, _)| id == &row.0) {
                        rows.push(row);
                    }
                }
            }
            Err(error) => app.sessions_error = Some(error.to_string()),
        }
    }
}
