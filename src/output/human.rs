//! Shared policy and formatting primitives for human terminal output.

use gilt::console::Console;
use gilt::sparkline::Sparkline;
use gilt::style::Style;
use gilt::table::Table;
use gilt::text::Text;
use std::io::{self, IsTerminal};
use std::sync::OnceLock;
use terminal_size::{terminal_size_of, Width};

const DEFAULT_WIDTH: usize = 80;
const MAX_WIDTH: usize = 240;

#[derive(Clone, Copy, Default)]
struct Presentation {
    rich_stdout: bool,
    rich_stderr: bool,
    color: bool,
}

static PRESENTATION: OnceLock<Presentation> = OnceLock::new();

pub(crate) fn initialize(force_plain: bool) {
    let presentation = presentation(
        force_plain,
        io::stdout().is_terminal(),
        io::stderr().is_terminal(),
        std::env::var("TERM").ok().as_deref(),
        std::env::var_os("NO_COLOR").is_some_and(|value| !value.is_empty()),
    );
    let _ = PRESENTATION.set(presentation);
}

fn presentation(
    force_plain: bool,
    stdout_is_terminal: bool,
    stderr_is_terminal: bool,
    term: Option<&str>,
    no_color: bool,
) -> Presentation {
    let rich = !force_plain && term != Some("dumb");
    Presentation {
        rich_stdout: rich && stdout_is_terminal,
        rich_stderr: rich && stdout_is_terminal && stderr_is_terminal,
        color: rich && !no_color,
    }
}

fn current() -> Presentation {
    PRESENTATION.get().copied().unwrap_or_default()
}

pub(crate) fn enabled() -> bool {
    current().rich_stdout
}

pub(crate) fn enabled_stderr() -> bool {
    current().rich_stderr
}

pub(crate) fn color_enabled() -> bool {
    enabled() && current().color
}

pub(crate) fn width() -> usize {
    terminal_size_of(io::stdout())
        .map(|(Width(width), _)| usize::from(width))
        .filter(|&width| width > 0)
        .unwrap_or(DEFAULT_WIDTH)
        .min(MAX_WIDTH)
}

/// Keep data in one terminal line and prevent terminal or bidi control injection.
pub(crate) fn sanitize(value: &str) -> String {
    value
        .chars()
        .filter_map(|ch| match ch {
            '\t' | '\r' | '\n' | '\u{2028}' | '\u{2029}' => Some(' '),
            '\u{061c}'
            | '\u{200e}'
            | '\u{200f}'
            | '\u{202a}'..='\u{202e}'
            | '\u{2066}'..='\u{2069}' => None,
            ch if ch.is_control() => None,
            ch => Some(ch),
        })
        .collect()
}

pub(crate) fn table(headers: &[&str], rows: &[Vec<String>]) -> String {
    render_table(headers, rows, width(), color_enabled())
}

fn render_table(headers: &[&str], rows: &[Vec<String>], width: usize, color: bool) -> String {
    let headers: Vec<_> = headers.iter().map(|header| sanitize(header)).collect();
    let headers: Vec<_> = headers.iter().map(String::as_str).collect();
    let mut table = Table::new(&headers)
        .with_box_chars(None)
        .with_header_style("bold cyan")
        .with_padding((0, 1, 0, 1));
    for row in rows {
        let cells: Vec<_> = row
            .iter()
            .map(|value| Text::new(&sanitize(value), Style::null()))
            .collect();
        table.add_row_text(&cells);
    }
    let mut console = Console::builder()
        .width(width)
        .force_terminal(color)
        .color_system("standard")
        .no_color(!color)
        .markup(false)
        .highlight(false)
        .build();
    console.begin_capture();
    console.print(&table);
    console.end_capture().trim_end_matches('\n').to_owned()
}

/// An unstyled inline meter with a visible remainder even under NO_COLOR.
pub(crate) fn bar(value: f64, scale_max: f64, width: usize) -> String {
    if !value.is_finite() || !scale_max.is_finite() || scale_max <= 0.0 {
        return String::new();
    }
    let width = width.min(MAX_WIDTH);
    let filled = ((value / scale_max).clamp(0.0, 1.0) * width as f64).round() as usize;
    format!("{}{}", "█".repeat(filled), "░".repeat(width - filled))
}

/// Scale all windows identically and preserve missing samples as gaps.
pub(crate) fn sparkline(values: &[Option<u64>], maximum: u64) -> String {
    let data: Vec<f64> = values
        .iter()
        .map(|value| value.unwrap_or_default() as f64)
        .collect();
    Sparkline::new(&data)
        .with_min(0.0)
        .with_max(maximum.max(1) as f64)
        .to_string()
        .chars()
        .zip(values)
        .map(|(bar, value)| if value.is_some() { bar } else { ' ' })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rich_output_follows_the_owning_stream_and_makes_color_optional() {
        let mode = presentation(false, true, false, Some("xterm"), true);
        assert!(mode.rich_stdout);
        assert!(!mode.rich_stderr);
        assert!(!mode.color);
        let mode = presentation(false, false, true, Some("xterm"), false);
        assert!(!mode.rich_stdout);
        assert!(!mode.rich_stderr);
        assert!(presentation(false, true, true, Some("xterm"), false).rich_stderr);
        assert!(!presentation(false, true, true, Some("dumb"), false).rich_stdout);
        assert!(!presentation(true, true, true, Some("xterm"), false).rich_stderr);
    }

    #[test]
    fn table_preserves_literal_markup_and_removes_terminal_controls() {
        let rows = vec![vec!["[bold]name[/bold]\x1b[2J\u{202e}\n42".into()]];
        let rendered = render_table(&["MODEL"], &rows, 80, false);
        assert!(rendered.contains("[bold]name[/bold]"));
        assert!(!rendered.contains('\x1b'));
        assert!(!rendered.contains('\u{202e}'));
        assert_eq!(rendered.lines().count(), 2);
    }

    #[test]
    fn charts_preserve_scale_and_distinguish_gaps_from_zero() {
        assert_eq!(bar(1.0, 4.0, 4), "█░░░");
        assert_eq!(bar(2.0, 1.0, 2), "██");
        assert_eq!(bar(2.0, 0.0, 2), "");
        assert_eq!(sparkline(&[Some(0), None, Some(4), Some(8)], 8), "▁ ▅█");
    }
}
