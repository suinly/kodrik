use ratatui::layout::{Constraint, Layout, Rect};

#[derive(Default)]
pub(super) struct ScreenRows {
    pub input: u16,
    pub suggestions: u16,
    pub slash_menu: bool,
    pub show_status: bool,
    pub picker: bool,
    // None hides the plan; Some(0) shows just its summary.
    pub plan_details: Option<u16>,
}

pub(super) struct ScreenLayout {
    // Pending sends are history rows, not a second queue panel.
    pub history: Rect,
    // Suggestions replace status, and slash commands sit below the plan.
    pub command: Rect,
    pub plan: Rect,
    pub editor: Rect,
    pub input: Rect,
    pub footer: Rect,
}

impl ScreenLayout {
    pub fn calculate(area: Rect, rows: ScreenRows) -> Self {
        let command_height = if rows.suggestions > 0 {
            rows.suggestions
        } else if rows.show_status {
            1 + u16::from(area.height > rows.input.saturating_add(5))
        } else {
            0
        };
        let fixed = rows.input.saturating_add(3).saturating_add(command_height);
        // Leave at least two rows for history before expanding the plan.
        let available = area.height.saturating_sub(fixed.saturating_add(2));
        let gap = u16::from(rows.plan_details.is_some() && available >= 3);
        let plan_height = match rows.plan_details {
            Some(details) if available > 0 => details.saturating_add(2 + gap).min(available),
            // Even without a plan, leave a blank row above the normal editor.
            _ => u16::from(!rows.picker),
        };
        let history = Rect {
            height: area
                .height
                .saturating_sub(fixed.saturating_add(plan_height)),
            ..area
        };
        let lower = Rect::new(
            area.x,
            history.bottom(),
            area.width,
            area.height - history.height,
        );
        let mut constraints = [
            Constraint::Length(command_height),
            Constraint::Length(plan_height),
            Constraint::Min(3),
            Constraint::Length(1),
        ];
        if rows.slash_menu {
            constraints.swap(0, 1);
        }
        let slots = Layout::vertical(constraints).split(lower);
        let (command, plan_slot) = if rows.slash_menu {
            (slots[1], slots[0])
        } else {
            (slots[0], slots[1])
        };
        let plan = Rect::new(
            plan_slot.x,
            plan_slot.y.saturating_add(gap),
            plan_slot.width,
            plan_slot.height.saturating_sub(1 + gap),
        );
        let editor = slots[2];
        let input = Rect::new(
            editor.x.saturating_add(3),
            editor.y.saturating_add(1),
            editor.width.saturating_sub(3),
            editor.height.saturating_sub(2),
        );
        let footer = Rect::new(
            slots[3].x.saturating_add(1),
            slots[3].y,
            slots[3].width.saturating_sub(1),
            slots[3].height,
        );
        Self {
            history,
            command,
            plan,
            editor,
            input,
            footer,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tiny_screens_clip_the_plan_and_editor() {
        for height in 0..=5 {
            let screen = ScreenLayout::calculate(
                Rect::new(0, 0, 2, height),
                ScreenRows {
                    input: 6,
                    show_status: true,
                    plan_details: Some(12),
                    ..Default::default()
                },
            );
            assert_eq!(screen.history.height, 0);
            assert_eq!(screen.plan.height, 0);
            assert_eq!(screen.input.width, 0);
            assert!(screen.editor.bottom() <= height);
        }
    }

    #[test]
    fn multiline_editor_and_status_follow_resize() {
        let resize = |height| {
            ScreenLayout::calculate(
                Rect::new(2, 1, 40, height),
                ScreenRows {
                    input: 4,
                    show_status: true,
                    ..Default::default()
                },
            )
        };
        let screen = resize(20);
        assert_eq!(screen.history.height, 10);
        assert_eq!(screen.command.height, 2);
        assert_eq!(screen.input, Rect::new(5, 15, 37, 4));
        assert_eq!(screen.footer, Rect::new(3, 20, 39, 1));
        let short = resize(9);
        assert_eq!(short.command.height, 1);
        assert_eq!(short.input.height, 4);
        assert_eq!(short.history.height, 0);
    }

    #[test]
    fn expanded_plan_preserves_history_and_swaps_with_slash_menu() {
        for slash_menu in [false, true] {
            let screen = ScreenLayout::calculate(
                Rect::new(0, 0, 60, 16),
                ScreenRows {
                    input: 1,
                    suggestions: 3,
                    slash_menu,
                    plan_details: Some(30),
                    ..Default::default()
                },
            );
            assert_eq!(screen.history.height, 2);
            assert_eq!(screen.plan.height, 5);
            assert_eq!(screen.command.height, 3);
            assert_eq!(screen.plan.y < screen.command.y, slash_menu);
        }
    }
}
