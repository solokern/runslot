//! Writing to the terminal or a pipe that may be gone.

#![forbid(unsafe_code)]

use std::io::{self, Write};

/// Prints to stdout. A reader that has left, as in `runslot ... | head -1`, changes nothing about
/// the result.
pub(crate) fn print(text: &str) {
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
    let is_harmless = |c: char| {
        !c.is_control()
            && !matches!(c, '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
    };
    let replace = |c: char| if is_harmless(c) { c } else { '?' };
    text.chars().map(replace).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nothing_acts_on_the_terminal() {
        assert_eq!(plain("a\u{1b}[31mb\u{202e}c\n é"), "a?[31mb?c? é");
    }
}
