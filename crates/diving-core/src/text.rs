//! Text that comes from agents or from the screen, made safe to show the
//! user: in dialogs, on the activity pill, in the tray.

/// Whether `c` changes the direction of the text around it, which could
/// reorder what the user reads.
pub fn is_bidi_control(c: char) -> bool {
    matches!(c, '\u{200e}' | '\u{200f}' | '\u{061c}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
}

/// `s` on one line: control and direction-changing characters become
/// spaces (they could fake a second line or reorder the text), runs of
/// white space (line and paragraph separators included) become one space,
/// and the ends are trimmed.
pub fn one_line(s: &str) -> String {
    let cleaned: String = s
        .chars()
        .map(|c| {
            if c.is_control() || is_bidi_control(c) {
                ' '
            } else {
                c
            }
        })
        .collect();
    cleaned.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// [`one_line`], cut to at most `max` characters with an ellipsis.
pub fn one_line_cut(s: &str, max: usize) -> String {
    let line = one_line(s);
    if line.chars().count() <= max {
        return line;
    }
    let mut cut: String = line.chars().take(max.saturating_sub(1)).collect();
    cut.truncate(cut.trim_end().len());
    cut.push('…');
    cut
}

/// `s` with its lines kept, for a terminal or a report: line breaks
/// (`\r\n`, `\r`, and the Unicode line and paragraph separators) become
/// `\n`, tabs stay, and every other control or direction-changing
/// character becomes a space (escape sequences could recolor, move or hide
/// what the user reads). Trailing white space is trimmed.
pub fn printable(s: &str) -> String {
    let unified = s.replace("\r\n", "\n");
    let cleaned: String = unified
        .chars()
        .map(|c| match c {
            '\n' | '\t' => c,
            '\r' | '\u{2028}' | '\u{2029}' | '\u{85}' => '\n',
            c if c.is_control() || is_bidi_control(c) => ' ',
            c => c,
        })
        .collect();
    cleaned.trim_end().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn printable_keeps_lines_and_drops_escapes() {
        assert_eq!(
            printable("one\r\ntwo\rthree\u{2028}four"),
            "one\ntwo\nthree\nfour"
        );
        assert_eq!(printable("a\tb\u{1b}[2J\u{202e}c\u{0}  \n\n"), "a\tb [2J c");
        assert_eq!(printable(""), "");
    }

    #[test]
    fn one_line_removes_what_could_fake_or_reorder_text() {
        assert_eq!(one_line("  Agent\r\nA\u{2028}B\tC  "), "Agent A B C");
        assert_eq!(one_line("abc\u{202e}fed"), "abc fed");
        assert_eq!(one_line("\u{2066}x\u{2069}\u{200f}"), "x");
        assert_eq!(one_line("\u{0}\u{1b}[31m"), "[31m");
        assert_eq!(one_line(""), "");
    }

    #[test]
    fn one_line_cut_ends_with_an_ellipsis_only_when_cut() {
        assert_eq!(one_line_cut("short", 10), "short");
        assert_eq!(one_line_cut("exactly 10", 10), "exactly 10");
        assert_eq!(one_line_cut("one two three", 9), "one two…");
        assert_eq!(one_line_cut("ab", 1), "…");
        assert_eq!(one_line_cut("😀😀😀", 2), "😀…");
        assert!(one_line_cut(&"x".repeat(500), 120).chars().count() == 120);
    }
}
