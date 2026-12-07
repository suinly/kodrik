use std::collections::{BTreeMap, BTreeSet};

use crossterm::event::{KeyCode, KeyEvent, KeyEventKind};
use ratatui::{
    Frame,
    layout::{Constraint, Layout},
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Block, List, ListItem, ListState, Paragraph, Wrap},
};

use crate::{
    i18n::Language,
    remote::{config::MAX_REMOTE_SKILLS, protocol::SkillDescriptor},
};

pub(super) struct SkillPicker {
    rows: Vec<(String, Option<SkillDescriptor>)>,
    selected: BTreeSet<String>,
    cursor: usize,
    query: String,
    searching: bool,
    limit_reached: bool,
    pub(super) original: Vec<String>,
    ordinary_source: Option<String>,
    all: bool,
}

pub(super) enum Decision {
    KeepOpen,
    Cancel,
    Save(Vec<String>),
    SaveAll,
}

impl SkillPicker {
    pub(super) fn new(skills: Vec<SkillDescriptor>, selected: &[String]) -> Self {
        let mut rows: BTreeMap<_, _> = skills
            .into_iter()
            .map(|skill| (skill.name.clone(), Some(skill)))
            .collect();
        for name in selected {
            rows.entry(name.clone()).or_default();
        }
        Self {
            rows: rows.into_iter().collect(),
            selected: selected.iter().cloned().collect(),
            cursor: 0,
            query: String::new(),
            searching: false,
            limit_reached: false,
            original: selected.to_vec(),
            ordinary_source: None,
            all: false,
        }
    }

    pub(super) fn open_ordinary(path: &std::path::Path) -> anyhow::Result<Self> {
        use crate::agent::skills;
        let source = std::fs::read_to_string(path)?;
        let selected = skills::read_selection(&source)?;
        #[derive(serde::Deserialize)]
        struct OwnerSection {
            owner: Option<crate::config::OwnerConfig>,
        }
        let owner: OwnerSection =
            toml::from_str(&source).map_err(|_| anyhow::anyhow!("Invalid owner configuration"))?;
        let data = path.parent().expect("config has a parent");
        let space = owner.owner.map_or_else(
            || data.to_path_buf(),
            |owner| crate::spaces::personal(data, owner.user_id.get()),
        );
        let shared = skills::shared_directory(std::env::home_dir());
        let catalog = skills::catalog(&space.join("skills"), shared.as_deref())?;
        let names = selected
            .clone()
            .unwrap_or_else(|| catalog.keys().cloned().collect());
        let entries = catalog
            .into_iter()
            .map(|(name, entry)| SkillDescriptor {
                id: name.clone(),
                name,
                description: entry["description"].as_str().unwrap_or_default().into(),
                path: entry["path"].as_str().unwrap_or_default().into(),
                content_hash: String::new(),
            })
            .collect();
        let mut picker = Self::new(entries, &names);
        picker.all = selected.is_none();
        picker.ordinary_source = Some(source);
        Ok(picker)
    }

    pub(super) fn save_ordinary(
        &self,
        path: &std::path::Path,
        selected: Option<&[String]>,
    ) -> anyhow::Result<()> {
        use crate::agent::skills;
        let source = self.ordinary_source.as_deref().expect("ordinary picker");
        if skills::read_selection(source)?.as_deref() != selected {
            let edited = skills::edit_selection(source, selected)?;
            crate::commands::setup::save_config(path, Some(source), &edited)?;
        }
        Ok(())
    }

    fn visible_rows(&self) -> impl Iterator<Item = &(String, Option<SkillDescriptor>)> {
        let query = self.query.trim().to_lowercase();
        self.rows.iter().filter(move |(name, skill)| {
            query.is_empty()
                || name.contains(&query)
                || skill
                    .as_ref()
                    .is_some_and(|skill| skill.description.to_lowercase().contains(&query))
        })
    }

    fn all_selected(&self) -> bool {
        let mut available = self
            .rows
            .iter()
            .filter(|(_, skill)| skill.is_some())
            .peekable();
        self.all
            || (available.peek().is_some()
                && available.all(|(name, _)| self.selected.contains(name)))
    }

    pub(super) fn key(&mut self, key: KeyEvent) -> Decision {
        if key.modifiers.intersects(
            crossterm::event::KeyModifiers::CONTROL
                | crossterm::event::KeyModifiers::ALT
                | crossterm::event::KeyModifiers::SUPER,
        ) || key.kind == KeyEventKind::Release
        {
            return Decision::KeepOpen;
        }
        if self.searching {
            match key.code {
                KeyCode::Enter if key.kind == KeyEventKind::Press => self.searching = false,
                KeyCode::Esc if key.kind == KeyEventKind::Press => {
                    self.searching = false;
                    self.query.clear();
                    self.cursor = 0;
                }
                KeyCode::Backspace => {
                    self.query.pop();
                    self.cursor = 0;
                }
                KeyCode::Char(c) if !c.is_control() => {
                    self.query.push(c);
                    self.cursor = 0;
                }
                _ => {}
            }
            return Decision::KeepOpen;
        }
        match key.code {
            KeyCode::Char('/') if key.kind == KeyEventKind::Press => {
                self.searching = true;
                self.limit_reached = false;
            }
            KeyCode::Up | KeyCode::Char('k') => self.cursor = self.cursor.saturating_sub(1),
            KeyCode::Down | KeyCode::Char('j') => {
                let last = self.visible_rows().count().saturating_sub(1);
                self.cursor = (self.cursor + 1).min(last);
            }
            KeyCode::Char(' ') if key.kind == KeyEventKind::Press => {
                let row = self
                    .visible_rows()
                    .nth(self.cursor)
                    .map(|(name, skill)| (name.clone(), skill.is_some()));
                if let Some((name, available)) = row {
                    self.limit_reached = false;
                    self.all = false;
                    if !self.selected.remove(&name) && available {
                        if self.ordinary_source.is_some() || self.selected.len() < MAX_REMOTE_SKILLS
                        {
                            self.selected.insert(name);
                        } else {
                            self.limit_reached = true;
                        }
                    }
                }
            }
            KeyCode::Char('a') if key.kind == KeyEventKind::Press => {
                self.limit_reached = false;
                if self.all_selected() {
                    self.all = false;
                    self.selected.clear();
                } else {
                    let available: BTreeSet<_> = self
                        .rows
                        .iter()
                        .filter(|(_, skill)| skill.is_some())
                        .map(|(name, _)| name.clone())
                        .collect();
                    if self.ordinary_source.is_none() && available.len() > MAX_REMOTE_SKILLS {
                        self.limit_reached = true;
                    } else {
                        self.all = self.ordinary_source.is_some();
                        self.selected = available;
                    }
                }
            }
            KeyCode::Esc if key.kind == KeyEventKind::Press && !self.query.is_empty() => {
                self.query.clear();
                self.cursor = 0;
            }
            KeyCode::Esc if key.kind == KeyEventKind::Press => return Decision::Cancel,
            KeyCode::Enter if key.kind == KeyEventKind::Press => {
                return if self.ordinary_source.is_some() && self.all_selected() {
                    Decision::SaveAll
                } else {
                    Decision::Save(self.selected.iter().cloned().collect())
                };
            }
            _ => {}
        }
        Decision::KeepOpen
    }

    pub(super) fn render(&self, frame: &mut Frame, language: Language) {
        let accent = Style::default().fg(Color::Cyan);
        let muted = Style::default().add_modifier(Modifier::DIM);
        let areas = Layout::vertical([
            Constraint::Length(2),
            Constraint::Min(2),
            Constraint::Length(2),
            Constraint::Length(if self.searching { 1 } else { 2 }),
        ])
        .split(frame.area());
        let visible: Vec<_> = self.visible_rows().collect();
        let search = if self.searching || !self.query.is_empty() {
            format!(" / {}{}", self.query, if self.searching { "▏" } else { "" })
        } else {
            language
                .pick(
                    " / Search by name or description",
                    " / Поиск по имени или описанию",
                )
                .into()
        };
        frame.render_widget(
            Paragraph::new(search).style(if self.searching {
                accent.add_modifier(Modifier::BOLD)
            } else {
                accent
            }),
            areas[0],
        );
        let title = if self.all_selected() {
            language.pick(
                " Local skills · all enabled ",
                " Локальные скиллы · все включены ",
            )
        } else {
            language.pick(" Local skills ", " Локальные скиллы ")
        };
        let count = format!(
            " {} {} · {}/{} ",
            self.selected.len(),
            language.pick("selected", "выбрано"),
            visible.len(),
            self.rows.len()
        );
        let block = Block::bordered()
            .border_style(accent)
            .title(Span::styled(title, accent.add_modifier(Modifier::BOLD)))
            .title(Line::from(Span::styled(count, muted)).right_aligned());
        if visible.is_empty() {
            let message = if self.rows.is_empty() {
                language.pick("No local skills found", "Локальные скиллы не найдены")
            } else {
                language.pick("No matching skills", "Нет скиллов по запросу")
            };
            frame.render_widget(Paragraph::new(message).style(muted).block(block), areas[1]);
        } else {
            let items = visible.iter().map(|(name, skill)| {
                let check = if self.selected.contains(name) {
                    Span::styled("[x]", Style::default().fg(Color::Green))
                } else {
                    Span::styled("[ ]", muted)
                };
                let unavailable = if skill.is_none() {
                    language.pick(" (unavailable)", " (недоступен)")
                } else {
                    ""
                };
                ListItem::new(Line::from(vec![
                    check,
                    Span::raw(format!(" {name}")),
                    Span::styled(unavailable, Style::default().fg(Color::Yellow)),
                ]))
            });
            frame.render_stateful_widget(
                List::new(items)
                    .block(block)
                    .highlight_symbol("> ")
                    .highlight_style(accent.add_modifier(Modifier::BOLD | Modifier::REVERSED)),
                areas[1],
                &mut ListState::default().with_selected(Some(self.cursor)),
            );
        }
        let detail = if self.limit_reached {
            vec![Line::styled(
                language.pick(
                    "At most 64 skills can be selected",
                    "Можно выбрать не более 64 скиллов",
                ),
                Style::default().fg(Color::Yellow),
            )]
        } else {
            visible
                .get(self.cursor)
                .and_then(|(_, skill)| skill.as_ref())
                .map(|skill| {
                    vec![
                        Line::styled(super::ui::literal_text(&skill.path), muted),
                        Line::raw(super::ui::literal_text(&skill.description).replace('\n', " ")),
                    ]
                })
                .unwrap_or_default()
        };
        frame.render_widget(Paragraph::new(detail).wrap(Wrap { trim: false }), areas[2]);
        let help = if self.searching {
            language.pick(
                " Type to filter · Enter — results · Esc — clear",
                " Ввод — фильтр · Enter — к результатам · Esc — сброс",
            )
        } else {
            language.pick(
                " j/k ↑/↓ move · / search · Space toggle · Enter save · Esc back",
                " j/k ↑/↓ выбор · / поиск · Пробел отметить · Enter сохранить · Esc назад",
            )
        };
        let mut footer = vec![Line::styled(help, muted)];
        if !self.searching {
            footer.push(Line::styled(
                if self.all_selected() {
                    language.pick(" a — disable all skills", " a — выключить все скиллы")
                } else if self.ordinary_source.is_some() {
                    language.pick(
                        " a — enable all, including new skills",
                        " a — включить все, в том числе новые",
                    )
                } else {
                    language.pick(
                        " a — enable all available skills",
                        " a — включить все доступные скиллы",
                    )
                },
                muted,
            ));
        }
        frame.render_widget(Paragraph::new(footer), areas[3]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crossterm::event::KeyModifiers;

    #[test]
    fn remote_picker_toggles_all_as_an_explicit_allowlist() {
        let entries = ["alpha", "beta"].map(|name| SkillDescriptor {
            id: name.into(),
            name: name.into(),
            description: String::new(),
            path: String::new(),
            content_hash: String::new(),
        });
        let key = |code| KeyEvent::new(code, KeyModifiers::NONE);
        let mut picker = SkillPicker::new(entries.to_vec(), &["alpha".into()]);
        picker.key(key(KeyCode::Char('a')));
        let Decision::Save(names) = picker.key(key(KeyCode::Enter)) else {
            panic!("remote must save an explicit list");
        };
        assert_eq!(names, ["alpha", "beta"]);
        let mut picker = SkillPicker::new(entries.to_vec(), &names);
        picker.key(key(KeyCode::Char('a')));
        assert!(
            matches!(picker.key(key(KeyCode::Enter)), Decision::Save(names) if names.is_empty())
        );
    }

    #[test]
    fn remote_toggle_preserves_selection_when_catalog_exceeds_limit() {
        let entries = (0..=MAX_REMOTE_SKILLS)
            .map(|i| {
                let name = format!("skill-{i}");
                SkillDescriptor {
                    id: name.clone(),
                    name,
                    description: String::new(),
                    path: String::new(),
                    content_hash: String::new(),
                }
            })
            .collect();
        let mut picker = SkillPicker::new(entries, &["skill-0".into()]);
        picker.key(KeyEvent::new(KeyCode::Char('a'), KeyModifiers::NONE));
        assert!(picker.limit_reached);
        assert!(
            matches!(picker.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)), Decision::Save(names) if names == ["skill-0"])
        );
    }

    #[test]
    fn search_types_navigation_letters_and_only_toggles_the_visible_skill() {
        let rows = [
            ("alpha", "First"),
            ("beta", "JK workflow"),
            ("gamma", "Last"),
        ];
        let mut picker = SkillPicker::new(
            rows.into_iter()
                .map(|(name, description)| SkillDescriptor {
                    id: name.into(),
                    name: name.into(),
                    description: description.into(),
                    path: format!("/skills/{name}/SKILL.md"),
                    content_hash: String::new(),
                })
                .collect(),
            &["gamma".into()],
        );
        let key = |code| KeyEvent::new(code, KeyModifiers::NONE);
        for c in ['j', 'j', 'k', ' '] {
            picker.key(key(KeyCode::Char(c)));
        }
        assert!(
            matches!(picker.key(key(KeyCode::Enter)), Decision::Save(names) if names == ["beta", "gamma"])
        );
        picker.key(key(KeyCode::Char('/')));
        for c in ['j', 'k', ' ', 'x'] {
            picker.key(key(KeyCode::Char(c)));
        }
        picker.key(key(KeyCode::Backspace));
        assert!(matches!(
            picker.key(key(KeyCode::Enter)),
            Decision::KeepOpen
        ));
        picker.key(key(KeyCode::Char(' ')));
        assert!(
            matches!(picker.key(key(KeyCode::Enter)), Decision::Save(names) if names == ["gamma"])
        );
        assert!(matches!(picker.key(key(KeyCode::Esc)), Decision::KeepOpen));
        assert!(matches!(picker.key(key(KeyCode::Esc)), Decision::Cancel));
    }

    #[test]
    fn ordinary_manual_full_selection_is_displayed_and_saved_as_all() {
        let data = tempfile::tempdir().unwrap();
        let path = data.path().join("config.toml");
        let remote = "[remote]\nskills = ['keep-remote']\n";
        let source = format!("skills = []\n{remote}");
        std::fs::write(&path, &source).unwrap();
        let mut picker = SkillPicker::new(
            vec![SkillDescriptor {
                id: "alpha".into(),
                name: "alpha".into(),
                description: String::new(),
                path: String::new(),
                content_hash: String::new(),
            }],
            &[],
        );
        picker.ordinary_source = Some(source);
        let key = |code| KeyEvent::new(code, KeyModifiers::NONE);
        assert!(
            matches!(picker.key(key(KeyCode::Enter)), Decision::Save(names) if names.is_empty())
        );
        picker.key(key(KeyCode::Char(' ')));
        assert!(matches!(picker.key(key(KeyCode::Enter)), Decision::SaveAll));
        let mut terminal =
            ratatui::Terminal::new(ratatui::backend::TestBackend::new(72, 10)).unwrap();
        terminal
            .draw(|frame| picker.render(frame, Language::En))
            .unwrap();
        let screen: String = terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|cell| cell.symbol())
            .collect();
        assert!(screen.contains("Local skills · all enabled"));
        picker.save_ordinary(&path, None).unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), remote);
    }

    #[test]
    fn ordinary_picker_saves_selection_and_restores_all_without_touching_remote() {
        let data = tempfile::tempdir().unwrap();
        let path = data.path().join("config.toml");
        let remote = "[remote]\nskills = ['keep-remote']\n";
        std::fs::write(&path, format!("skills = []\n{remote}")).unwrap();
        let mut picker = SkillPicker::open_ordinary(&path).unwrap();
        let key = |code| KeyEvent::new(code, KeyModifiers::NONE);
        assert!(
            matches!(picker.key(key(KeyCode::Enter)), Decision::Save(names) if names.is_empty())
        );
        picker.key(key(KeyCode::Char('a')));
        assert!(matches!(picker.key(key(KeyCode::Enter)), Decision::SaveAll));
        picker.save_ordinary(&path, None).unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), remote);

        let mut picker = SkillPicker::open_ordinary(&path).unwrap();
        picker.key(key(KeyCode::Char('a')));
        let Decision::Save(names) = picker.key(key(KeyCode::Enter)) else {
            panic!("a must turn off all skills when all are enabled");
        };
        assert!(names.is_empty());
        picker.save_ordinary(&path, Some(&names)).unwrap();
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            format!("skills = []\n{remote}")
        );
    }

    #[test]
    fn picker_displays_selection_and_has_explicit_save_and_cancel() {
        let mut picker = SkillPicker::new(
            vec![SkillDescriptor {
                id: "review".into(),
                name: "review".into(),
                description: "Review changes".into(),
                path: "/skills/review/SKILL.md".into(),
                content_hash: String::new(),
            }],
            &["gone".into()],
        );
        let mut terminal =
            ratatui::Terminal::new(ratatui::backend::TestBackend::new(72, 10)).unwrap();
        let key = |code| KeyEvent::new(code, KeyModifiers::NONE);
        assert!(matches!(
            picker.key(key(KeyCode::Char(' '))),
            Decision::KeepOpen
        ));
        picker.key(key(KeyCode::Down));
        picker.key(key(KeyCode::Char(' ')));
        terminal
            .draw(|frame| picker.render(frame, Language::En))
            .unwrap();
        let screen = terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|cell| cell.symbol())
            .collect::<String>();
        assert!(screen.contains("[x] review") && screen.contains("Review changes"));
        assert!(screen.contains("[ ] gone (unavailable)"));
        assert!(screen.contains("Search by name or description"));
        let cells = terminal.backend().buffer().content();
        assert!(cells.iter().any(|cell| cell.fg == Color::Cyan));
        assert!(cells.iter().any(|cell| cell.fg == Color::Yellow));
        assert!(
            cells
                .iter()
                .any(|cell| cell.modifier.contains(Modifier::REVERSED))
        );
        assert!(
            matches!(picker.key(key(KeyCode::Enter)), Decision::Save(names) if names == ["review"])
        );
        assert!(matches!(picker.key(key(KeyCode::Esc)), Decision::Cancel));
    }
}
