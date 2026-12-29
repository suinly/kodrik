use super::{App, SessionId};
use crate::agent::session::picker::MAX_PAGE;
use std::{future::Future, time::Duration};
use tokio::task::JoinHandle;

#[derive(Default)]
pub(super) struct Entry {
    pub title: String,
    pub updated: Option<chrono::DateTime<chrono::Local>>,
    pub pinned: bool,
}

impl Entry {
    pub fn new(title: String, updated: Option<&str>, pinned: bool) -> Self {
        Self {
            title,
            updated: updated
                .and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok())
                .map(Into::into),
            pinned,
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

pub(super) const SEARCH_ROWS: u16 = 2;

#[derive(Default)]
pub(super) struct Pages {
    page: Option<(usize, JoinHandle<Result>)>,
    startup: bool,
}

impl Drop for Pages {
    fn drop(&mut self) {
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
            app.overlay.sessions().is_none()
                && app.recent.is_some()
                && app.transcript.messages.is_empty()
        } else {
            app.overlay.sessions().is_some() && app.sessions_loading
        };
        if !keep && let Some((_, task)) = self.page.take() {
            task.abort();
        }
        let Some(rows) = app.overlay.sessions() else {
            if app.transcript.messages.is_empty()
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

    pub(super) async fn next(&mut self) -> Result {
        match &mut self.page {
            Some((_, task)) => task.await.unwrap_or_else(|error| Err(error.into())),
            None => std::future::pending().await,
        }
    }

    pub(super) fn receive(&mut self, app: &mut App, result: Result) {
        let Some((limit, _)) = self.page.take() else {
            return;
        };
        app.sessions_loading = false;
        let Some(rows) = app.overlay.sessions_mut() else {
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
