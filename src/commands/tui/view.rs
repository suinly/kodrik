use std::{
    collections::HashSet,
    ops::Range,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
};

use crossterm::event::{MouseButton, MouseEvent, MouseEventKind};
use ratatui::{
    buffer::Buffer,
    layout::{Position, Rect},
    style::{Color, Style},
    text::{Line, Span},
    widgets::{Paragraph, Widget, Wrap},
};

use super::{
    app::{AppMessage, AppMessageRole},
    theme,
    transcript::ToolRow,
    ui,
};

#[derive(Clone)]
struct Row {
    working_title: u16,
    display: Line<'static>,
    source: Arc<str>,
    range: Range<usize>,
    x: u16,
    semantic: bool,
}

impl Row {
    fn capture(buffer: &Buffer, y: u16) -> Self {
        let mut spans: Vec<Span<'static>> = Vec::new();
        let mut text = String::new();
        let mut x = buffer.area.x;
        while x < buffer.area.right() {
            let cell = &buffer[(x, y)];
            let symbol = cell.symbol();
            let style = cell.style();
            if let Some(last) = spans.last_mut().filter(|last| last.style == style) {
                last.content.to_mut().push_str(symbol);
            } else {
                spans.push(Span::styled(symbol.to_owned(), style));
            }
            text.push_str(symbol);
            x = x.saturating_add(Span::raw(symbol).width().max(1) as u16);
        }
        let source: Arc<str> = Arc::from(text.trim_end_matches(' '));
        Self {
            working_title: 0,
            display: Line::from(spans),
            range: 0..source.len(),
            source,
            x: buffer.area.x,
            semantic: false,
        }
    }

    fn byte_at(&self, column: u16, end: bool) -> usize {
        if column < self.x {
            return self.range.start;
        }
        let target = column.saturating_sub(self.x) as usize;
        let span = Span::raw(&self.source[self.range.clone()]);
        let mut cells = 0;
        let mut byte = self.range.start;
        for grapheme in span.styled_graphemes(Style::default()) {
            byte += self.source[byte..self.range.end]
                .find(grapheme.symbol)
                .unwrap();
            let width = Span::raw(grapheme.symbol).width();
            if cells + width > target {
                return if end {
                    byte + grapheme.symbol.len()
                } else {
                    byte
                };
            }
            cells += width;
            byte += grapheme.symbol.len();
        }
        self.range.end
    }

    fn snap_column(&self, column: u16) -> u16 {
        if column < self.x {
            return column;
        }
        let mut x = self.x;
        for grapheme in
            Span::raw(&self.source[self.range.clone()]).styled_graphemes(Style::default())
        {
            let width = Span::raw(grapheme.symbol).width() as u16;
            if column >= x && column < x.saturating_add(width) {
                return x;
            }
            x = x.saturating_add(width);
        }
        column
    }

    fn blank(width: u16, bg: Color) -> Self {
        Self {
            working_title: 0,
            display: Line::styled(" ".repeat(width as usize), Style::default().bg(bg)),
            source: Arc::from(""),
            range: 0..0,
            x: 0,
            semantic: false,
        }
    }
}

struct Block {
    content: String,
    role: Option<AppMessageRole>,
    rows: Vec<Row>,
    previews: Vec<(usize, u16, u16)>,
    tool: Option<ToolRow>,
}

// Tool output may exceed u16::MAX rows. Build semantic rows directly, never a full buffer.
fn tool_block(message: &AppMessage, width: u16) -> Block {
    Block {
        content: message.content.clone(),
        role: Some(message.role),
        rows: tool_rows(message, width, 3, "●", false),
        previews: Vec::new(),
        tool: None,
    }
}

fn tool_rows(
    message: &AppMessage,
    width: u16,
    indent: u16,
    marker: &str,
    single: bool,
) -> Vec<Row> {
    let mut rows = Vec::new();
    if width > 0 && !message.content.is_empty() {
        if marker == "●" {
            rows.push(Row::blank(width, Color::Reset));
        }
        let x = indent.min(width.saturating_sub(1));
        let available = (width - x) as usize;
        let color = match message.role {
            AppMessageRole::Tool(state) => ui::tool_status_color(state),
            _ => Color::Green,
        };
        let command_lines = ui::tool_command_lines(message);
        for (index, line) in message.content.split('\n').enumerate() {
            let source: Arc<str> = Arc::from(
                line.replace('\t', "    ")
                    .chars()
                    .filter(|c| !c.is_control())
                    .collect::<String>(),
            );
            let command_line = command_lines.contains(&index);
            let gutter = 2.min(available.saturating_sub(1));
            let continuation = command_line && index > 1;
            let first_margin = if continuation { gutter } else { 0 };
            let next_margin = if command_line { gutter } else { 0 };
            let styled = ui::tool_line(message, index, source.as_ref(), command_line);
            let graphemes: Vec<_> = styled.styled_graphemes(Style::default()).collect();
            let mut offset = 0;
            let mut previous_end = 0;
            for (row, range) in super::wrap::rows(
                &graphemes,
                available - first_margin,
                available - next_margin,
            )
            .take(if single { 1 } else { usize::MAX })
            .enumerate()
            {
                let margin = if row == 0 { first_margin } else { next_margin };
                let row_x = x + margin as u16;
                let prefix = if margin > 0 {
                    Span::styled(
                        format!(
                            "{}{}",
                            " ".repeat(x as usize),
                            if margin == 2 { "│ " } else { "│" }
                        ),
                        Style::default().fg(theme::accent()),
                    )
                } else if index == 0 && row == 0 && x >= 2 {
                    Span::styled(
                        format!("{}{marker} ", " ".repeat(x as usize - 2)),
                        Style::default().fg(color),
                    )
                } else {
                    Span::raw(" ".repeat(x as usize))
                };
                offset += graphemes[previous_end..range.start]
                    .iter()
                    .map(|g| g.symbol.len())
                    .sum::<usize>();
                let start = offset;
                previous_end = range.end;
                let mut display: Vec<Span<'static>> = Vec::new();
                for grapheme in &graphemes[range] {
                    offset += grapheme.symbol.len();
                    let symbol = if super::wrap::cell_width(grapheme) > available - margin {
                        "�"
                    } else {
                        grapheme.symbol
                    };
                    if let Some(last) = display
                        .last_mut()
                        .filter(|last| last.style == grapheme.style)
                    {
                        last.content.to_mut().push_str(symbol);
                    } else {
                        display.push(Span::styled(symbol.to_owned(), grapheme.style));
                    }
                }
                rows.push(Row {
                    working_title: 0,
                    display: Line::from(std::iter::once(prefix).chain(display).collect::<Vec<_>>()),
                    source: source.clone(),
                    range: start..offset,
                    x: row_x,
                    semantic: true,
                });
            }
        }
    }
    rows
}

fn grouped_tool_block(message: &AppMessage, width: u16, tool: &ToolRow) -> Block {
    let mut rows = if tool.trailing_work {
        message_block(message, width).rows
    } else {
        Vec::new()
    };
    if tool.leading_gap {
        rows.push(Row::blank(width, Color::Reset));
    }
    if let Some((label, disclosure)) = &tool.work {
        let title_width = label.split(' ').next().unwrap_or_default().chars().count() as u16;
        let available = usize::from(width - 3.min(width.saturating_sub(1)));
        let label = if Span::raw(label.as_str()).width() > available {
            let span = Span::raw(label.as_str());
            let mut remaining = available.saturating_sub(1);
            let prefix: String = span
                .styled_graphemes(Style::default())
                .take_while(|g| {
                    let cells = super::wrap::cell_width(g);
                    if cells > remaining {
                        return false;
                    }
                    remaining -= cells;
                    true
                })
                .map(|g| g.symbol)
                .collect();
            format!("{}…", prefix.trim_end())
        } else {
            label.clone()
        };
        rows.extend(tool_rows(
            &AppMessage {
                role: AppMessageRole::Tool(if tool.stopped {
                    super::app::ToolState::Running
                } else {
                    super::app::ToolState::Success
                }),
                content: label,
            },
            width,
            3,
            match disclosure {
                Some((true, _)) => "▾",
                Some((false, _)) => "▸",
                None => "·",
            },
            true,
        ));
        if !tool.working
            && !tool.stopped
            && let Some(row) = rows.last_mut()
        {
            for span in &mut row.display.spans {
                span.style = Style::default().fg(theme::muted());
            }
        }
        if tool.working
            && let Some(row) = rows.last_mut()
        {
            row.working_title = title_width.min(width.saturating_sub(row.x));
        }
    }
    if let Some((state, summary, opened)) = &tool.summary {
        rows.extend(tool_rows(
            &AppMessage {
                role: AppMessageRole::Tool(*state),
                content: summary.clone(),
            },
            width,
            3 + 3 * u16::from(tool.nested),
            if *opened { "▾" } else { "▸" },
            true,
        ));
        if tool.nested
            && *state != super::app::ToolState::Failed
            && let Some(row) = rows.last_mut()
        {
            for span in &mut row.display.spans {
                span.style = Style::default().fg(theme::accent()).bold();
            }
        }
    }
    if matches!(
        message.role,
        AppMessageRole::Tool(_) | AppMessageRole::Reasoning
    ) {
        rows.extend(tool_rows(
            message,
            width,
            5 + 2 * u16::from(tool.nested && matches!(message.role, AppMessageRole::Tool(_))),
            if tool.details { "▾" } else { "▸" },
            !tool.details,
        ));
    } else if !tool.hidden && !tool.trailing_work {
        rows.extend(message_block(message, width).rows);
    }
    Block {
        content: message.content.clone(),
        role: Some(message.role),
        rows,
        previews: Vec::new(),
        tool: Some(tool.clone()),
    }
}

fn message_block(message: &AppMessage, width: u16) -> Block {
    if matches!(
        message.role,
        AppMessageRole::Tool(_) | AppMessageRole::Reasoning
    ) {
        return tool_block(message, width);
    }
    let text = if message.role == AppMessageRole::QuestionReply {
        ui::question_reply_text(message, width)
    } else {
        ui::message_text(message)
    };
    let paragraph = Paragraph::new(text.clone()).wrap(Wrap { trim: false });
    let height = ui::message_height(message, &paragraph, width);
    let mut buffer = Buffer::empty(Rect::new(0, 0, width, height));
    ui::render_message(message, &paragraph, &mut buffer);
    let user = ui::uses_user_background(message.role);
    let mut rows = Vec::new();
    if user {
        rows.push(Row::blank(width, Color::Reset));
    }
    rows.extend((0..height).map(|y| Row::capture(&buffer, y)));

    // Keep the original logical line, including whitespace discarded at a wrap.
    let indent = ui::MESSAGE_INDENT;
    let content_width = width.saturating_sub(indent).max(1);
    let mut y = 1 + usize::from(user);
    for line in text.lines {
        let source: Arc<str> = Arc::from(
            line.styled_graphemes(Style::default())
                .map(|grapheme| grapheme.symbol)
                .collect::<String>(),
        );
        let count = Paragraph::new(line)
            .wrap(Wrap { trim: false })
            .line_count(content_width);
        let mut offset = 0;
        for _ in 0..count {
            let Some(row) = rows.get_mut(y) else { break };
            let mut column = 0;
            let visible = row
                .display
                .styled_graphemes(Style::default())
                .filter_map(|grapheme| {
                    let x = column;
                    column += Span::raw(grapheme.symbol).width();
                    (x >= usize::from(indent)).then_some(grapheme.symbol)
                })
                .collect::<String>();
            let visible = visible.trim_end_matches(' ');
            let start = source[offset..]
                .find(visible)
                .map_or(offset, |index| offset + index);
            let end = (start + visible.len()).min(source.len());
            row.source = source.clone();
            row.range = start..end;
            row.x = indent;
            row.semantic = true;
            offset = end;
            y += 1;
        }
    }
    Block {
        content: message.content.clone(),
        role: Some(message.role),
        rows,
        previews: Vec::new(),
        tool: None,
    }
}

#[derive(Clone, Default)]
struct Document {
    blocks: Vec<Arc<Block>>,
    ends: Vec<usize>,
    footer: Vec<Row>,
}

impl Document {
    fn history_len(&self) -> usize {
        self.ends.last().copied().unwrap_or_default()
    }

    fn row(&self, index: usize) -> Option<&Row> {
        let block = self.ends.partition_point(|end| *end <= index);
        if let Some(entry) = self.blocks.get(block) {
            let start = if block == 0 { 0 } else { self.ends[block - 1] };
            entry.rows.get(index - start)
        } else {
            self.footer.get(index - self.history_len())
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct Point {
    row: usize,
    column: u16,
}

struct Selection {
    id: u64,
    document: Document,
    anchor: Point,
    end: Point,
    dragging: bool,
    moved: bool,
    pointer: Position,
}

pub struct InputRows<'a> {
    pub text: &'a str,
    pub rows: &'a [Range<usize>],
    pub area: Rect,
    pub scroll: usize,
}

#[derive(Default)]
pub struct View {
    pub(super) completed_work: Vec<super::transcript::CompletedWork>,
    pub(super) open_work: HashSet<super::transcript::WorkKey>,
    pub plan_expanded: bool,
    pub(super) tool_overrides: std::collections::HashMap<usize, ()>,
    pub(super) tool_groups: std::collections::HashMap<usize, ()>,
    pub(super) tool_rows: std::collections::HashMap<usize, ToolRow>,
    focus_tool: Option<usize>,
    pointer: Option<Position>,
    pub plan_area: Rect,
    document: Document,
    selection: Option<Selection>,
    area: Rect,
    history_height: u16,
    top: usize,
    padding: u16,
    last_scroll: usize,
    cached_width: u16,
    pub(super) startup_detail: String,
    pub(super) tool_started: std::collections::HashMap<String, std::time::Instant>,
    pub(super) image_cell: Option<(u32, u32)>,
    pub(super) preview_sizes: std::collections::HashMap<usize, Vec<(usize, u16, u16)>>,
    picker: bool,
}

impl View {
    pub fn selection_id(&self) -> Option<u64> {
        self.selection.as_ref().map(|selection| selection.id)
    }

    pub fn clear_copied_selection(&mut self, id: Option<u64>) {
        if id.is_some() && self.selection_id() == id {
            self.clear_selection();
        }
    }

    pub fn clear_selection(&mut self) -> bool {
        self.selection.take().is_some()
    }

    pub(super) fn clear_pointer(&mut self) {
        self.pointer = None;
    }

    pub fn prepare(
        &mut self,
        messages: &[AppMessage],
        area: Rect,
        height: u16,
        scroll: &mut usize,
        picker: bool,
    ) {
        let resized = self.area != area;
        if resized || self.history_height != height || self.picker != picker {
            self.clear_selection();
        }
        let width_changed = self.cached_width != area.width;
        self.area = area;
        self.history_height = height;
        self.picker = picker;
        if picker {
            self.top = 0;
            self.padding = 0;
            return;
        }
        if self.selection.is_none() {
            let previous = self.document.history_len();
            if width_changed || picker {
                self.document.blocks.clear();
            }
            self.cached_width = area.width;
            if !picker && area.width > 0 {
                let compact = height < 8;
                let detail = if messages.is_empty() {
                    self.startup_detail.as_str()
                } else {
                    ""
                };
                let key = format!("{}:{compact}:{detail}", messages.is_empty());
                if self
                    .document
                    .blocks
                    .first()
                    .is_none_or(|block| block.content != key)
                {
                    let version_row = if compact {
                        1
                    } else {
                        ui::logo_height(area.width) + 1
                    };
                    let rows = if messages.is_empty() {
                        version_row + detail.lines().count().max(1) as u16
                    } else {
                        0
                    };
                    let mut logo = Buffer::empty(Rect::new(0, 0, area.width, rows));
                    if messages.is_empty() {
                        if compact {
                            ui::render_startup_line(&mut logo, 0, "kodrik");
                        } else {
                            ui::render_logo(&mut logo);
                        }
                        let line = if detail.is_empty() {
                            ui::VERSION.to_owned()
                        } else {
                            format!("{} · {detail}", ui::VERSION)
                        };
                        for (i, line) in line.lines().enumerate() {
                            ui::render_startup_line(&mut logo, version_row + i as u16, line);
                        }
                    }
                    let block = Arc::new(Block {
                        content: key,
                        role: None,
                        rows: (0..rows).map(|y| Row::capture(&logo, y)).collect(),
                        previews: Vec::new(),
                        tool: None,
                    });
                    if let Some(first) = self.document.blocks.first_mut() {
                        *first = block;
                    } else {
                        self.document.blocks.push(block);
                    }
                }
                for (index, message) in messages.iter().enumerate() {
                    let tool = self.tool_rows.get(&index);
                    let previews = if tool
                        .is_none_or(|tool| tool.details || matches!(tool.work, Some((_, None))))
                    {
                        self.preview_sizes
                            .get(&index)
                            .map_or(&[][..], Vec::as_slice)
                    } else {
                        &[]
                    };
                    let cached = self.document.blocks.get(index + 1);
                    if cached.is_some_and(|entry| {
                        entry.role == Some(message.role)
                            && entry.content == message.content
                            && entry.previews == previews
                            && entry.tool.as_ref() == tool
                    }) {
                        continue;
                    }
                    let mut entry = match tool {
                        Some(tool) => grouped_tool_block(message, area.width, tool),
                        None => message_block(message, area.width),
                    };
                    entry.previews.extend_from_slice(previews);
                    for &(_, _, height) in previews {
                        entry
                            .rows
                            .extend((0..height).map(|_| Row::blank(0, Color::Reset)));
                    }
                    let entry = Arc::new(entry);
                    if index + 1 < self.document.blocks.len() {
                        self.document.blocks[index + 1] = entry;
                    } else {
                        self.document.blocks.push(entry);
                    }
                }
                self.document.blocks.truncate(messages.len() + 1);
            }
            let mut total = 0;
            self.document.ends = self
                .document
                .blocks
                .iter()
                .map(|entry| {
                    total += entry.rows.len();
                    total
                })
                .collect();
            if !resized && *scroll > 0 && *scroll == self.last_scroll {
                *scroll = scroll.saturating_add(total).saturating_sub(previous);
            }
        }
        self.position(scroll);
        if let Some(index) = self.focus_tool.take() {
            self.focus_message(index, scroll);
        }
    }

    fn active_document(&self) -> &Document {
        self.selection
            .as_ref()
            .map_or(&self.document, |selection| &selection.document)
    }

    pub(super) fn visible_previews(&self) -> Vec<(usize, usize, Rect)> {
        if self.picker || self.history_height == 0 {
            return Vec::new();
        }
        let document = self.active_document();
        let bottom = self.top + usize::from(self.history_height - self.padding);
        let mut visible = Vec::new();
        let first = document.ends.partition_point(|end| *end <= self.top).max(1);
        for (index, block) in document.blocks.iter().enumerate().skip(first) {
            if document.ends[index - 1] >= bottom {
                break;
            }
            let mut end = document.ends[index];
            for &(image, width, height) in block.previews.iter().rev() {
                let start = end - usize::from(height);
                if start >= self.top && end <= bottom {
                    let y = self.area.y + self.padding + (start - self.top) as u16;
                    visible.push((
                        index - 1,
                        image,
                        Rect::new(self.area.x + 3, y, width, height),
                    ));
                }
                end = start;
            }
        }
        visible
    }

    fn position(&mut self, scroll: &mut usize) {
        let len = self.active_document().history_len();
        let height = self.history_height as usize;
        *scroll = (*scroll).min(len.saturating_sub(height));
        self.top = len.saturating_sub(height + *scroll);
        self.padding = height.saturating_sub(len).min(u16::MAX as usize) as u16;
        self.last_scroll = *scroll;
    }

    pub fn focus_message(&mut self, index: usize, scroll: &mut usize) {
        let Some((&start, &end)) = self
            .document
            .ends
            .get(index)
            .zip(self.document.ends.get(index + 1))
        else {
            return;
        };
        let start = start + usize::from(self.document.blocks[index + 1].tool.is_none());
        let height = usize::from(self.history_height);
        let len = self.document.history_len();
        if end.saturating_sub(start) > height || start < self.top {
            *scroll = len.saturating_sub(start + height);
        } else if end > self.top + height {
            *scroll = len.saturating_sub(end);
        }
        self.position(scroll);
    }

    pub fn render_history(&self, buffer: &mut Buffer, selected: Option<usize>, frame: usize) {
        let hovered = self
            .pointer
            .filter(|&pointer| {
                !self.picker && self.selection.is_none() && self.area.contains(pointer)
            })
            .and_then(|pointer| {
                let point = self.point(pointer)?;
                self.tool_target(self.active_document(), point)?;
                Some(point.row)
            });
        let selected = selected
            .and_then(|index| {
                self.document
                    .ends
                    .get(index)
                    .zip(self.document.ends.get(index + 1))
            })
            .map(|(&start, &end)| start.saturating_add(1)..end);
        for y in self.padding..self.history_height {
            if let Some(row) = self
                .active_document()
                .row(self.top + usize::from(y - self.padding))
            {
                (&row.display).render(
                    Rect::new(self.area.x, self.area.y + y, self.area.width, 1),
                    buffer,
                );
                for i in 0..row.working_title {
                    buffer[(self.area.x + row.x + i, self.area.y + y)].fg =
                        theme::working_shimmer(frame, i);
                }
                let index = self.top + usize::from(y - self.padding);
                if hovered == Some(index)
                    || selected
                        .as_ref()
                        .is_some_and(|range| range.contains(&index))
                {
                    buffer.set_style(
                        Rect::new(self.area.x, self.area.y + y, self.area.width, 1),
                        Style::default().bg(theme::focus()),
                    );
                }
            }
        }
    }

    pub fn restore_footer(&self, buffer: &mut Buffer) {
        let footer_y = self.area.y + self.history_height;
        if let Some(selection) = &self.selection {
            for (index, row) in selection.document.footer.iter().enumerate() {
                let y = footer_y + index as u16;
                if y < self.area.bottom() {
                    (&row.display).render(Rect::new(self.area.x, y, self.area.width, 1), buffer);
                }
            }
        }
    }

    pub fn finish_frame(&mut self, buffer: &mut Buffer, input: Option<InputRows<'_>>) {
        let footer_y = self.area.y + self.history_height;
        self.document.footer = (footer_y..self.area.bottom())
            .map(|y| Row::capture(buffer, y))
            .collect();
        if let Some(input) = input.filter(|input| !input.text.is_empty()) {
            let source: Arc<str> = Arc::from(input.text);
            for index in 0..input.area.height as usize {
                if let Some(range) = input.rows.get(input.scroll + index)
                    && let Some(row) = self
                        .document
                        .footer
                        .get_mut(usize::from(input.area.y.saturating_sub(footer_y)) + index)
                {
                    row.source = source.clone();
                    row.range = range.clone();
                    row.x = input.area.x;
                    row.semantic = true;
                }
            }
        }
        if let Some(selection) = &self.selection {
            let (start, end) = ordered(selection.anchor, selection.end);
            if !selection.moved {
                return;
            }
            for y in self.area.y..self.area.bottom() {
                let Some(point) = self.point(Position::new(self.area.x, y)) else {
                    continue;
                };
                if point.row < start.row || point.row > end.row {
                    continue;
                }
                let from = if point.row == start.row {
                    start.column
                } else {
                    self.area.x
                };
                let to = if point.row == end.row {
                    let width = Span::raw(buffer[(end.column, y)].symbol()).width().max(1) as u16;
                    end.column.saturating_add(width).min(self.area.right())
                } else {
                    self.area.right()
                };
                for x in from..to {
                    buffer[(x, y)]
                        .set_bg(theme::selection())
                        .set_fg(Color::White);
                }
            }
        }
    }

    fn point(&self, position: Position) -> Option<Point> {
        if self.area.width == 0 || self.area.height == 0 {
            return None;
        }
        let x = position.x.clamp(self.area.x, self.area.right() - 1);
        let y = position.y.clamp(self.area.y, self.area.bottom() - 1) - self.area.y;
        let row = if y < self.history_height {
            if y < self.padding {
                return None;
            }
            self.top + usize::from(y - self.padding)
        } else {
            self.active_document().history_len() + usize::from(y - self.history_height)
        };
        let column = self
            .active_document()
            .row(row)
            .map_or(x, |row| row.snap_column(x));
        Some(Point { row, column })
    }

    pub fn selected_text(&self) -> Option<String> {
        let selection = self
            .selection
            .as_ref()
            .filter(|selection| selection.moved)?;
        let (start, end) = ordered(selection.anchor, selection.end);
        let history_len = selection.document.history_len();
        let visible_end =
            (self.top + usize::from(self.history_height - self.padding)).min(history_len);
        let mut text = String::new();
        let mut previous: Option<(&Arc<str>, usize)> = None;
        let mut rows = (start.row..=end.row)
            .filter(|index| end.row < history_len || !(visible_end..history_len).contains(index))
            .filter_map(|index| selection.document.row(index).map(|row| (index, row)))
            .collect::<Vec<_>>();
        while rows
            .last()
            .is_some_and(|(_, row)| !row.semantic && row.source.is_empty())
        {
            rows.pop();
        }
        for (index, row) in rows {
            if previous.is_none() && !row.semantic && row.source.is_empty() {
                continue;
            }
            let from = if index == start.row {
                row.byte_at(start.column, false)
            } else {
                row.range.start
            };
            let to = if index == end.row {
                row.byte_at(end.column, true)
            } else {
                row.range.end
            };
            if let Some((source, previous_end)) = previous {
                if Arc::ptr_eq(source, &row.source) && previous_end <= from {
                    text.push_str(&row.source[previous_end..from]);
                } else {
                    text.push('\n');
                }
            }
            text.push_str(&row.source[from..to]);
            previous = Some((&row.source, to));
        }
        (!text.is_empty()).then_some(text)
    }

    fn clicked_tool(&self) -> Option<(usize, Disclosure)> {
        let selection = self.selection.as_ref()?;
        if self.picker || !selection.dragging || selection.moved {
            return None;
        }
        self.tool_target(&selection.document, selection.anchor)
    }

    fn tool_target(&self, document: &Document, point: Point) -> Option<(usize, Disclosure)> {
        let block = document.ends.partition_point(|end| *end <= point.row);
        let entry = document.blocks.get(block)?;
        let row = document.row(point.row)?;
        if !row.semantic || point.column >= row.display.width() as u16 {
            return None;
        }
        // Block zero is reserved for the startup banner.
        let index = block.checked_sub(1)?;
        let mut header = document.ends[index];
        if let Some(tool) = &entry.tool {
            header += usize::from(tool.leading_gap);
            if let Some((_, disclosure)) = tool.work {
                if tool.trailing_work {
                    header = document.ends[block] - 1;
                }
                if point.row == header {
                    return disclosure.map(|(_, finish)| (index, Disclosure::Work(finish)));
                }
                header += 1;
            }
            if tool.summary.is_some() && point.row == header {
                return Some((index, Disclosure::Group));
            }
        }
        matches!(entry.role, Some(AppMessageRole::Tool(_))).then_some((index, Disclosure::Call))
    }

    pub fn mouse(&mut self, event: MouseEvent, scroll: &mut usize) -> Option<String> {
        let pointer = Position::new(event.column, event.row);
        self.pointer = Some(pointer);
        if !self.picker
            && self.plan_area.contains(pointer)
            && event.kind == MouseEventKind::Down(MouseButton::Left)
        {
            self.clear_selection();
            self.plan_expanded = !self.plan_expanded;
            return None;
        }
        match event.kind {
            MouseEventKind::ScrollUp | MouseEventKind::ScrollDown if !self.picker => {
                *scroll = if event.kind == MouseEventKind::ScrollUp {
                    scroll.saturating_add(3)
                } else {
                    scroll.saturating_sub(3)
                };
                self.position(scroll);
                self.drag_to(pointer);
            }
            MouseEventKind::Down(MouseButton::Left) => {
                self.clear_selection();
                if let Some(point) = self.point(pointer) {
                    self.selection = Some(Selection {
                        id: {
                            static NEXT_ID: AtomicU64 = AtomicU64::new(1);
                            NEXT_ID.fetch_add(1, Ordering::Relaxed)
                        },
                        document: self.document.clone(),
                        anchor: point,
                        end: point,
                        dragging: true,
                        moved: false,
                        pointer,
                    });
                }
            }
            MouseEventKind::Drag(MouseButton::Left) => self.drag_to(pointer),
            MouseEventKind::Up(MouseButton::Left) => {
                self.drag_to(pointer);
                if let Some((index, target)) = self.clicked_tool() {
                    match target {
                        Disclosure::Work(finish) => {
                            if !self.open_work.remove(&finish) {
                                self.open_work.insert(finish);
                            }
                        }
                        Disclosure::Group | Disclosure::Call => {
                            let opened = if matches!(target, Disclosure::Group) {
                                &mut self.tool_groups
                            } else {
                                &mut self.tool_overrides
                            };
                            if opened.remove(&index).is_none() {
                                opened.insert(index, ());
                            }
                        }
                    }
                    self.focus_tool = Some(index);
                }
                let text = self.selected_text();
                if let Some(selection) = &mut self.selection {
                    selection.dragging = false;
                }
                if text.is_none() {
                    self.clear_selection();
                }
                return text;
            }
            _ => {}
        }
        None
    }

    fn drag_to(&mut self, pointer: Position) {
        let point = self.point(pointer);
        if let Some(selection) = self
            .selection
            .as_mut()
            .filter(|selection| selection.dragging)
        {
            selection.moved |= selection.pointer != pointer;
            selection.pointer = pointer;
            if let Some(point) = point {
                selection.end = point;
                selection.moved |= selection.anchor != point;
            }
        }
    }

    pub fn tick(&mut self, scroll: &mut usize) -> bool {
        let Some(selection) = self
            .selection
            .as_ref()
            .filter(|selection| selection.dragging && selection.moved)
        else {
            return false;
        };
        if (selection.anchor.row >= selection.document.history_len()
            && selection.end.row >= selection.document.history_len())
            || self.history_height == 0
        {
            return false;
        }
        let pointer = selection.pointer;
        let before = *scroll;
        if pointer.y <= self.area.y {
            *scroll = scroll.saturating_add(1);
        } else if pointer.y == self.area.y + self.history_height - 1 {
            *scroll = scroll.saturating_sub(1);
        }
        self.position(scroll);
        self.drag_to(pointer);
        *scroll != before
    }
}

enum Disclosure {
    Work(super::transcript::WorkKey),
    Group,
    Call,
}

fn ordered(a: Point, b: Point) -> (Point, Point) {
    if a <= b { (a, b) } else { (b, a) }
}

#[cfg(test)]
mod tests {
    #[test]
    fn image_preview_reserves_rows_and_disappears_when_clipped_or_in_picker() {
        let mut view = View::default();
        let messages = [AppMessage {
            role: AppMessageRole::User,
            content: "photo".into(),
        }];
        let area = Rect::new(0, 0, 40, 20);
        assert!(view.visible_previews().is_empty());
        view.preview_sizes.insert(0, vec![(0, 4, 3)]);
        view.prepare(&messages, area, 15, &mut 0, false);
        assert_eq!(
            view.visible_previews(),
            vec![(0, 0, Rect::new(3, 12, 4, 3))]
        );
        view.prepare(&messages, area, 2, &mut 0, false);
        assert!(view.visible_previews().is_empty());
        view.prepare(&messages, area, 0, &mut 0, true);
        assert!(view.visible_previews().is_empty());
    }
    use super::super::{app::App, ui::render};
    use super::*;
    use crossterm::event::KeyModifiers;
    use ratatui::{Terminal, backend::TestBackend};

    #[test]
    fn tool_status_renders_yellow_red_and_green_dots() {
        use super::super::app::ToolState;
        for (state, color) in [
            (ToolState::Running, Color::Yellow),
            (ToolState::Failed, Color::Red),
            (ToolState::Success, Color::Green),
        ] {
            let mut app = App::default();
            app.transcript.messages.push(AppMessage {
                role: AppMessageRole::Tool(state),
                content: "example_tool".into(),
            });
            let mut terminal = Terminal::new(TestBackend::new(80, 24)).unwrap();
            terminal.draw(|frame| render(&mut app, frame)).unwrap();
            let row = terminal
                .backend()
                .buffer()
                .content
                .chunks(80)
                .find(|row| {
                    row.iter()
                        .map(|cell| cell.symbol())
                        .collect::<String>()
                        .contains("example_tool")
                })
                .unwrap();
            assert_eq!((row[1].symbol(), row[1].fg), ("●", theme::color(color)));
        }
    }

    #[test]
    fn editing_immediately_hides_history_and_cancel_restores_it() {
        let mut app = App::default();
        app.push_user_message("earlier question".into());
        app.push_kodrik_message("earlier answer".into());
        app.push_user_message("edited question".into());
        app.transcript.push_tool_message("hidden tool".into());
        app.push_kodrik_message("hidden answer".into());
        let mut terminal = Terminal::new(TestBackend::new(80, 32)).unwrap();
        terminal.draw(|frame| render(&mut app, frame)).unwrap();
        app.select_user_turn(1);
        let from = find(&terminal, "hidden answer");
        select(&mut app, from, (from.0 + 5, from.1));
        app.scroll = 100;
        app.update_message_navigation(crossterm::event::KeyEvent::new(
            crossterm::event::KeyCode::Enter,
            KeyModifiers::NONE,
        ));
        terminal.draw(|frame| render(&mut app, frame)).unwrap();
        assert_eq!(app.view.document.blocks.len(), 3);
        find(&terminal, "earlier answer");
        find(&terminal, "edited question"); // Only the composer contains it now.
        assert_eq!(app.transcript.messages.len(), 5);
        let from = find(&terminal, "earlier answer");
        select(&mut app, from, (from.0 + 5, from.1));
        app.cancel_message_navigation();
        terminal.draw(|frame| render(&mut app, frame)).unwrap();
        assert_eq!(app.view.document.blocks.len(), 6);
        find(&terminal, "hidden answer");
    }

    #[test]
    fn inline_full_tool_reaches_100k_rows_with_normal_editor_and_copy() {
        let mut app = App {
            composer: crate::commands::tui::app::ComposerState {
                input: "draft sentinel".into(),
                input_cursor: 14,
                ..Default::default()
            },
            ..Default::default()
        };
        app.transcript.push_tool_message("compact tail".into());
        app.transcript.full_tools.insert(
            0,
            "first sentinel\n".to_owned() + &"界ab\n".repeat(100_000) + "last sentinel",
        );
        app.tools_expanded = true;
        let mut terminal = Terminal::new(TestBackend::new(80, 24)).unwrap();
        terminal.draw(|frame| render(&mut app, frame)).unwrap();
        assert!(app.view.document.history_len() > 100_000);
        find(&terminal, "last sentinel");
        find(&terminal, "draft sentinel");
        let from = find(&terminal, "last sentinel");
        select(&mut app, from, (from.0 + 12, from.1));
        assert!(app.view.selected_text().unwrap().contains("last sentinel"));
        app.view.clear_selection();
        app.scroll = usize::MAX;
        terminal.draw(|frame| render(&mut app, frame)).unwrap();
        find(&terminal, "first sentinel");
        assert_eq!(app.transcript.messages[0].content, "compact tail");
    }

    #[test]
    fn multiline_command_has_a_blue_gutter_without_changing_copy_text() {
        let mut app = App::default();
        super::super::show_progress(
            &mut app,
            crate::agent::AgentEvent::ToolStarted {
                call_id: "shell".into(),
                name: "exec_command".into(),
                arguments: serde_json::json!({"cmd":"echo one\necho two\necho three"}),
            },
        );
        super::super::show_progress(
            &mut app,
            crate::agent::AgentEvent::ToolFinished {
                call_id: "shell".into(),
                failed: false,
                output: serde_json::json!({"exit_code":0,"stdout":"output"}),
            },
        );
        for expanded in [false, true] {
            app.tools_expanded = expanded;
            let block = tool_block(&app.display_messages()[0], 80);
            for index in [3, 4] {
                let row = &block.rows[index];
                assert!(row.display.spans[0].content.ends_with("│ "));
                assert_eq!(row.display.spans[0].style.fg, Some(theme::accent()));
                assert!(!row.source.contains('│'));
            }
            assert_eq!(block.rows[5].display.spans[1].style.fg, Some(Color::Gray));
        }
    }

    #[test]
    fn tool_wrap_keeps_words_whole_and_copies_the_original_line() {
        let mut app = App::default();
        app.transcript
            .push_tool_message("done\n$ echo привет конец".into());
        let mut terminal = Terminal::new(TestBackend::new(15, 20)).unwrap();
        terminal.draw(|frame| render(&mut app, frame)).unwrap();
        let from = find(&terminal, "$ echo");
        let (x, y) = find(&terminal, "привет");
        assert_eq!((x, y), (5, from.1 + 1));
        let (x, y) = find(&terminal, "конец");
        assert_eq!(
            select(&mut app, from, (x + 4, y)).as_deref(),
            Some("$ echo привет конец")
        );
    }

    #[test]
    fn expanded_command_rows_preserve_every_argument_character() {
        let commands = [
            "abcdef".repeat(20_000),
            "界🙂e\u{301} ".repeat(200),
            "echo 'Arguments'\nArguments\necho ' │ ' ; echo ' — ' ; echo ' · '".into(),
            "printf '  a\tb\r\nc  ' ; echo tail".into(),
            "echo ".to_owned() + &" ".repeat(200) + "tail",
        ];
        for (case, command) in commands.into_iter().enumerate() {
            let mut app = App::default();
            super::super::show_progress(
                &mut app,
                crate::agent::AgentEvent::ToolStarted {
                    call_id: "check".into(),
                    name: ["exec_command", "local__exec__device", "generic_tool"][case % 3].into(),
                    arguments: serde_json::json!({"cmd": command, "workdir": "/tmp"}),
                },
            );
            assert!(app.transcript.full_tools[&0].contains(&command));
            app.tools_expanded = true;
            let message = app.display_messages().remove(0);
            assert!(message.content.contains(&command));
            for width in [8, 12, 20, 80] {
                let block = tool_block(&message, width);
                for row in block.rows.iter().filter(|row| row.semantic) {
                    assert!(
                        row.display.width() <= width as usize,
                        "overflow width={width}, row={:?}",
                        row.display
                    );
                    let actual: String = row
                        .display
                        .spans
                        .iter()
                        .skip(1)
                        .map(|s| s.content.as_ref())
                        .collect();
                    assert_eq!(
                        &actual,
                        &row.source[row.range.clone()],
                        "lost semantic text at width {width}"
                    );
                    let mut buffer = Buffer::empty(Rect::new(0, 0, width, 1));
                    (&row.display).render(buffer.area, &mut buffer);
                    let mut rendered = String::new();
                    let mut x = row.x;
                    while x < width {
                        let symbol = buffer[(x, 0)].symbol();
                        rendered.push_str(symbol);
                        x += Span::raw(symbol).width().max(1) as u16;
                    }
                    assert_eq!(
                        rendered.trim_end(),
                        row.source[row.range.clone()].trim_end(),
                        "lost rendered text at width {width}"
                    );
                }
            }
        }
    }

    #[test]
    fn tool_rows_handle_zero_width_unicode_and_controls() {
        let message = AppMessage {
            role: AppMessageRole::Tool(super::super::app::ToolState::Success),
            content: "界e\u{301}\t\u{1b}hello".into(),
        };
        assert!(tool_block(&message, 0).rows.is_empty());
        for width in 1..8 {
            let block = tool_block(&message, width);
            assert!(
                block
                    .rows
                    .iter()
                    .all(|row| row.display.width() <= width as usize)
            );
            assert!(block.rows.iter().all(|row| !row.source.contains('\u{1b}')));
        }
    }

    #[test]
    fn logo_block_height_tracks_terminal_width() {
        let mut view = View::default();
        let mut scroll = 0;
        for (width, expected_height) in [(80, 6), (20, 4), (40, 6)] {
            view.prepare(&[], Rect::new(0, 0, width, 24), 17, &mut scroll, false);
            assert_eq!(view.document.blocks[0].rows.len(), expected_height);
            assert_eq!(view.document.history_len(), expected_height);
        }
    }

    #[test]
    fn active_history_hides_the_logo_and_reuses_message_blocks_on_reconnect() {
        let mut view = View::default();
        let area = Rect::new(0, 0, 80, 24);
        let mut scroll = 0;
        let messages = [AppMessage {
            role: AppMessageRole::User,
            content: "keep this block".into(),
        }];
        view.prepare(&messages, area, 17, &mut scroll, false);
        let message = Arc::clone(&view.document.blocks[1]);
        for status in ["connected", "disconnected"] {
            let line = format!("Remote · {status} · https://example.com/");
            view.startup_detail = line.clone();
            view.prepare(&messages, area, 17, &mut scroll, false);
            let logo = &view.document.blocks[0];
            assert!(logo.rows.is_empty());
            assert!(Arc::ptr_eq(&message, &view.document.blocks[1]));
        }
    }

    #[test]
    fn changing_plan_height_clears_selection_instead_of_restoring_an_old_footer() {
        let mut app = App::default();
        app.push_kodrik_message("alpha beta".into());
        let mut terminal = Terminal::new(TestBackend::new(80, 24)).unwrap();
        terminal.draw(|frame| render(&mut app, frame)).unwrap();
        let from = find(&terminal, "alpha");
        select(&mut app, from, (from.0 + 5, from.1));
        assert!(app.view.selection_id().is_some());
        app.update_plan(
            crate::agent::tools::TaskPlan::parse(serde_json::json!({
                "plan": [{"step": "Inspect", "status": "pending"}]
            }))
            .unwrap(),
        );
        terminal.draw(|frame| render(&mut app, frame)).unwrap();
        assert!(app.view.selection_id().is_none());
        find(&terminal, "Plan · 1/1");
        find(&terminal, "Inspect");
        find(&terminal, "What shall");
    }

    #[test]
    #[ignore = "Local selection rendering profile; run explicitly with --ignored --nocapture"]
    fn selection_render_profile() {
        for width in [160, 320] {
            let mut app = App::default();
            app.push_kodrik_message("Ж界🙂e\u{301} alpha beta ".repeat(2000));
            let mut terminal = Terminal::new(TestBackend::new(width, 40)).unwrap();
            terminal.draw(|frame| render(&mut app, frame)).unwrap();
            mouse(&mut app, MouseEventKind::Down(MouseButton::Left), 3, 0);
            mouse(
                &mut app,
                MouseEventKind::Drag(MouseButton::Left),
                width - 2,
                30,
            );
            let started = std::time::Instant::now();
            for _ in 0..10 {
                terminal.draw(|frame| render(&mut app, frame)).unwrap();
            }
            eprintln!(
                "selection width={width}: {:.2} ms/frame",
                started.elapsed().as_secs_f64() * 100.0
            );
        }
    }

    fn mouse(app: &mut App, kind: MouseEventKind, x: u16, y: u16) -> Option<String> {
        app.view.mouse(
            MouseEvent {
                kind,
                column: x,
                row: y,
                modifiers: KeyModifiers::NONE,
            },
            &mut app.scroll,
        )
    }

    fn find(terminal: &Terminal<TestBackend>, needle: &str) -> (u16, u16) {
        let buffer = terminal.backend().buffer();
        for y in 0..buffer.area.height {
            let row = Row::capture(buffer, y);
            if let Some(index) = row.source.find(needle) {
                return (Span::raw(&row.source[..index]).width() as u16, y);
            }
        }
        panic!("missing {needle:?} in {buffer:?}");
    }

    fn select(app: &mut App, from: (u16, u16), to: (u16, u16)) -> Option<String> {
        mouse(app, MouseEventKind::Down(MouseButton::Left), from.0, from.1);
        mouse(app, MouseEventKind::Drag(MouseButton::Left), to.0, to.1);
        mouse(app, MouseEventKind::Up(MouseButton::Left), to.0, to.1)
    }

    #[test]
    fn working_shimmer_moves_only_across_the_active_title() {
        use super::super::app::Status;
        use crate::i18n::Language;

        for (language, title) in [(Language::En, "Working"), (Language::Ru, "Работаю")] {
            let mut app = App {
                language,
                status: Status::Working,
                task_started_at: Some(chrono::Utc::now()),
                ..Default::default()
            };
            app.push_user_message("question".into());
            let mut terminal = Terminal::new(TestBackend::new(80, 24)).unwrap();
            let mut colors = |frame_index| {
                app.animation_frame = frame_index;
                terminal.draw(|frame| render(&mut app, frame)).unwrap();
                let (x, y) = find(&terminal, title);
                let buffer = terminal.backend().buffer();
                let end = x + title.chars().count() as u16;
                assert_eq!(buffer[(x - 2, y)].symbol(), "▸");
                assert_eq!(buffer[(end + 1, y)].symbol(), "·");
                (
                    (x..end).map(|i| buffer[(i, y)].fg).collect::<Vec<_>>(),
                    [buffer[(x - 2, y)].fg, buffer[(end + 1, y)].fg],
                )
            };
            let (left, fixed) = colors(2);
            let (right, unchanged) = colors(8);
            assert_ne!(left[0], left[6]);
            assert_eq!(left[0], right[6]);
            assert_eq!(left[6], right[0]);
            assert_eq!(left[6], theme::muted());
            assert_eq!(fixed, unchanged);
        }
    }

    #[test]
    fn working_row_has_one_background_line_before_the_editor() {
        use super::super::app::Status;
        let mut app = App {
            language: crate::i18n::Language::En,
            status: Status::Working,
            task_started_at: Some(chrono::Utc::now()),
            ..Default::default()
        };
        app.push_user_message("question".into());
        let mut terminal = Terminal::new(TestBackend::new(100, 24)).unwrap();
        terminal.draw(|frame| render(&mut app, frame)).unwrap();
        let (_, working) = find(&terminal, "Working");
        let (_, input) = find(&terminal, "What shall we work on?");
        let buffer = terminal.backend().buffer();
        assert_eq!(input, working + 3);
        for x in 0..100 {
            assert_eq!(buffer[(x, working + 1)].symbol(), " ");
            assert_eq!(buffer[(x, working + 1)].bg, Color::Reset);
            assert_eq!(buffer[(x, working + 2)].bg, theme::surface());
        }
    }

    #[test]
    fn steering_keeps_earlier_calls_folded_and_finishes_after_the_last_correction() {
        use super::super::app::Status;
        let start = chrono::Utc::now();
        let mut app = App {
            language: crate::i18n::Language::En,
            ..Default::default()
        };
        app.start_pending_input("first question");
        app.task_started_at = Some(start);
        app.consume_pending_inputs();
        app.transcript
            .push_tool_message("read_file — earlier call".into());
        app.push_user_message("first correction".into());
        app.transcript
            .push_tool_message("search_files — middle call".into());
        app.push_user_message("last correction".into());
        let mut terminal = Terminal::new(TestBackend::new(100, 24)).unwrap();
        for title in ["Working", "Finished · 15 sec"] {
            if title != "Working" {
                app.push_kodrik_message("final answer".into());
                app.task_finished_at = Some(start + chrono::TimeDelta::seconds(15));
                app.status = Status::Done;
            }
            terminal.draw(|frame| render(&mut app, frame)).unwrap();
            let summaries = (0..24)
                .filter(|&y| {
                    Row::capture(terminal.backend().buffer(), y)
                        .source
                        .contains("Ran 1 call")
                })
                .collect::<Vec<_>>();
            let [earlier, middle] = summaries[..] else {
                panic!("expected two collapsed segments: {summaries:?}")
            };
            let first = find(&terminal, "first correction").1;
            let last = find(&terminal, "last correction").1;
            assert!(find(&terminal, "first question").1 < earlier && earlier < first);
            assert!(first < middle && middle < last);
            assert!(last < find(&terminal, title).1);
            if title != "Working" {
                assert_eq!(
                    find(&terminal, "final answer").1,
                    find(&terminal, title).1 + 2
                );
            }
            let x = find(&terminal, "Ran 1 call").0;
            mouse(
                &mut app,
                MouseEventKind::Down(MouseButton::Left),
                x,
                earlier,
            );
            mouse(&mut app, MouseEventKind::Up(MouseButton::Left), x, earlier);
            terminal.draw(|frame| render(&mut app, frame)).unwrap();
            assert!(find(&terminal, "read_file").1 < find(&terminal, "first correction").1);
            assert!(!(0..24).any(|y| {
                Row::capture(terminal.backend().buffer(), y)
                    .source
                    .contains("search_files")
            }));
            let (x, y) = find(&terminal, "Ran 1 call");
            mouse(&mut app, MouseEventKind::Down(MouseButton::Left), x, y);
            mouse(&mut app, MouseEventKind::Up(MouseButton::Left), x, y);
        }
    }

    #[test]
    fn stopped_work_hides_calls_and_can_be_reopened() {
        use super::super::app::Status;
        let mut app = App::default();
        app.start_pending_input("question");
        app.consume_pending_inputs();
        app.transcript
            .push_tool_message("read_file — interrupted".into());
        app.status = Status::Stopped;
        app.task_finished_at = Some(chrono::Utc::now());
        let mut terminal = Terminal::new(TestBackend::new(100, 24)).unwrap();
        terminal.draw(|frame| render(&mut app, frame)).unwrap();
        let (x, y) = find(&terminal, "Stopped ·");
        assert!(y > find(&terminal, "question").1);
        let visible = |terminal: &Terminal<TestBackend>, text: &str| {
            (0..24).any(|y| {
                Row::capture(terminal.backend().buffer(), y)
                    .source
                    .contains(text)
            })
        };
        assert!(!visible(&terminal, "read_file"));
        mouse(&mut app, MouseEventKind::Down(MouseButton::Left), x, y);
        mouse(&mut app, MouseEventKind::Up(MouseButton::Left), x, y);
        terminal.draw(|frame| render(&mut app, frame)).unwrap();
        assert!(visible(&terminal, "read_file"));
        app.start_pending_input("another question");
        terminal.draw(|frame| render(&mut app, frame)).unwrap();
        assert!(find(&terminal, "Stopped ·").1 < find(&terminal, "another question").1);
    }

    #[test]
    fn work_rows_omit_zero_calls() {
        use super::super::app::Status;
        let start = chrono::Utc::now();
        let mut app = App {
            language: crate::i18n::Language::En,
            status: Status::Working,
            task_started_at: Some(start),
            ..Default::default()
        };
        app.push_user_message("question".into());
        let mut terminal = Terminal::new(TestBackend::new(100, 24)).unwrap();
        for title in ["Working", "Finished"] {
            if title == "Finished" {
                app.push_kodrik_message("answer".into());
                app.task_finished_at = Some(start + chrono::TimeDelta::seconds(2));
                app.status = Status::Done;
            }
            terminal.draw(|frame| render(&mut app, frame)).unwrap();
            let (_, y) = find(&terminal, title);
            let row: String = (0..100)
                .map(|x| terminal.backend().buffer()[(x, y)].symbol())
                .collect();
            assert!(!row.contains("0 calls"), "{row}");
        }
    }

    #[test]
    fn working_row_counts_calls_truncates_and_stays_open_when_finished() {
        use super::super::{app::Status, show_progress};
        use crate::agent::AgentEvent;

        let start = chrono::Utc::now();
        let mut app = App {
            language: crate::i18n::Language::En,
            task_started_at: Some(start),
            status: Status::Working,
            ..Default::default()
        };
        app.push_user_message("question".into());
        for (id, cmd) in [
            ("first", "pwd"),
            ("second", "echo 界界界界界界界界界界界界界界界界界界界界"),
        ] {
            show_progress(
                &mut app,
                AgentEvent::ToolStarted {
                    call_id: id.into(),
                    name: "exec_command".into(),
                    arguments: serde_json::json!({"cmd": cmd}),
                },
            );
        }
        let mut terminal = Terminal::new(TestBackend::new(60, 24)).unwrap();
        let lines = |terminal: &Terminal<TestBackend>| {
            terminal
                .backend()
                .buffer()
                .content
                .chunks(60)
                .map(|row| row.iter().map(|cell| cell.symbol()).collect::<String>())
                .collect::<Vec<_>>()
        };
        terminal.draw(|frame| render(&mut app, frame)).unwrap();
        let screen = lines(&terminal);
        let row = screen
            .iter()
            .find(|row| row.contains("2 calls · exec_command: echo"));
        assert!(
            row.is_some_and(|row| row.trim_end().ends_with('…')),
            "{screen:?}"
        );
        assert!(!screen.iter().any(|row| row.contains("×2")));
        let (x, y) = find(&terminal, "2 calls");
        mouse(&mut app, MouseEventKind::Down(MouseButton::Left), x, y);
        mouse(&mut app, MouseEventKind::Up(MouseButton::Left), x, y);
        show_progress(
            &mut app,
            AgentEvent::ToolFinished {
                call_id: "second".into(),
                failed: false,
                output: serde_json::json!("done"),
            },
        );
        terminal.draw(|frame| render(&mut app, frame)).unwrap();
        assert!(
            lines(&terminal)
                .iter()
                .any(|row| row.contains("2 calls · exec_command: pwd"))
        );
        assert!(lines(&terminal).iter().any(|row| row.contains("×2")));
        show_progress(
            &mut app,
            AgentEvent::ToolFinished {
                call_id: "first".into(),
                failed: false,
                output: serde_json::json!("done"),
            },
        );
        terminal.draw(|frame| render(&mut app, frame)).unwrap();
        assert!(
            lines(&terminal)
                .iter()
                .any(|row| row.trim_end().ends_with("2 calls"))
        );
        app.push_kodrik_message("final answer".into());
        app.task_finished_at = Some(start + chrono::TimeDelta::seconds(8));
        app.status = Status::Done;
        terminal.draw(|frame| render(&mut app, frame)).unwrap();
        assert!(
            lines(&terminal)
                .iter()
                .any(|row| row.contains("Finished · 8 sec · 2 calls"))
        );
        assert!(find(&terminal, "exec_command  ×2").1 < find(&terminal, "final answer").1);
    }

    #[test]
    fn commentary_and_final_answer_leave_a_blank_line_before_status() {
        use super::super::app::Status;
        let start = chrono::Utc::now();
        let mut app = App {
            language: crate::i18n::Language::En,
            task_started_at: Some(start),
            status: Status::Working,
            ..Default::default()
        };
        app.push_user_message("question".into());
        app.transcript
            .push_tool_message("search_files — done".into());
        app.transcript
            .push_tool_message("exec_command — done\n$ git status".into());
        app.push_kodrik_message("checking".into());
        let mut terminal = Terminal::new(TestBackend::new(80, 24)).unwrap();
        terminal.draw(|frame| render(&mut app, frame)).unwrap();
        assert_eq!(
            find(&terminal, "Working").1,
            find(&terminal, "checking").1 + 2
        );
        app.transcript.push_tool_message("read_file — done".into());
        terminal.draw(|frame| render(&mut app, frame)).unwrap();
        assert_eq!(
            find(&terminal, "Working").1,
            find(&terminal, "checking").1 + 2
        );
        let (x, y) = find(&terminal, "Working");
        mouse(&mut app, MouseEventKind::Down(MouseButton::Left), x, y);
        mouse(&mut app, MouseEventKind::Up(MouseButton::Left), x, y);
        terminal.draw(|frame| render(&mut app, frame)).unwrap();
        assert!(find(&terminal, "search_files").1 < find(&terminal, "checking").1);
        assert!(find(&terminal, "Working").1 < find(&terminal, "read_file").1);
        app.transcript.append_delta("answer");
        terminal.draw(|frame| render(&mut app, frame)).unwrap();
        assert!(find(&terminal, "checking").1 < find(&terminal, "Working").1);
        assert!(find(&terminal, "read_file").1 < find(&terminal, "answer").1);
        app.transcript.finish_stream("answer\nlast line".into());
        app.status = Status::Done;
        app.task_finished_at = Some(start + chrono::TimeDelta::seconds(1));
        terminal.draw(|frame| render(&mut app, frame)).unwrap();
        let y = find(&terminal, "Finished").1;
        assert!(find(&terminal, "checking").1 < find(&terminal, "read_file").1);
        assert!(find(&terminal, "read_file").1 < find(&terminal, "answer").1);
        let group = find(&terminal, "2 calls · exec_command: git status");
        assert!(y < group.1 && group.1 < find(&terminal, "checking").1);
        assert_eq!(
            terminal.backend().buffer()[(group.0, group.1)].fg,
            theme::accent()
        );
        assert_eq!(terminal.backend().buffer()[(3, y)].fg, theme::muted());
        assert_eq!(find(&terminal, "read_file  ×1").0, group.0);
        assert_eq!(
            find(&terminal, "read_file").1,
            find(&terminal, "checking").1 + 1
        );
        mouse(
            &mut app,
            MouseEventKind::Down(MouseButton::Left),
            group.0,
            group.1,
        );
        mouse(
            &mut app,
            MouseEventKind::Up(MouseButton::Left),
            group.0,
            group.1,
        );
        terminal.draw(|frame| render(&mut app, frame)).unwrap();
        assert!(find(&terminal, "$ git status").1 < find(&terminal, "checking").1);
        let y = find(&terminal, "Finished").1;
        assert!((0..80).all(|x| terminal.backend().buffer()[(x, y - 1)].symbol() == " "));
    }

    #[test]
    fn finished_folds_commentary_even_without_tool_calls() {
        use super::super::app::Status;
        let start = chrono::Utc::now();
        let mut app = App {
            language: crate::i18n::Language::En,
            task_started_at: Some(start),
            task_finished_at: Some(start + chrono::TimeDelta::seconds(1)),
            status: Status::Done,
            ..Default::default()
        };
        app.push_user_message("question".into());
        app.push_kodrik_message("checking".into());
        app.push_kodrik_message("verified".into());
        app.push_kodrik_message("answer".into());
        let mut terminal = Terminal::new(TestBackend::new(80, 24)).unwrap();
        for opened in [false, true, false] {
            terminal.draw(|frame| render(&mut app, frame)).unwrap();
            let (x, y) = find(&terminal, "Finished");
            let answer = find(&terminal, "answer").1;
            assert!(y < answer);
            if opened {
                assert!(find(&terminal, "checking").1 < find(&terminal, "verified").1);
                assert!(find(&terminal, "verified").1 < answer);
            } else {
                assert_eq!(answer, y + 2);
            }
            mouse(&mut app, MouseEventKind::Down(MouseButton::Left), x, y);
            mouse(&mut app, MouseEventKind::Up(MouseButton::Left), x, y);
        }
    }

    #[test]
    fn completed_work_collapses_above_the_answer() {
        use chrono::TimeZone;
        let start = chrono::Local
            .with_ymd_and_hms(2026, 12, 25, 14, 0, 0)
            .single()
            .unwrap()
            .to_utc();
        let mut app = App {
            language: crate::i18n::Language::En,
            task_started_at: Some(start),
            ..Default::default()
        };
        app.push_user_message("question".into());
        super::super::show_progress(
            &mut app,
            crate::agent::AgentEvent::ReasoningDelta("Checking the inputs".into()),
        );
        app.transcript
            .push_tool_message("read_file — done\nresult".into());
        let mut terminal = Terminal::new(TestBackend::new(80, 24)).unwrap();
        terminal.draw(|frame| render(&mut app, frame)).unwrap();
        let question_bottom = find(&terminal, "question").1 + 1;
        let reasoning = find(&terminal, "Reasoning").1;
        assert!(reasoning > question_bottom + 1);
        assert_eq!(
            terminal.backend().buffer()[(0, reasoning - 1)].bg,
            Color::Reset
        );

        app.push_kodrik_message("checked inputs".into());
        app.push_kodrik_message("final answer".into());
        app.task_finished_at = Some(start + chrono::TimeDelta::seconds(73));
        app.status = super::super::app::Status::Done;
        terminal.draw(|frame| render(&mut app, frame)).unwrap();
        let text = |terminal: &Terminal<TestBackend>| {
            terminal
                .backend()
                .buffer()
                .content
                .iter()
                .map(|cell| cell.symbol())
                .collect::<String>()
        };
        assert!(!text(&terminal).contains("read_file"));
        assert!(!text(&terminal).contains("Reasoning"));
        assert!(!text(&terminal).contains("checked inputs"));
        assert!(text(&terminal).contains("final answer"));
        let (x, y) = find(&terminal, "Finished");
        assert_eq!(find(&terminal, "final answer").1, y + 2);
        assert_eq!(terminal.backend().buffer()[(0, y - 1)].bg, Color::Reset);
        assert!(!text(&terminal).contains("Activity"));
        assert_eq!(text(&terminal).matches("Finished").count(), 1);
        assert!(!text(&terminal).contains("Done"));
        assert!(!text(&terminal).contains("1:13"));
        assert_eq!(find(&terminal, "Finished · 1 min 13 sec · 1 call").1, y);
        assert_eq!(find(&terminal, "December 25, 2026 at 14:01").1, y);
        let before = terminal.backend().buffer()[(x, y)].bg;
        mouse(&mut app, MouseEventKind::Moved, x, y);
        terminal.draw(|frame| render(&mut app, frame)).unwrap();
        assert_ne!(terminal.backend().buffer()[(x, y)].bg, before);
        mouse(&mut app, MouseEventKind::Down(MouseButton::Left), x, y);
        mouse(&mut app, MouseEventKind::Up(MouseButton::Left), x, y);
        terminal.draw(|frame| render(&mut app, frame)).unwrap();
        assert!(find(&terminal, "Reasoning").1 < find(&terminal, "final answer").1);
        assert!(find(&terminal, "Reasoning").1 < find(&terminal, "read_file").1);
        assert!(find(&terminal, "read_file").1 < find(&terminal, "checked inputs").1);
        assert!(find(&terminal, "checked inputs").1 < find(&terminal, "final answer").1);
        assert!(find(&terminal, "Reasoning").0 > x);
        assert!(find(&terminal, "read_file").0 > x);
        assert!(find(&terminal, "Finished").1 < find(&terminal, "Reasoning").1);
        app.start_pending_input("next question");
        app.push_user_message("next question".into());
        terminal.draw(|frame| render(&mut app, frame)).unwrap();
        assert!(find(&terminal, "Finished").1 < find(&terminal, "next question").1);
        let (x, y) = find(&terminal, "Finished");
        mouse(&mut app, MouseEventKind::Down(MouseButton::Left), x, y);
        mouse(&mut app, MouseEventKind::Up(MouseButton::Left), x, y);
        terminal.draw(|frame| render(&mut app, frame)).unwrap();
        assert!(!text(&terminal).contains("read_file"));
        assert!(find(&terminal, "Finished").1 < find(&terminal, "next question").1);
        app.language = crate::i18n::Language::Ru;
        terminal.draw(|frame| render(&mut app, frame)).unwrap();
        assert_eq!(
            find(&terminal, "Завершено · 1 мин 13 с · 1 вызов").1,
            find(&terminal, "25 декабря 2026 в 14:01").1,
        );
    }

    #[test]
    fn click_opens_tool_group_then_only_the_targeted_call() {
        use super::super::app::ToolState;
        let mut app = App::default();
        for (index, (tool, arg, state, status)) in [
            (
                "exec_command",
                "$ echo привет",
                ToolState::Success,
                "exit 0",
            ),
            ("exec_command", "$ pwd", ToolState::Failed, "exit 1"),
            ("read_file", "≡ path: source.rs", ToolState::Success, "done"),
        ]
        .into_iter()
        .enumerate()
        {
            let full = format!("{arg}\n│ result-{index}");
            app.transcript.messages.push(AppMessage {
                role: AppMessageRole::Tool(state),
                content: format!("{tool} — {status}\n{full}"),
            });
            app.transcript.full_tools.insert(index, full);
        }
        let mut terminal = Terminal::new(TestBackend::new(80, 24)).unwrap();
        let click = |app: &mut App, (x, y)| {
            for kind in [
                MouseEventKind::Down(MouseButton::Left),
                MouseEventKind::Up(MouseButton::Left),
            ] {
                assert_eq!(mouse(app, kind, x, y), None);
            }
        };
        terminal.draw(|frame| render(&mut app, frame)).unwrap();
        let header = find(&terminal, "exec_command  ×2");
        let text = |terminal: &Terminal<TestBackend>| {
            terminal
                .backend()
                .buffer()
                .content
                .iter()
                .map(|cell| cell.symbol())
                .collect::<String>()
        };
        assert!(text(&terminal).contains("1 failed"));
        assert!(!text(&terminal).contains("pwd"));
        click(&mut app, header);
        terminal.draw(|frame| render(&mut app, frame)).unwrap();
        let (x, y) = find(&terminal, "$ pwd");
        assert!(find(&terminal, "$ echo привет").1 < y);
        assert!(y < find(&terminal, "read_file").1);
        assert!(!text(&terminal).contains("result-"));
        assert_eq!(
            select(&mut app, (x, y), (x + 4, y)).as_deref(),
            Some("$ pwd")
        );
        click(&mut app, (x, y));
        terminal.draw(|frame| render(&mut app, frame)).unwrap();
        assert!(text(&terminal).contains("result-1"));
        assert!(!text(&terminal).contains("result-0"));
        click(&mut app, find(&terminal, "exec_command  ×2"));
        terminal.draw(|frame| render(&mut app, frame)).unwrap();
        assert!(!text(&terminal).contains("pwd"));
        app.update(crossterm::event::KeyEvent::new(
            crossterm::event::KeyCode::Char('t'),
            KeyModifiers::CONTROL,
        ));
        terminal.draw(|frame| render(&mut app, frame)).unwrap();
        for index in 0..3 {
            assert!(text(&terminal).contains(&format!("result-{index}")));
        }
    }

    #[test]
    fn soft_wraps_copy_the_original_spaces_in_both_directions() {
        let mut app = App::default();
        app.push_kodrik_message("alpha beta gamma delta".into());
        let mut terminal = Terminal::new(TestBackend::new(13, 30)).unwrap();
        terminal.draw(|frame| render(&mut app, frame)).unwrap();
        let from = find(&terminal, "alpha");
        let (x, y) = find(&terminal, "delta");
        let to = (x + 4, y);
        assert_eq!(
            select(&mut app, from, to).as_deref(),
            Some("alpha beta gamma delta")
        );
        assert_eq!(
            select(&mut app, to, from).as_deref(),
            Some("alpha beta gamma delta")
        );
    }

    #[test]
    fn copying_pasted_user_text_preserves_indentation_and_blank_lines() {
        let content = "  alpha\n    beta  界\n\n  gamma";
        for width in [12, 20, 80] {
            let mut app = App::default();
            app.push_user_message(content.into());
            let mut terminal = Terminal::new(TestBackend::new(width, 40)).unwrap();
            terminal.draw(|frame| render(&mut app, frame)).unwrap();
            let (_, y) = find(&terminal, "alpha");
            let (x, last_y) = find(&terminal, "gamma");
            assert_eq!(
                select(&mut app, (3, y), (x + 4, last_y)).as_deref(),
                Some(content),
                "width {width}"
            );
        }
    }

    #[test]
    fn wrapping_preserves_multiple_spaces_and_unicode_at_various_widths() {
        let content = "alpha  beta   界🙂 e\u{301} omega";
        for width in [10, 11, 12, 15, 20, 40] {
            let mut app = App::default();
            app.transcript.messages.push(AppMessage {
                role: AppMessageRole::Approval,
                content: content.into(),
            });
            let mut terminal = Terminal::new(TestBackend::new(width, 30)).unwrap();
            terminal.draw(|frame| render(&mut app, frame)).unwrap();
            let from = find(&terminal, "alpha");
            let (x, y) = find(&terminal, "omega");
            assert_eq!(
                select(&mut app, from, (x + 4, y)).as_deref(),
                Some(content),
                "width {width}"
            );
        }
    }

    #[test]
    fn input_selection_keeps_soft_wraps_and_explicit_newlines() {
        let mut app = App::default();
        let input = "abcdefgh  слово\nijк界🙂klmn\nlast";
        app.insert_input(input);
        let mut terminal = Terminal::new(TestBackend::new(11, 30)).unwrap();
        terminal.draw(|frame| render(&mut app, frame)).unwrap();
        let from = find(&terminal, "abcdefg");
        assert_eq!(find(&terminal, "слово"), (3, from.1 + 2));
        let (x, y) = find(&terminal, "last");
        assert_eq!(select(&mut app, from, (x + 3, y)).as_deref(), Some(input));
        assert_eq!(app.composer.input, input);
    }

    #[test]
    fn wide_character_selection_highlights_and_copies_whole_graphemes() {
        let mut app = App::default();
        app.push_kodrik_message("Ж界🙂e\u{301}".into());
        let mut terminal = Terminal::new(TestBackend::new(40, 20)).unwrap();
        terminal.draw(|frame| render(&mut app, frame)).unwrap();
        let (x, y) = find(&terminal, "Ж");
        assert_eq!(
            select(&mut app, (x + 2, y), (x + 4, y)).as_deref(),
            Some("界🙂")
        );
        terminal.draw(|frame| render(&mut app, frame)).unwrap();
        assert_eq!(
            terminal.backend().buffer()[(x + 1, y)].bg,
            theme::selection()
        );
    }

    #[test]
    fn click_does_not_copy_and_streaming_cannot_change_selected_text() {
        let mut app = App::default();
        app.push_kodrik_message("original".into());
        let mut terminal = Terminal::new(TestBackend::new(40, 20)).unwrap();
        terminal.draw(|frame| render(&mut app, frame)).unwrap();
        let (x, y) = find(&terminal, "original");
        assert_eq!(select(&mut app, (x, y), (x, y)), None);
        assert_eq!(
            select(&mut app, (x, y), (x + 7, y)).as_deref(),
            Some("original")
        );
        app.transcript.messages[0].content = "updated reply".into();
        terminal.draw(|frame| render(&mut app, frame)).unwrap();
        assert_eq!(app.view.selected_text().as_deref(), Some("original"));
        assert_eq!(find(&terminal, "original"), (x, y));
        app.view.clear_selection();
        terminal.draw(|frame| render(&mut app, frame)).unwrap();
        find(&terminal, "updated reply");
    }

    #[test]
    fn latest_hint_is_visible_and_is_not_clickable_when_scrolled() {
        let mut app = App::default();
        for index in 0..30 {
            app.push_kodrik_message(format!("row {index}"));
        }
        let mut terminal = Terminal::new(TestBackend::new(80, 20)).unwrap();
        terminal.draw(|frame| render(&mut app, frame)).unwrap();
        mouse(&mut app, MouseEventKind::ScrollUp, 10, 10);
        terminal.draw(|frame| render(&mut app, frame)).unwrap();
        let (x, y) = find(&terminal, "Esc to latest");
        let scroll = app.scroll;
        mouse(&mut app, MouseEventKind::Down(MouseButton::Left), x, y);
        mouse(&mut app, MouseEventKind::Up(MouseButton::Left), x, y);
        assert_eq!(app.scroll, scroll);
        app.update(crossterm::event::KeyEvent::new(
            crossterm::event::KeyCode::Esc,
            KeyModifiers::NONE,
        ));
        terminal.draw(|frame| render(&mut app, frame)).unwrap();
        let text = terminal
            .backend()
            .buffer()
            .content
            .iter()
            .map(|cell| cell.symbol())
            .collect::<String>();
        assert!(!text.contains("Esc to latest"));
    }

    #[test]
    fn escape_returns_to_latest_without_changing_draft_or_arming_double_escape() {
        for status in [
            super::super::app::Status::Ready,
            super::super::app::Status::Working,
        ] {
            let mut app = App::default();
            app.status = status;
            for index in 0..30 {
                app.push_kodrik_message(format!("row {index}"));
            }
            app.insert_input("draft");
            let cursor = app.composer.input_cursor;
            let mut terminal = Terminal::new(TestBackend::new(60, 20)).unwrap();
            terminal.draw(|frame| render(&mut app, frame)).unwrap();
            mouse(&mut app, MouseEventKind::ScrollUp, 10, 10);
            assert!(app.scroll > 0);
            terminal.draw(|frame| render(&mut app, frame)).unwrap();
            let text = terminal
                .backend()
                .buffer()
                .content
                .iter()
                .map(|cell| cell.symbol())
                .collect::<String>();
            assert!(!text.contains("Esc to stop"));
            assert!(text.contains("Esc to latest"));
            app.update(crossterm::event::KeyEvent::new(
                crossterm::event::KeyCode::Esc,
                KeyModifiers::NONE,
            ));
            assert_eq!(app.scroll, 0);
            assert_eq!(app.composer.input, "draft");
            assert_eq!(app.composer.input_cursor, cursor);
            assert!(app.navigation.escape.is_none());
            terminal.draw(|frame| render(&mut app, frame)).unwrap();
            find(&terminal, "row 29");
        }
    }

    #[test]
    fn wheel_scroll_is_bounded_and_does_not_move_input_cursor() {
        let mut app = App::default();
        for index in 0..30 {
            app.push_kodrik_message(format!("row {index}"));
        }
        app.insert_input("draft");
        let cursor = app.composer.input_cursor;
        let mut terminal = Terminal::new(TestBackend::new(40, 20)).unwrap();
        terminal.draw(|frame| render(&mut app, frame)).unwrap();
        for _ in 0..100 {
            mouse(&mut app, MouseEventKind::ScrollUp, 10, 10);
        }
        let top = app.scroll;
        assert!(top > 0);
        mouse(&mut app, MouseEventKind::ScrollUp, 10, 10);
        assert_eq!(app.scroll, top);
        assert_eq!(app.composer.input_cursor, cursor);
        for _ in 0..100 {
            mouse(&mut app, MouseEventKind::ScrollDown, 10, 10);
        }
        assert_eq!(app.scroll, 0);
    }

    #[test]
    fn status_and_session_picker_are_selectable() {
        let mut app = App {
            model: "test-model".into(),
            ..Default::default()
        };
        let mut terminal = Terminal::new(TestBackend::new(60, 20)).unwrap();
        terminal.draw(|frame| render(&mut app, frame)).unwrap();
        let (x, y) = find(&terminal, "test-model");
        assert_eq!(
            select(&mut app, (x, y), (x + 9, y)).as_deref(),
            Some("test-model")
        );
        app.overlay = crate::commands::tui::app::Overlay::Sessions(vec![(
            crate::agent::session::SessionId::new("session-id"),
            crate::commands::tui::session_picker::Entry::new("session title".into(), None, false),
        )]);
        terminal.draw(|frame| render(&mut app, frame)).unwrap();
        let (x, y) = find(&terminal, "session title");
        assert_eq!(
            select(&mut app, (x, y), (x + 12, y)).as_deref(),
            Some("session title")
        );
    }

    #[test]
    fn crossing_into_footer_excludes_hidden_newer_messages() {
        let mut app = App::default();
        for index in 0..30 {
            app.push_kodrik_message(format!("row {index:02}"));
        }
        app.insert_input("draft");
        let mut terminal = Terminal::new(TestBackend::new(40, 20)).unwrap();
        terminal.draw(|frame| render(&mut app, frame)).unwrap();
        app.scroll = 20;
        terminal.draw(|frame| render(&mut app, frame)).unwrap();
        let from = find(&terminal, "row 19");
        let (x, y) = find(&terminal, "draft");
        let text = select(&mut app, from, (x + 4, y)).unwrap();
        assert!(text.starts_with("row 19"), "{text}");
        assert!(text.ends_with("draft"), "{text}");
        assert!(!text.contains("row 20"), "{text}");
    }

    #[test]
    fn edge_tick_scrolls_a_drag_and_resize_cancels_it() {
        let mut app = App::default();
        for index in 0..30 {
            app.push_kodrik_message(format!("row {index}"));
        }
        let mut terminal = Terminal::new(TestBackend::new(40, 20)).unwrap();
        terminal.draw(|frame| render(&mut app, frame)).unwrap();
        mouse(&mut app, MouseEventKind::Down(MouseButton::Left), 5, 5);
        mouse(&mut app, MouseEventKind::Drag(MouseButton::Left), 5, 0);
        assert!(app.view.tick(&mut app.scroll));
        assert_eq!(app.scroll, 1);
        assert!(app.view.selected_text().is_some());
        let mut resized = Terminal::new(TestBackend::new(20, 10)).unwrap();
        resized.draw(|frame| render(&mut app, frame)).unwrap();
        assert!(app.view.selected_text().is_none());
    }

    #[test]
    fn dragging_from_input_into_history_can_autoscroll() {
        let mut app = App::default();
        for index in 0..30 {
            app.push_kodrik_message(format!("row {index}"));
        }
        app.insert_input("draft");
        let mut terminal = Terminal::new(TestBackend::new(40, 20)).unwrap();
        terminal.draw(|frame| render(&mut app, frame)).unwrap();
        let (x, y) = find(&terminal, "draft");
        mouse(&mut app, MouseEventKind::Down(MouseButton::Left), x, y);
        mouse(&mut app, MouseEventKind::Drag(MouseButton::Left), 5, 0);
        assert!(app.view.tick(&mut app.scroll));
        assert_eq!(app.scroll, 1);
    }

    #[test]
    fn dragging_across_one_wide_character_copies_it() {
        let mut app = App::default();
        app.push_kodrik_message("界".into());
        let mut terminal = Terminal::new(TestBackend::new(40, 20)).unwrap();
        terminal.draw(|frame| render(&mut app, frame)).unwrap();
        let (x, y) = find(&terminal, "界");
        assert_eq!(select(&mut app, (x, y), (x + 1, y)).as_deref(), Some("界"));
    }

    #[test]
    fn pasted_tabs_before_unicode_do_not_break_selection_byte_boundaries() {
        let mut app = App::default();
        app.insert_input("a\t界🙂");
        let mut terminal = Terminal::new(TestBackend::new(40, 20)).unwrap();
        terminal.draw(|frame| render(&mut app, frame)).unwrap();
        let (x, y) = find(&terminal, "a界🙂");
        assert_eq!(
            select(&mut app, (x, y), (x + 4, y)).as_deref(),
            Some("a\t界🙂")
        );
    }

    #[test]
    fn explicit_leading_and_trailing_newlines_in_input_are_preserved() {
        let mut app = App::default();
        app.insert_input("\nhello\n");
        let mut terminal = Terminal::new(TestBackend::new(40, 20)).unwrap();
        terminal.draw(|frame| render(&mut app, frame)).unwrap();
        let (x, y) = find(&terminal, "hello");
        assert_eq!(
            select(&mut app, (x, y - 1), (x, y + 1)).as_deref(),
            Some("\nhello\n")
        );
    }

    #[test]
    fn tool_rows_copy_indentation_and_menu_descriptions_are_selectable() {
        let mut app = App::default();
        app.transcript
            .push_tool_message("run\n    界🙂\nnext".into());
        let mut terminal = Terminal::new(TestBackend::new(60, 25)).unwrap();
        terminal.draw(|frame| render(&mut app, frame)).unwrap();
        let from = find(&terminal, "run");
        let (x, y) = find(&terminal, "next");
        assert_eq!(
            select(&mut app, from, (x + 3, y)).as_deref(),
            Some("run\n    界🙂\nnext")
        );
        app.view.clear_selection();
        app.insert_input("/");
        terminal.draw(|frame| render(&mut app, frame)).unwrap();
        let (x, y) = find(&terminal, "Start a new session");
        assert_eq!(
            select(&mut app, (x, y), (x + 18, y)).as_deref(),
            Some("Start a new session")
        );
    }

    #[test]
    fn copy_notice_is_selectable_on_the_next_gesture() {
        let mut app = App::default();
        app.push_kodrik_message("answer".into());
        let mut terminal = Terminal::new(TestBackend::new(60, 20)).unwrap();
        terminal.draw(|frame| render(&mut app, frame)).unwrap();
        let (x, y) = find(&terminal, "answer");
        select(&mut app, (x, y), (x + 5, y));
        let id = app.view.selection_id();
        super::super::complete_copy(
            &mut app,
            id,
            Ok(super::super::clipboard::CopyOutcome::Confirmed),
            |_| Ok(()),
        );
        terminal.draw(|frame| render(&mut app, frame)).unwrap();
        let (x, y) = find(&terminal, "Copied");
        assert_eq!(
            select(&mut app, (x, y), (x + 5, y)).as_deref(),
            Some("Copied")
        );
    }

    #[test]
    fn footer_selection_survives_notice_expiry_and_model_updates_consistently() {
        let mut app = App {
            model: "test-model".into(),
            ..Default::default()
        };
        app.set_copy_notice("Copied".into());
        let mut terminal = Terminal::new(TestBackend::new(60, 20)).unwrap();
        terminal.draw(|frame| render(&mut app, frame)).unwrap();
        let (x, y) = find(&terminal, "test-model");
        assert_eq!(
            select(&mut app, (x, y), (x + 9, y)).as_deref(),
            Some("test-model")
        );
        app.copy_notice = None;
        app.model = "new-model".into();
        terminal.draw(|frame| render(&mut app, frame)).unwrap();
        let row = |terminal: &Terminal<TestBackend>| {
            (0..60)
                .map(|x| terminal.backend().buffer()[(x, 19)].symbol())
                .collect::<String>()
        };
        assert!(row(&terminal).starts_with(" ◇ AI review · test-model"));
        assert!(row(&terminal).ends_with("Copied "));
        assert_eq!(app.view.selected_text().as_deref(), Some("test-model"));
        app.view.clear_selection();
        terminal.draw(|frame| render(&mut app, frame)).unwrap();
        assert!(row(&terminal).trim().starts_with("◇ AI review · new-model"));
    }

    #[test]
    fn closing_a_resized_picker_reflows_history_and_preserves_scroll() {
        let mut app = App::default();
        for index in 0..30 {
            app.push_kodrik_message(format!("message {index:02} has a long line"));
        }
        let mut terminal = Terminal::new(TestBackend::new(60, 30)).unwrap();
        terminal.draw(|frame| render(&mut app, frame)).unwrap();
        app.scroll = 10;
        terminal.draw(|frame| render(&mut app, frame)).unwrap();
        app.overlay = crate::commands::tui::app::Overlay::Sessions(vec![]);
        terminal.draw(|frame| render(&mut app, frame)).unwrap();
        assert_eq!(app.scroll, 10);
        let mut resized = Terminal::new(TestBackend::new(15, 30)).unwrap();
        resized.draw(|frame| render(&mut app, frame)).unwrap();
        if app.overlay.sessions().is_some() {
            app.overlay = crate::commands::tui::app::Overlay::None;
        };
        resized.draw(|frame| render(&mut app, frame)).unwrap();
        let (x, y) = find(&resized, "has a long");
        assert_eq!(
            select(&mut app, (x, y), (x + 9, y)).as_deref(),
            Some("has a long")
        );
    }
}
