//! Writing to the terminal or a pipe that may be gone.

#![forbid(unsafe_code)]

use std::io::{self, Write};

/// Prints to stdout. A reader that has left, as in `runslot ... | head -1`, changes nothing about
/// the result.
///
/// All of stdout goes through here. Whoever builds a line has to call [`plain`] for what others
/// have named, and this is for whatever somebody forgets: only the ends of lines get through.
pub(crate) fn print(text: &str) {
    let lines = text.split_inclusive('\n').map(|line| {
        let end = if line.ends_with('\n') { "\n" } else { "" };
        plain(line.strip_suffix('\n').unwrap_or(line)) + end
    });
    let text: String = lines.collect();
    let mut stdout = io::stdout().lock();
    let written = stdout.write_all(text.as_bytes());
    let _ = written.and_then(|()| stdout.flush());
}

/// Prints one line to stderr, marked as coming from runslot and not from the command.
pub(crate) fn warn(message: &str) {
    let line = format!("runslot: {}\n", plain(message.trim_end()));
    let _ = io::stderr().lock().write_all(line.as_bytes());
}

/// Prints one line to stderr as it is.
pub(crate) fn print_to_stderr(line: &str) {
    let _ = io::stderr().lock().write_all(line.as_bytes());
}

/// Without characters that a terminal acts on, or that make text look like other text. Names of
/// folders and programs may contain anything.
pub(crate) fn plain(text: &str) -> String {
    let replace = |c: char| if is_harmful(c) { '?' } else { c };
    text.chars().map(replace).collect()
}

/// Control characters (C0, DEL and C1), whatever changes the direction of text or ends a line, and
/// all that Unicode wants to be invisible (`Default_Ignorable_Code_Point`).
fn is_harmful(c: char) -> bool {
    c.is_control()
        || matches!(c,
            '\u{ad}' | '\u{34f}' | '\u{61c}' | '\u{115f}' | '\u{1160}' | '\u{17b4}' | '\u{17b5}'
            | '\u{180b}'..='\u{180f}'
            // Zero width, and the marks for the direction.
            | '\u{200b}'..='\u{200f}'
            // The ends of lines and paragraphs, then the direction again.
            | '\u{2028}'..='\u{202e}'
            | '\u{2060}'..='\u{206f}'
            | '\u{3164}' | '\u{fe00}'..='\u{fe0f}' | '\u{feff}' | '\u{ffa0}'
            | '\u{fff0}'..='\u{fffb}'
            | '\u{1bca0}'..='\u{1bca3}' | '\u{1d173}'..='\u{1d17a}'
            // A copy of ASCII that nobody can see.
            | '\u{e0000}'..='\u{e0fff}')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nothing_acts_on_the_terminal() {
        assert_eq!(plain("a\u{1b}[31mb\u{202e}c\n é"), "a?[31mb?c? é");
        let ranges = [
            ('\0', '\u{1f}'),
            ('\u{7f}', '\u{9f}'),
            ('\u{61c}', '\u{61c}'),
            ('\u{200b}', '\u{200f}'),
            ('\u{2028}', '\u{202e}'),
            ('\u{2060}', '\u{206f}'),
            ('\u{feff}', '\u{feff}'),
            ('\u{e0000}', '\u{e007f}'),
        ];
        for c in ranges.into_iter().flat_map(|(first, last)| first..=last) {
            assert_eq!(plain(&c.to_string()), "?", "{c:?}");
        }
    }

    #[test]
    fn what_people_write_stays() {
        let text = "/Users/dev/Größe (1)/日本語/עברית/العربية/हिन्दी/~x_y-z,\"'\\🎉";
        assert_eq!(plain(text), text);
    }
}
