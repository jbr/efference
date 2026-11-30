//! The frame a typed or yes/no inline prompt draws (docs/tui.md): the list's
//! `?`-marked question, an optional input line, and the key hint, in the same
//! styles and with the same indent as [`inline_list`](super::inline_list), so a
//! text prompt beside a list prompt reads as one family.
//!
//! A question that does not fit the width continues on indented rows, because
//! the question is where a prompt says what is being asked; the list's question
//! is one row and is cut.
//!
//! The editing is [`Line`]'s — the composer's bindings restricted to one line —
//! and a secret is the same editor drawn as a mask, so the keys do not differ
//! between a name and a key being pasted.

use super::inline_list::Line;
use super::session_form::render::Styles;
use ratatui::{
    buffer::Buffer,
    layout::{Constraint, Layout, Rect},
    style::Modifier,
    text::{Line as Text, Span},
    widgets::{Paragraph, Widget},
};

/// Everything one frame of the prompt shows.
pub struct PromptFrame<'a> {
    pub question: &'a str,
    /// The input line; `None` for a prompt answered by a single key.
    pub input: Option<PromptInput<'a>>,
    pub keys: &'a str,
}

/// The input line's content.
pub struct PromptInput<'a> {
    pub line: &'a Line,
    /// Each character is drawn as this one: a secret is never shown on the screen.
    pub mask: Option<char>,
    /// Shown, in italics, while the line is empty.
    pub placeholder: &'a str,
}

/// The viewport height a prompt needs on a terminal `width` columns wide.
pub fn height(question: &str, width: u16, has_input: bool) -> u16 {
    let rows = question_lines(question, width).len();
    u16::try_from(rows)
        .unwrap_or(u16::MAX)
        .saturating_add(1 + u16::from(has_input))
}

/// The question's rows: the width less the `? ` mark's two columns.
fn question_lines(question: &str, width: u16) -> Vec<String> {
    wrap(question, usize::from(width).saturating_sub(2).max(1))
}

/// Greedy word wrap at `width` columns; a word longer than the width stands
/// alone on its line.
pub fn wrap(text: &str, width: usize) -> Vec<String> {
    let mut lines = Vec::new();
    let mut line = String::new();
    for word in text.split_whitespace() {
        if !line.is_empty() && line.chars().count() + 1 + word.chars().count() > width {
            lines.push(std::mem::take(&mut line));
        }
        if !line.is_empty() {
            line.push(' ');
        }
        line.push_str(word);
    }
    if !line.is_empty() || lines.is_empty() {
        lines.push(line);
    }
    lines
}

/// Draw one frame of the prompt into `area`.
pub fn render(frame: &PromptFrame, buf: &mut Buffer, area: Rect, styles: Styles) {
    let question = question_lines(frame.question, area.width);
    let mut constraints = vec![Constraint::Length(
        u16::try_from(question.len()).unwrap_or(u16::MAX),
    )];
    if frame.input.is_some() {
        constraints.push(Constraint::Length(1));
    }
    constraints.extend([Constraint::Length(1), Constraint::Min(0)]);
    let layout = Layout::vertical(constraints).split(area);
    let mut slot = layout.iter().copied();
    let mut next = || slot.next().unwrap_or_default();

    let lines: Vec<Text> = question
        .into_iter()
        .enumerate()
        .map(|(row, line)| {
            let mark = if row == 0 { "? " } else { "  " };
            Text::from(vec![
                Span::styled(mark, styles.selected.add_modifier(Modifier::BOLD)),
                Span::styled(line, styles.title.add_modifier(Modifier::BOLD)),
            ])
        })
        .collect();
    Paragraph::new(lines).render(next(), buf);
    if let Some(input) = &frame.input {
        // The two columns of the list's indent, and a column for the caret to
        // sit in at the line's end.
        let width = usize::from(area.width).saturating_sub(2).max(1);
        let mut spans = vec![
            Span::raw("  "),
            Span::styled(input.line.view(input.mask, width), styles.text),
        ];
        if input.line.text().is_empty() && !input.placeholder.is_empty() {
            spans.push(Span::styled(
                input.placeholder,
                styles.hint.add_modifier(Modifier::ITALIC),
            ));
        }
        Paragraph::new(Text::from(spans)).render(next(), buf);
    }
    Paragraph::new(format!("  {}", frame.keys))
        .style(styles.hint)
        .render(next(), buf);
}
