//! The inline viewport the pre-TUI prompts draw in (docs/tui.md).
//!
//! Below the shell prompt rather than in the alternate screen, because the
//! prompts run *before* a session exists: there is no transcript for a modal to
//! sit over, and an inline viewport leaves the shell as it found it. The
//! viewport's height is fixed at creation (ratatui reads a resize as the
//! *terminal's* size for `Viewport::Inline`), so a prompt sizes itself to its
//! tallest page before opening. Two prompts in a row each open and close their
//! own; closing erases from the viewport's origin down, so the next one starts
//! where the last one began.
//!
//! [`Inline`] holds raw mode, bracketed paste, the terminal, and the cursor
//! restoration that has to happen however the prompt ends. [`styles`] is the
//! TUI theme's foregrounds, the one palette every prompt draws with. [`Out`] is
//! where a prompt draws: stdout, or the controlling terminal when stdout is a
//! pipe, which is how `efference setup` runs under `op run` (docs/operating.md).

pub use crate::clients::tui::session_form::render::Styles;
use crate::clients::tui::{render_context::RenderContext, theme::InteractiveTheme};
use crossterm::{
    cursor::{MoveTo, MoveToColumn, Show},
    event::{DisableBracketedPaste, EnableBracketedPaste},
    execute,
    style::Print,
    terminal::{Clear, ClearType, disable_raw_mode, enable_raw_mode},
};
use ratatui::{Terminal, TerminalOptions, backend::CrosstermBackend, buffer::Buffer, layout::Rect};
use std::fs::File;
use std::io::{self, IsTerminal, Write, stdout};

/// Whether stdin and stdout are a terminal an inline prompt can draw in.
pub fn interactive() -> bool {
    io::stdin().is_terminal() && stdout().is_terminal()
}

/// [`interactive`] as an error, for prompts with no non-interactive fallback.
pub fn require_terminal() -> io::Result<()> {
    match interactive() {
        true => Ok(()),
        false => Err(io::Error::other("the prompt needs an interactive terminal")),
    }
}

/// How many lines the terminal has, for bounding a viewport's height.
pub fn terminal_rows() -> u16 {
    crossterm::terminal::size().map_or(24, |(_, rows)| rows)
}

/// The TUI theme `theme` names (or the default), as the prompts' styles.
pub fn styles(theme: Option<String>) -> anyhow::Result<Styles> {
    let context =
        RenderContext::new().with_theme_name(&crate::clients::tui::run::resolve_theme(theme)?)?;
    Ok(Styles::from(&InteractiveTheme::from_render_context(
        &context,
    )))
}

/// Where a prompt draws.
pub enum Out {
    Stdout(io::Stdout),
    /// The controlling terminal, opened because stdout is not one.
    Tty(File),
}

impl Out {
    /// Stdout when it is a terminal, else the controlling terminal; `None` for a
    /// process with no terminal to draw on.
    pub fn controlling() -> Option<Self> {
        if stdout().is_terminal() {
            return Some(Self::Stdout(stdout()));
        }
        let tty = std::fs::OpenOptions::new()
            .write(true)
            .open("/dev/tty")
            .ok()?;
        Some(Self::Tty(tty))
    }
}

impl Write for Out {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        match self {
            Self::Stdout(out) => out.write(buf),
            Self::Tty(out) => out.write(buf),
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        match self {
            Self::Stdout(out) => out.flush(),
            Self::Tty(out) => out.flush(),
        }
    }
}

/// Raw mode, the inline terminal, and the cursor restoration.
pub struct Inline {
    terminal: Terminal<CrosstermBackend<Out>>,
    origin: ratatui::layout::Position,
    /// Whether the viewport was placed by hand (see [`Inline::open_on`]) and so
    /// has to be erased down from its origin by hand.
    placed: bool,
    _raw: Raw,
}

impl Inline {
    /// Take over the terminal with a viewport `height` lines tall.
    pub fn open(height: u16) -> io::Result<Self> {
        Self::open_on(Out::Stdout(stdout()), height)
    }

    /// Take over the terminal drawn on `out`, with a viewport `height` lines tall.
    ///
    /// ratatui reads the cursor position with a request written to stdout,
    /// which is the wrong place when `out` is the controlling terminal behind a
    /// piped stdout. For that case this writes the request to `out`
    /// ([`cursor_report`](crate::platform::cursor_report)), scrolls the room the
    /// viewport needs below the cursor, and gives ratatui the rectangle.
    pub fn open_on(mut out: Out, height: u16) -> io::Result<Self> {
        let _raw = Raw::enter(&mut out)?;
        let (viewport, placed) = match out {
            Out::Stdout(_) => (ratatui::Viewport::Inline(height), false),
            Out::Tty(_) => (
                ratatui::Viewport::Fixed(place_below_cursor(&mut out, height)?),
                true,
            ),
        };
        let terminal =
            Terminal::with_options(CrosstermBackend::new(out), TerminalOptions { viewport })?;
        Ok(Self {
            terminal,
            origin: ratatui::layout::Position::ORIGIN,
            placed,
            _raw,
        })
    }

    pub fn draw(&mut self, render: impl FnOnce(&mut Buffer, Rect)) -> io::Result<()> {
        self.terminal.draw(|frame| {
            let area = frame.area();
            self.origin = area.as_position();
            render(frame.buffer_mut(), area);
        })?;
        Ok(())
    }

    /// Inline clear erases only from the viewport's origin down, not scrollback,
    /// so the prompt leaves the shell exactly as it found it.
    pub fn close(mut self) -> io::Result<()> {
        self.terminal.clear()?;
        self.terminal.set_cursor_position(self.origin)?;
        if self.placed {
            // A fixed viewport clears only its own rectangle; the room made
            // below it is blank already, but the erase is the same one an inline
            // viewport does.
            execute!(
                self.terminal.backend_mut(),
                Clear(ClearType::FromCursorDown)
            )?;
        }
        Ok(())
    }
}

/// The rectangle for a viewport `height` lines tall that starts on the cursor's
/// row and spans the terminal's width, after scrolling to make the room below.
fn place_below_cursor(out: &mut Out, height: u16) -> io::Result<Rect> {
    let (width, rows) = crossterm::terminal::size()?;
    let height = height.min(rows);
    let (_, row) = crate::platform::cursor_report::query(out)?;
    let below = height.saturating_sub(1);
    // Terminals scroll when the newlines run past the last row, which moves the
    // viewport's top up by as many rows as did not fit.
    let available = rows.saturating_sub(row).saturating_sub(1);
    let top = row.saturating_sub(below.saturating_sub(available));
    execute!(out, MoveToColumn(0), Print("\n".repeat(usize::from(below))))?;
    execute!(out, MoveTo(0, top))?;
    Ok(Rect::new(0, top, width, height))
}

impl From<&InteractiveTheme> for Styles {
    fn from(theme: &InteractiveTheme) -> Self {
        // Foregrounds and modifiers only. The theme's styles are built for the
        // full-screen TUI, where each carries its surface's background (the
        // status bar, the breadcrumb band); lent to a prompt they painted a band
        // under every gutter, a darker box under each source label, and a filled
        // blank status row. A prompt's surface is whatever it is drawn on — the
        // terminal's own background inline, the modal's block embedded.
        let fg_only = |style: ratatui::style::Style| ratatui::style::Style { bg: None, ..style };
        Self {
            text: ratatui::style::Style::default(),
            title: fg_only(theme.help_title_style),
            hint: fg_only(theme.status_hint_style),
            // The accent, as the selected row: the breadcrumb's own foreground
            // was chosen against the breadcrumb band, and without that band it
            // need not contrast with the terminal's background.
            selected: ratatui::style::Style {
                fg: theme.help_title_style.fg,
                ..Default::default()
            },
        }
    }
}

struct Raw;
impl Raw {
    fn enter(out: &mut Out) -> io::Result<Self> {
        enable_raw_mode()?;
        let guard = Self;
        execute!(out, EnableBracketedPaste)?;
        Ok(guard)
    }
}
impl Drop for Raw {
    fn drop(&mut self) {
        if let Some(mut out) = Out::controlling() {
            let _ = execute!(out, DisableBracketedPaste, Show, MoveToColumn(0));
        }
        let _ = disable_raw_mode();
    }
}
