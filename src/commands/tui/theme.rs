use ratatui::{
    Frame,
    style::{Color, Style},
};
use std::sync::LazyLock;

// Catppuccin Mocha and Latte, https://catppuccin.com/palette/
pub(super) static LIGHT: LazyLock<bool> = LazyLock::new(|| {
    std::env::var("COLORFGBG")
        .is_ok_and(|value| matches!(value.rsplit(';').next(), Some("7" | "15")))
});

fn pair(mocha: u32, latte: u32) -> Color {
    Color::from_u32(if *LIGHT { latte } else { mocha })
}

pub fn surface() -> Color {
    pair(0x313244, 0xe6e9ef)
}
pub fn focus() -> Color {
    pair(0x45475a, 0xccd0da)
}
pub fn selection() -> Color {
    pair(0x585b70, 0xbcc0cc)
}
pub fn accent() -> Color {
    pair(0x89b4fa, 0x1e66f5)
}
pub fn working_shimmer(frame: usize, column: u16) -> Color {
    match (frame % 16).abs_diff(usize::from(column) + 2) {
        0 => pair(0xffffff, 0x333333),
        1 => pair(0xe0e0e0, 0x444444),
        2 => pair(0xc4c4c4, 0x555555),
        _ => muted(),
    }
}
pub fn working_star(frame: usize) -> (&'static str, Color) {
    match (frame % 12).abs_diff(6) {
        0 => ("·", pair(0x6076a0, 0x879bd0)),
        1 => ("·", pair(0x6a85b6, 0x708dd8)),
        2 => ("✧", pair(0x7495cd, 0x547fe2)),
        3 => ("✧", pair(0x7fa5e4, 0x3972ec)),
        4 => ("✦", accent()),
        5 => ("✦", pair(0xa6c8fc, 0x1856dc)),
        _ => ("✦", pair(0xc2dcff, 0x1246c4)),
    }
}

pub fn muted() -> Color {
    pair(0xa6adc8, 0x5c5f77)
}
pub fn text() -> Color {
    pair(0xcdd6f4, 0x4c4f69)
}
pub fn logo() -> [Color; 3] {
    // Sample the top, middle and bottom of the six-row SVG brand gradient.
    [
        pair(0xc2d1eb, 0x9ba7bc),
        pair(0x7c9ed4, 0x637eaa),
        pair(0x4e7cc5, 0x3e639e),
    ]
}

pub fn panel() -> Style {
    Style::default().bg(surface()).fg(text())
}
pub fn selected() -> Style {
    panel().fg(accent()).bold()
}

pub fn command_selected() -> Style {
    Style::default()
        .bg(pair(0x89b4fa, 0x1856dc))
        .fg(pair(0x11111b, 0xeff1f5))
        .bold()
}

pub fn color(color: Color) -> Color {
    match color {
        Color::Reset | Color::White => text(),
        Color::Gray | Color::DarkGray => muted(),
        Color::Black => surface(),
        Color::Blue | Color::LightBlue => accent(),
        Color::Green | Color::LightGreen => pair(0xa6e3a1, 0x40a02b),
        Color::Yellow | Color::LightYellow => pair(0xf9e2af, 0xdf8e1d),
        Color::Cyan | Color::LightCyan => pair(0x94e2d5, 0x179299),
        Color::Red | Color::LightRed => pair(0xf38ba8, 0xd20f39),
        Color::Magenta | Color::LightMagenta => pair(0xcba6f7, 0x8839ef),
        other => other,
    }
}

// History, Markdown and empty cells can reset styles during rendering.
pub fn apply(frame: &mut Frame) {
    let foreground = text();
    for cell in &mut frame.buffer_mut().content {
        cell.bg = match cell.bg {
            Color::Reset => Color::Reset,
            Color::Cyan => focus(),
            other => color(other),
        };
        cell.fg = if cell.fg == Color::Reset {
            foreground
        } else {
            color(cell.fg)
        };
    }
}
