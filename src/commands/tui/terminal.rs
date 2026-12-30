use std::{io, panic};

use crossterm::{
    SynchronizedUpdate,
    cursor::Show,
    event::{DisableMouseCapture, EnableMouseCapture},
    execute,
    terminal::{self, EnterAlternateScreen, LeaveAlternateScreen},
};
#[cfg(not(windows))]
use crossterm::{
    event::{
        DisableBracketedPaste, DisableFocusChange, EnableBracketedPaste, EnableFocusChange,
        KeyboardEnhancementFlags, PopKeyboardEnhancementFlags, PushKeyboardEnhancementFlags,
    },
    style::Print,
};
use ratatui::{Terminal, backend::CrosstermBackend};

use super::{app::App, directory_prompt::DirectoryPrompt, ui};
use crate::i18n::Language;

mod graphics;
pub(super) use graphics::preview_size;

#[cfg(windows)]
type TerminalOutput = FrameOutput<io::Stderr>;
#[cfg(not(windows))]
type TerminalOutput = io::Stderr;

#[cfg(any(windows, test))]
struct FrameOutput<W> {
    output: W,
    pending: Vec<u8>,
    batching: bool,
}

#[cfg(any(windows, test))]
impl<W: io::Write> FrameOutput<W> {
    fn new(output: W) -> Self {
        Self {
            output,
            pending: Vec::new(),
            batching: false,
        }
    }
}

#[cfg(any(windows, test))]
impl<W: io::Write> io::Write for FrameOutput<W> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.pending.extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        if self.batching {
            return Ok(());
        }
        let result = self.output.write_all(&self.pending);
        self.pending.clear();
        result?;
        self.output.flush()
    }
}

#[cfg(any(windows, test))]
fn draw_frame<W: io::Write>(
    terminal: &mut Terminal<CrosstermBackend<FrameOutput<W>>>,
    render: impl FnOnce(&mut ratatui::Frame),
) -> io::Result<()> {
    #[cfg(windows)]
    use crossterm::Command;
    use io::Write;

    // WinAPI fallbacks need immediate flushes to preserve ordering with ANSI writes.
    #[cfg(windows)]
    if !crossterm::cursor::MoveTo(0, 0).is_ansi_code_supported() {
        return terminal.draw(render).map(|_| ());
    }
    // Ratatui flushes after showing the cursor, then moves it in a separate write.
    terminal.backend_mut().writer_mut().batching = true;
    let result = terminal.draw(render).map(|_| ());
    let output = terminal.backend_mut().writer_mut();
    output.batching = false;
    if result.is_err() {
        output.pending.clear();
    }
    result?;
    output.flush()
}

impl Tui {
    fn render_frame(&mut self, render: impl FnOnce(&mut ratatui::Frame)) -> io::Result<()> {
        #[cfg(windows)]
        return draw_frame(&mut self.terminal, render);
        #[cfg(not(windows))]
        self.terminal.draw(render).map(|_| ())
    }
}

pub struct Tui {
    terminal: Terminal<CrosstermBackend<TerminalOutput>>,
    graphics: graphics::Graphics,
}

impl Tui {
    pub fn enter() -> anyhow::Result<Self> {
        Self::enter_with_keys(false)
    }

    pub fn enter_remote() -> anyhow::Result<Self> {
        Self::enter_with_keys(true)
    }

    fn enter_with_keys(report_key_events: bool) -> anyhow::Result<Self> {
        let previous_hook = panic::take_hook();
        panic::set_hook(Box::new(move |info| {
            let _ = reset();
            previous_hook(info);
        }));
        terminal::enable_raw_mode()?;
        let result = (|| {
            execute!(io::stderr(), EnterAlternateScreen)?;
            let graphics = graphics::Graphics::detect();
            enable_input_modes(io::stderr(), report_key_events)?;
            let output = io::stderr();
            #[cfg(windows)]
            let output = FrameOutput::new(output);
            let mut terminal = Terminal::new(CrosstermBackend::new(output))?;
            terminal.hide_cursor()?;
            Ok(Self { terminal, graphics })
        })();
        if result.is_err() {
            let _ = reset();
        }
        result
    }

    pub(super) fn supports_images(&self) -> bool {
        self.graphics.enabled()
    }

    pub fn draw(&mut self, app: &mut App) -> anyhow::Result<()> {
        app.view.image_cell = self.graphics.cell_size();
        if app.approval.is_some()
            || app.overlay.audit().is_some()
            || app.overlay.models().is_some()
            || app.remote_grant.is_some()
            || app.overlay.skills().is_some()
            || app.question_visible()
            || app.navigation.selected.is_some()
        {
            self.terminal.hide_cursor()?;
        }
        let selection = app.view.selection_id();
        io::stderr().sync_update(|_| self.draw_transcript(app, selection.is_some()))??;
        Ok(())
    }

    fn draw_transcript(&mut self, app: &mut App, selecting: bool) -> io::Result<()> {
        self.render_frame(|frame| ui::render(app, frame))?;
        let visible = if app.approval.is_some()
            || app.remote_grant.is_some()
            || app.overlay.is_open()
            || app.question_visible()
            || selecting
        {
            Vec::new()
        } else {
            app.view.visible_previews()
        };
        self.graphics
            .sync(visible.into_iter().filter_map(|(message, index, rect)| {
                Some((
                    app.transcript.history_images.get(&message)?.get(index)?,
                    rect,
                ))
            }))?;
        Ok(())
    }

    pub(super) fn draw_connecting(
        &mut self,
        language: Language,
        failure: Option<&str>,
    ) -> anyhow::Result<ratatui::layout::Rect> {
        use super::theme;
        use ratatui::{
            layout::Rect,
            widgets::{Paragraph, Wrap},
        };
        let mut button = Rect::default();
        io::stderr().sync_update(|_| {
            self.render_frame(|frame| {
                let area = frame.area();
                let message =
                    Paragraph::new(failure.unwrap_or(
                        language.pick("Connecting to server…", "Подключение к серверу…"),
                    ))
                    .centered()
                    .wrap(Wrap { trim: true });
                let height = (message.line_count(area.width) as u16).max(1);
                let top = area.height.saturating_sub(height + 4) / 2;
                frame.render_widget(
                    message,
                    Rect::new(0, top, area.width, height.min(area.height - top)),
                );
                if failure.is_some() && top + height < area.height {
                    let label =
                        language.pick(" F5 · Retry connection ", " F5 · Повторить подключение ");
                    let width = (label.chars().count() as u16).min(area.width);
                    let row = (top + height + 1).min(area.height - 1);
                    button = Rect::new((area.width - width) / 2, row, width, 1);
                    frame.render_widget(
                        Paragraph::new(label).style(theme::command_selected()),
                        button,
                    );
                    if row + 2 < area.height {
                        frame.render_widget(
                            Paragraph::new(language.pick("Ctrl+C · Exit", "Ctrl+C · Выйти"))
                                .centered(),
                            Rect::new(0, row + 2, area.width, 1),
                        );
                    }
                }
                theme::apply(frame);
            })
        })??;
        Ok(button)
    }

    pub fn draw_directory_prompt(
        &mut self,
        prompt: &DirectoryPrompt,
        language: Language,
    ) -> anyhow::Result<bool> {
        let mut can_allow = false;
        io::stderr().sync_update(|_| -> io::Result<()> {
            self.graphics.sync(std::iter::empty())?;
            self.terminal.hide_cursor()?;
            self.render_frame(|frame| can_allow = prompt.render(frame, language))
        })??;
        Ok(can_allow)
    }

    pub fn clear(&mut self) -> anyhow::Result<()> {
        self.graphics.sync(std::iter::empty())?;
        self.terminal.clear()?;
        Ok(())
    }

    pub fn exit(&mut self) -> anyhow::Result<()> {
        let _ = self.graphics.sync(std::iter::empty());
        reset()?;
        Ok(())
    }

    pub fn copy_to_terminal(&mut self, sequence: &str) -> io::Result<()> {
        use io::Write;
        let mut output = io::stderr().lock();
        output.write_all(sequence.as_bytes())?;
        output.flush()
    }
}

fn reset() -> io::Result<()> {
    if !terminal::is_raw_mode_enabled()? {
        return Ok(());
    }
    // On Windows, disabling mouse capture restores the mode saved *after* entering raw mode.
    let input_result = disable_input_modes(io::stderr());
    let raw_result = terminal::disable_raw_mode();
    let screen_result = execute!(io::stderr(), LeaveAlternateScreen, Show);
    input_result.and(raw_result).and(screen_result)
}

// ConPTY translates SGR reports into native mouse records. Legacy X10 reports
// can instead arrive as keystrokes (ESC [ M followed by button and coordinates).
#[cfg(any(windows, test))]
fn windows_mouse_encoding(mut output: impl io::Write, enabled: bool) -> io::Result<()> {
    output.write_all(if enabled {
        b"\x1b[?1006h"
    } else {
        b"\x1b[?1006l"
    })?;
    output.flush()
}

#[test]
fn windows_tests_mouse_capture_requests_sgr_encoding_not_x10_or_vt_paste() {
    let mut output = Vec::new();
    windows_mouse_encoding(&mut output, true).unwrap();
    assert_eq!(output, b"\x1b[?1006h");
    output.clear();
    windows_mouse_encoding(&mut output, false).unwrap();
    assert_eq!(output, b"\x1b[?1006l");
}

#[cfg(windows)]
fn enable_input_modes(mut output: impl io::Write, _: bool) -> io::Result<()> {
    use crossterm::Command;
    execute!(output, EnableMouseCapture)?;
    if Show.is_ansi_code_supported() {
        windows_mouse_encoding(output, true)?;
    }
    Ok(())
}

#[cfg(windows)]
fn disable_input_modes(mut output: impl io::Write) -> io::Result<()> {
    use crossterm::Command;
    let capture = execute!(output, DisableMouseCapture);
    if Show.is_ansi_code_supported() {
        capture.and(windows_mouse_encoding(output, false))
    } else {
        capture
    }
}

#[cfg(not(windows))]
fn enable_input_modes(mut output: impl io::Write, report_key_events: bool) -> io::Result<()> {
    execute!(
        output,
        Print("\x1b[?1007l"),
        EnableMouseCapture,
        // Select motion tracking last so Ghostty reports hover as well as dragging.
        Print("\x1b[?1003h"),
        EnableFocusChange,
        EnableBracketedPaste
    )?;
    execute!(
        output,
        PushKeyboardEnhancementFlags(
            KeyboardEnhancementFlags::DISAMBIGUATE_ESCAPE_CODES
                | if report_key_events {
                    KeyboardEnhancementFlags::REPORT_EVENT_TYPES
                } else {
                    KeyboardEnhancementFlags::empty()
                }
        )
    )?;
    Ok(())
}

#[cfg(not(windows))]
fn disable_input_modes(mut output: impl io::Write) -> io::Result<()> {
    execute!(
        output,
        PopKeyboardEnhancementFlags,
        DisableBracketedPaste,
        DisableMouseCapture,
        DisableFocusChange,
        Print("\x1b[?1007l")
    )
}

impl Drop for Tui {
    fn drop(&mut self) {
        let _ = self.graphics.sync(std::iter::empty());
        let _ = reset();
    }
}

// On Windows the mode commands use Win32 directly, not the injected writer.
#[cfg(all(test, not(windows)))]
mod tests {
    use super::*;

    #[test]
    fn short_input_and_cursor_are_sent_in_the_same_terminal_write() {
        use ratatui::{TerminalOptions, Viewport, layout::Rect};

        #[derive(Default)]
        struct Writes(Vec<Vec<u8>>);
        impl io::Write for Writes {
            fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
                self.0.push(bytes.to_vec());
                Ok(bytes.len())
            }
            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }

        let writer = FrameOutput::new(Writes::default());
        let mut terminal = Terminal::with_options(
            CrosstermBackend::new(writer),
            TerminalOptions {
                viewport: Viewport::Fixed(Rect::new(0, 0, 80, 12)),
            },
        )
        .unwrap();
        let mut app = App::default();
        app.insert_input("ab");
        draw_frame(&mut terminal, |frame| ui::render(&mut app, frame)).unwrap();
        terminal.backend_mut().writer_mut().output.0.clear();
        app.insert_input("X");
        draw_frame(&mut terminal, |frame| ui::render(&mut app, frame)).unwrap();
        let writes = &terminal.backend().writer().output.0;
        assert_eq!(writes.len(), 1, "{writes:?}");
        let output = String::from_utf8_lossy(&writes[0]);
        assert!(
            output.contains('X') && output.contains("\x1b[10;7H"),
            "{output:?}"
        );
    }

    #[test]
    fn keyboard_protocol_is_enabled_and_reset() {
        let mut output = Vec::new();
        enable_input_modes(&mut output, false).unwrap();
        assert!(output.windows(5).any(|bytes| bytes == b"\x1b[>1u"));
        output.clear();
        disable_input_modes(&mut output).unwrap();
        assert!(output.windows(5).any(|bytes| bytes == b"\x1b[<1u"));
    }

    #[test]
    fn input_modes_preserve_write_errors() {
        struct BrokenWriter;
        impl io::Write for BrokenWriter {
            fn write(&mut self, _: &[u8]) -> io::Result<usize> {
                Err(io::ErrorKind::BrokenPipe.into())
            }
            fn flush(&mut self) -> io::Result<()> {
                Err(io::ErrorKind::BrokenPipe.into())
            }
        }
        assert_eq!(
            enable_input_modes(BrokenWriter, false).unwrap_err().kind(),
            io::ErrorKind::BrokenPipe
        );
        assert_eq!(
            disable_input_modes(BrokenWriter).unwrap_err().kind(),
            io::ErrorKind::BrokenPipe
        );
    }

    #[test]
    fn ghostty_finishes_in_motion_tracking_with_sgr_coordinates() {
        // Ghostty's stream handler sets tracking to None on ANY mouse-mode reset.
        // See ghostty v1.4.0 src/terminal/stream_terminal.zig, mouse_event_* cases.
        let mut output = Vec::new();
        enable_input_modes(&mut output, false).unwrap();
        let mut tracking = None;
        let mut sgr = false;
        for sequence in output.split(|byte| *byte == 0x1b) {
            let Some(sequence) = sequence.strip_prefix(b"[?") else {
                continue;
            };
            let Some(final_index) = sequence.iter().position(|byte| matches!(byte, b'h' | b'l'))
            else {
                continue;
            };
            let enabled = sequence[final_index] == b'h';
            match &sequence[..final_index] {
                b"9" | b"1000" | b"1002" | b"1003" => {
                    tracking = enabled.then_some(sequence[..final_index].to_vec());
                }
                b"1006" => sgr = enabled,
                _ => {}
            }
        }
        assert_eq!(tracking.as_deref(), Some(b"1003".as_slice()));
        assert!(sgr);
    }

    #[test]
    fn mouse_and_focus_reporting_are_enabled_and_reset_on_exit() {
        let mut output = Vec::new();
        enable_input_modes(&mut output, false).unwrap();
        let enabled = String::from_utf8(output.clone()).unwrap();
        assert!(enabled.contains("\x1b[?1007l"));
        for mode in [1000, 1002, 1006, 1004, 2004] {
            assert!(enabled.contains(&format!("\x1b[?{mode}h")));
        }

        output.clear();
        disable_input_modes(&mut output).unwrap();
        let disabled = String::from_utf8(output).unwrap();
        assert!(disabled.contains("\x1b[?1007l"));
        for mode in [1000, 1002, 1003, 1006, 1004, 2004] {
            assert!(disabled.contains(&format!("\x1b[?{mode}l")));
        }

        let mut app = App::default();
        for (key, expected) in [
            (crossterm::event::KeyCode::Up, 1),
            (crossterm::event::KeyCode::Down, 0),
            (crossterm::event::KeyCode::Down, 0),
        ] {
            app.update(crossterm::event::KeyEvent::new(
                key,
                crossterm::event::KeyModifiers::NONE,
            ));
            assert_eq!(app.scroll, expected);
        }
    }
}
