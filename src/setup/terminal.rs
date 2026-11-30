//! The [`Prompter`] for a real terminal (docs/operating.md): inline prompts on
//! stdout — or on `/dev/tty` when stdout is a pipe, as under `op run`, which
//! pipes it to mask secrets — drawn by the same components as the startup picker
//! and the new-session form (docs/tui.md), in the TUI theme. Raw mode is held
//! only while a prompt is open, and every path out of a prompt restores the
//! terminal — including cancellation, which is a return value here rather than
//! a signal.
//!
//! An open prompt is an inline viewport that is erased when it closes; an
//! answered prompt leaves one line, so the transcript that is left on screen
//! reads as a record of what was chosen. The prompter counts the rows that record
//! occupies, so a flow that hands the terminal to a full-screen client can
//! [`erase`](Terminal::erase) it first and leave nothing behind when the
//! terminal is given back.
//! Secret entry draws a fixed mask, and the collapsed line has no mark of the
//! length.

use std::io::{IsTerminal, Write};
use std::path::Path;

use crossterm::cursor::{MoveToColumn, MoveUp};
use crossterm::event::{Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use crossterm::execute;
use crossterm::style::Stylize;
use crossterm::terminal::{Clear, ClearType, size};
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};

use super::{Cancelled, Choice, Prompter, Tone};
use crate::clients::tui::inline::{self, Inline, Out, Styles};
use crate::clients::tui::inline_list::{
    self, CellStyle, Column, Line, ListFrame, ListRow, fit, height_for, move_key,
};
use crate::clients::tui::inline_prompt::{self, PromptFrame, PromptInput, wrap};
use crate::config::user_config::TuiConfig;

/// A prompter over this process's stdin and its terminal.
pub struct Terminal {
    out: Out,
    color: bool,
    styles: Styles,
    /// Rows this prompter has left on screen, wrapped lines counted per row.
    rows: usize,
}

/// What a key or paste did to an open prompt.
enum Step<T> {
    Continue,
    Done(T),
    Cancel,
}

/// The answer to a key at a typed prompt: Enter takes the line, Esc and Ctrl-C
/// leave, and everything else is the line's own editing.
fn edit_line(line: &mut Line, event: Event) -> Step<()> {
    match event {
        Event::Key(key) if key.kind != KeyEventKind::Release => match cancelled_or_enter(key) {
            Some(step) => step,
            None => {
                line.handle_key(key);
                Step::Continue
            }
        },
        Event::Paste(text) => {
            line.paste(&text);
            Step::Continue
        }
        _ => Step::Continue,
    }
}

/// Esc and Ctrl-C cancel, Enter accepts; `None` for any other key.
fn cancelled_or_enter(key: KeyEvent) -> Option<Step<()>> {
    match (key.code, key.modifiers) {
        (KeyCode::Esc, _) | (KeyCode::Char('c'), KeyModifiers::CONTROL) => Some(Step::Cancel),
        (KeyCode::Enter, _) => Some(Step::Done(())),
        _ => None,
    }
}

impl Terminal {
    /// Open the terminal as a prompter. Refuses a stdin that is not a terminal,
    /// or a process with no terminal to draw on: the prompts need raw mode and a
    /// place to redraw.
    pub fn open() -> Result<Self, String> {
        let out = std::io::stdin()
            .is_terminal()
            .then(Out::controlling)
            .flatten()
            .ok_or("this prompt is interactive; run efference in a terminal")?;
        let color = std::env::var_os("NO_COLOR").is_none();
        Ok(Self {
            out,
            color,
            styles: prompt_styles(color)?,
            rows: 0,
        })
    }

    /// Clear everything this prompter has left on screen and put the cursor where
    /// its first line was. Past a screenful the earliest rows have scrolled away
    /// and cannot be reached; everything still visible is then this prompter's,
    /// and the move up stops at the top.
    pub fn erase(&mut self) {
        if self.rows == 0 {
            return;
        }
        let up = u16::try_from(self.rows).unwrap_or(u16::MAX);
        let _ = execute!(
            self.out,
            MoveUp(up),
            MoveToColumn(0),
            Clear(ClearType::FromCursorDown)
        );
        self.rows = 0;
    }

    /// Write one line that stays on screen, counting the rows it takes.
    fn keep(&mut self, line: &str) -> std::io::Result<()> {
        writeln!(self.out, "{line}")?;
        let columns = size().map_or(80, |(columns, _)| columns as usize).max(1);
        self.rows += visible_width(line).div_ceil(columns).max(1);
        Ok(())
    }

    fn width() -> usize {
        size().map_or(80, |(columns, _)| columns as usize).max(20)
    }

    fn paint(&self, text: &str, style: fn(&str) -> String) -> String {
        if self.color {
            style(text)
        } else {
            text.to_string()
        }
    }

    /// The question as the line a cancelled prompt leaves.
    fn question(&self, text: &str) -> String {
        format!(
            "{} {}",
            self.paint("?", |s| s.cyan().bold().to_string()),
            self.paint(text, |s| s.bold().to_string())
        )
    }

    /// The one line an answered prompt leaves behind.
    fn answered(&mut self, question: &str, answer: &str) -> std::io::Result<()> {
        let mark = self.paint("✓", |s| s.green().to_string());
        let answer = self.paint(answer, |s| s.cyan().to_string());
        self.keep(&format!("{mark} {question} {answer}"))
    }

    /// Run one prompt in an inline viewport `height` rows tall: draw `state`,
    /// read an event, and hand it to `step` until it answers or cancels. The
    /// viewport is erased on every way out, so the line the caller then writes
    /// starts where the prompt began. `None` is a cancel.
    fn drive<S, T>(
        &mut self,
        height: impl FnOnce(u16) -> u16,
        state: &mut S,
        render: impl Fn(&S, &mut Buffer, Rect, Styles),
        mut step: impl FnMut(&mut S, Event) -> Step<T>,
    ) -> Result<Option<T>, Cancelled> {
        let styles = self.styles;
        self.out.flush().map_err(io_cancelled)?;
        let out = Out::controlling().ok_or(Cancelled)?;
        let (columns, rows) = size().unwrap_or((80, 24));
        let mut viewport = Inline::open_on(out, height(columns).min(rows)).map_err(io_cancelled)?;
        let outcome = (|| -> std::io::Result<Option<T>> {
            loop {
                viewport.draw(|buf, area| render(state, buf, area, styles))?;
                match step(state, crossterm::event::read()?) {
                    Step::Continue => {}
                    Step::Done(answer) => return Ok(Some(answer)),
                    Step::Cancel => return Ok(None),
                }
            }
        })();
        let closed = viewport.close();
        let outcome = outcome.map_err(io_cancelled)?;
        closed.map_err(io_cancelled)?;
        Ok(outcome)
    }

    /// A typed prompt: the line the person edits, drawn as `mask` when given.
    /// `None` is a cancel.
    fn read_line(
        &mut self,
        question: &str,
        mask: Option<char>,
        placeholder: &str,
    ) -> Result<Option<String>, Cancelled> {
        let mut line = Line::new("");
        let done = self.drive(
            |columns| inline_prompt::height(question, columns, true),
            &mut line,
            |line, buf, area, styles| {
                let frame = PromptFrame {
                    question,
                    input: Some(PromptInput {
                        line,
                        mask,
                        placeholder,
                    }),
                    keys: "enter accepts · esc cancels",
                };
                inline_prompt::render(&frame, buf, area, styles);
            },
            edit_line,
        )?;
        Ok(done.map(|()| line.text()))
    }
}

/// The TUI theme's foregrounds for the prompts — the `[tui]` theme in the user
/// configuration, else the default. A configuration that cannot be read, or a
/// theme that does not exist, falls back to the default: setup is where such a
/// file gets repaired. With `NO_COLOR` set, only emphasis remains.
fn prompt_styles(color: bool) -> Result<Styles, String> {
    if !color {
        return Ok(Styles {
            text: Style::default(),
            title: Style::default(),
            hint: Style::default().add_modifier(Modifier::DIM),
            selected: Style::default().add_modifier(Modifier::BOLD),
        });
    }
    let theme = std::env::var_os("HOME")
        .and_then(|home| TuiConfig::load(Path::new(&home)).ok())
        .and_then(|config| config.theme);
    inline::styles(theme)
        .or_else(|_| inline::styles(None))
        .map_err(|error| error.to_string())
}

/// An I/O failure mid-prompt is treated as the person leaving: there is no
/// terminal left to ask again on.
fn io_cancelled(_: std::io::Error) -> Cancelled {
    Cancelled
}

/// What a select prompt is showing: where the selection is among the choices
/// that can be picked.
struct Menu<'a> {
    choices: &'a [Choice],
    selectable: Vec<usize>,
    at: usize,
}

impl Menu<'_> {
    fn render(&self, question: &str, buf: &mut Buffer, area: Rect, styles: Styles) {
        // A detail is cut at the width left beside the labels rather than
        // dropped, so the start of a long one stays visible.
        let label_width = self
            .choices
            .iter()
            .map(|choice| choice.label.chars().count())
            .max()
            .unwrap_or(0);
        let room = usize::from(area.width).saturating_sub(2 + label_width + 2);
        let rows: Vec<ListRow> = self
            .choices
            .iter()
            .map(|choice| {
                let detail = match (&choice.unavailable, &choice.detail) {
                    (Some(why), _) => format!("({why})"),
                    (None, Some(detail)) => detail.clone(),
                    (None, None) => String::new(),
                };
                let detail = if room >= 8 {
                    fit(&detail, room)
                } else {
                    String::new()
                };
                ListRow {
                    dim: choice.unavailable.is_some(),
                    ..ListRow::new(vec![choice.label.clone(), detail])
                }
            })
            .collect();
        // The list's question is one row; one wider than the terminal is cut.
        let question = fit(question, usize::from(area.width).saturating_sub(2));
        let columns = [
            Column::new(usize::MAX, CellStyle::Primary),
            Column::new(usize::MAX, CellStyle::Dim).unpadded(),
        ];
        let frame = ListFrame {
            question: &question,
            input: None,
            columns: &columns,
            rows: &rows,
            selected: self.selectable[self.at],
            empty: "",
            status: "",
            position_replaces_status: true,
            keys: "↑↓ move · enter picks · esc cancels",
        };
        inline_list::render(&frame, buf, area, styles);
    }

    /// Move the selection for a key, or say what the key meant to the prompt.
    fn step(&mut self, event: &Event) -> Step<usize> {
        let Event::Key(key) = *event else {
            return Step::Continue;
        };
        if key.kind == KeyEventKind::Release {
            return Step::Continue;
        }
        if let Some(step) = cancelled_or_enter(key) {
            return match step {
                Step::Done(()) => Step::Done(self.selectable[self.at]),
                Step::Cancel | Step::Continue => Step::Cancel,
            };
        }
        let plain = key.modifiers.is_empty();
        match key.code {
            // Vim's motion and a choice's number: a menu has no text field for
            // either to be a letter in.
            KeyCode::Char('k') if plain => self.at = self.at.saturating_sub(1),
            KeyCode::Char('j') if plain => {
                self.at = (self.at + 1).min(self.selectable.len() - 1);
            }
            KeyCode::Char(digit) if plain && digit.is_ascii_digit() => {
                let picked = (digit as usize).checked_sub('1' as usize);
                if let Some(at) = picked
                    .and_then(|index| self.selectable.iter().position(|choice| *choice == index))
                {
                    self.at = at;
                }
            }
            _ => {
                move_key(&mut self.at, self.selectable.len(), key);
            }
        }
        Step::Continue
    }
}

impl Prompter for Terminal {
    fn say(&mut self, tone: Tone, text: &str) {
        let width = Self::width().min(88);
        let (mark, style): (&str, fn(&str) -> String) = match tone {
            Tone::Plain => (" ", |s| s.to_string()),
            Tone::Good => ("✓", |s| s.green().to_string()),
            Tone::Note => ("·", |s| s.yellow().to_string()),
            Tone::Bad => ("✗", |s| s.red().to_string()),
        };
        let mut first = true;
        for paragraph in text.split('\n') {
            // A numbered step or an indented line keeps its indent on continuation
            // lines, so a wrapped step reads as one item.
            let hang = hanging_indent(paragraph);
            let body = paragraph.trim_start();
            let lead = " ".repeat(paragraph.len() - body.len());
            for (row, line) in wrap(body, width.saturating_sub(2 + hang))
                .into_iter()
                .enumerate()
            {
                let mark = if first {
                    self.paint(mark, style)
                } else {
                    " ".to_string()
                };
                first = false;
                let indent = if row == 0 {
                    lead.clone()
                } else {
                    " ".repeat(hang)
                };
                let _ = self.keep(&format!("{mark} {indent}{line}"));
            }
        }
        let _ = self.out.flush();
    }

    fn select(&mut self, question: &str, choices: &[Choice]) -> Result<usize, Cancelled> {
        let selectable: Vec<usize> = (0..choices.len())
            .filter(|index| choices[*index].unavailable.is_none())
            .collect();
        if selectable.is_empty() {
            return Err(Cancelled);
        }
        let mut menu = Menu {
            choices,
            selectable,
            at: 0,
        };
        let height = u16::try_from(height_for(choices.len(), false)).unwrap_or(u16::MAX);
        let picked = self.drive(
            |_| height,
            &mut menu,
            |menu, buf, area, styles| menu.render(question, buf, area, styles),
            |menu, event| menu.step(&event),
        )?;
        match picked {
            Some(index) => {
                self.answered(question, &choices[index].label)
                    .map_err(io_cancelled)?;
                Ok(index)
            }
            None => {
                self.keep(&self.question(question)).map_err(io_cancelled)?;
                Err(Cancelled)
            }
        }
    }

    fn text(&mut self, question: &str, default: Option<&str>) -> Result<String, Cancelled> {
        let Some(typed) = self.read_line(question, None, default.unwrap_or(""))? else {
            self.keep(&self.question(question)).map_err(io_cancelled)?;
            return Err(Cancelled);
        };
        let answer = if typed.trim().is_empty() {
            default.unwrap_or("").to_string()
        } else {
            typed
        };
        self.answered(question, &answer).map_err(io_cancelled)?;
        Ok(answer)
    }

    fn secret(&mut self, question: &str) -> Result<String, Cancelled> {
        let Some(typed) = self.read_line(question, Some('•'), "")? else {
            self.keep(&self.question(question)).map_err(io_cancelled)?;
            return Err(Cancelled);
        };
        self.answered(question, "••••••••").map_err(io_cancelled)?;
        Ok(typed)
    }

    fn confirm(&mut self, question: &str, default: bool) -> Result<bool, Cancelled> {
        let keys = if default {
            "y yes · n no · enter yes · esc cancels"
        } else {
            "y yes · n no · enter no · esc cancels"
        };
        let answer = self.drive(
            |columns| inline_prompt::height(question, columns, false),
            &mut (),
            |(), buf, area, styles| {
                let frame = PromptFrame {
                    question,
                    input: None,
                    keys,
                };
                inline_prompt::render(&frame, buf, area, styles);
            },
            |(), event| {
                let Event::Key(key) = event else {
                    return Step::Continue;
                };
                if key.kind == KeyEventKind::Release {
                    return Step::Continue;
                }
                match (cancelled_or_enter(key), key.code, key.modifiers.is_empty()) {
                    (Some(Step::Cancel), ..) => Step::Cancel,
                    (Some(_), ..) => Step::Done(default),
                    (None, KeyCode::Char('y' | 'Y'), _) => Step::Done(true),
                    (None, KeyCode::Char('n' | 'N'), _) => Step::Done(false),
                    _ => Step::Continue,
                }
            },
        )?;
        let Some(answer) = answer else {
            self.keep(&self.question(question)).map_err(io_cancelled)?;
            return Err(Cancelled);
        };
        self.answered(question, if answer { "yes" } else { "no" })
            .map_err(io_cancelled)?;
        Ok(answer)
    }
}

/// The columns `line` occupies on screen: its text without the SGR escapes the
/// prompter paints with.
fn visible_width(line: &str) -> usize {
    let mut plain = String::with_capacity(line.len());
    let mut chars = line.chars();
    while let Some(c) = chars.next() {
        if c == '\x1b' {
            // `ESC [ params final`: skip through the final byte (`@`–`~`).
            if chars.next() == Some('[') {
                for c in chars.by_ref() {
                    if ('@'..='~').contains(&c) {
                        break;
                    }
                }
            }
            continue;
        }
        plain.push(c);
    }
    unicode_width::UnicodeWidthStr::width(plain.as_str())
}

/// How far a paragraph's continuation lines indent: its own leading spaces,
/// plus a leading `1. ` list marker's width.
fn hanging_indent(paragraph: &str) -> usize {
    let lead = paragraph.len() - paragraph.trim_start().len();
    let body = paragraph.trim_start();
    let digits = body.chars().take_while(char::is_ascii_digit).count();
    let marker = if digits > 0 && body[digits..].starts_with(". ") {
        digits + 2
    } else {
        0
    };
    lead + marker
}

#[cfg(test)]
mod test;
