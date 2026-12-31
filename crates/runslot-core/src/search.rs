//! Looks for texts in a file that grows, without keeping the file in memory.

#![forbid(unsafe_code)]

use std::{fs::File, io, os::unix::fs::FileExt, time::Duration};

use crate::clock::Deadline;

const CHUNK: usize = 64 * 1024;
/// How much of what was read last is kept, to notice when the file was written anew.
const MEMORY: usize = 512;

/// Where a text was found.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Match {
    /// Which of the texts.
    pub(crate) text: usize,
    /// The position of its first byte in the file.
    pub(crate) offset: u64,
}

/// Several searches in one pass, with the method of Knuth, Morris and Pratt: it never goes back in
/// the file, so a text that arrives in pieces is found as well.
#[derive(Debug)]
pub(crate) struct Search {
    texts: Vec<Text>,
    /// Everything before this has been read.
    offset: u64,
    /// The last bytes before `offset`.
    last: Vec<u8>,
    chunk: Vec<u8>,
}

impl Search {
    pub(crate) fn new(texts: &[Vec<u8>], offset: u64) -> Self {
        Self {
            texts: texts.iter().map(|text| Text::new(text)).collect(),
            offset,
            last: Vec::new(),
            chunk: vec![0; CHUNK],
        }
    }

    /// Starts over, for another file or for new content.
    pub(crate) fn restart(&mut self) {
        self.offset = 0;
        self.last.clear();
        for text in &mut self.texts {
            text.matched = 0;
        }
    }

    /// Reads what is new, up to the end or the deadline.
    pub(crate) fn scan(&mut self, file: &File, deadline: Deadline) -> io::Result<Option<Match>> {
        if self.was_rewritten(file)? {
            self.restart();
        }
        loop {
            let count = match file.read_at(&mut self.chunk, self.offset) {
                Ok(0) => return Ok(None),
                Ok(count) => count,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(e),
            };
            let chunk = self.chunk.get(..count).unwrap_or_default();
            let ends = self.texts.iter_mut().enumerate();
            let ends = ends.filter_map(|(i, text)| Some((text.feed(chunk)?, i)));
            if let Some((end, text)) = ends.min() {
                let length = self.texts.get(text).map_or(0, |t| t.bytes.len());
                let end = self.offset + end as u64;
                let offset = end.saturating_sub(length as u64);
                return Ok(Some(Match { text, offset }));
            }
            self.offset += count as u64;
            let new = chunk
                .get(count.saturating_sub(MEMORY)..)
                .unwrap_or_default();
            self.last.extend_from_slice(new);
            let excess = self.last.len().saturating_sub(MEMORY);
            self.last.drain(..excess);
            if deadline.left(Duration::MAX).is_none() {
                return Ok(None);
            }
        }
    }

    /// True if the file is shorter than what was read, or has other content there. The second
    /// happens when it is emptied and then quickly filled again.
    fn was_rewritten(&self, file: &File) -> io::Result<bool> {
        if file.metadata()?.len() < self.offset {
            return Ok(true);
        }
        let mut bytes = [0; MEMORY];
        let Some(bytes) = bytes.get_mut(..self.last.len()) else {
            return Ok(false);
        };
        let start = self.offset.saturating_sub(bytes.len() as u64);
        match file.read_exact_at(bytes, start) {
            Ok(()) => Ok(*bytes != *self.last),
            // It got shorter just now.
            Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => Ok(true),
            Err(e) => Err(e),
        }
    }
}

#[derive(Debug)]
struct Text {
    bytes: Vec<u8>,
    /// For each length of a partial match: how much of it is still one if the next byte differs.
    shorter: Vec<usize>,
    matched: usize,
}

impl Text {
    fn new(bytes: &[u8]) -> Self {
        let mut text = Self {
            bytes: bytes.to_vec(),
            shorter: vec![0],
            matched: 0,
        };
        for &byte in bytes.iter().skip(1) {
            text.step(byte);
            text.shorter.push(text.matched);
        }
        text.matched = 0;
        text
    }

    /// Takes one more byte into account.
    fn step(&mut self, byte: u8) {
        while self.bytes.get(self.matched) != Some(&byte) {
            let Some(longest) = self.matched.checked_sub(1) else {
                return;
            };
            self.matched = self.shorter.get(longest).copied().unwrap_or(0);
        }
        self.matched += 1;
    }

    /// Returns the position after the first match in the chunk.
    fn feed(&mut self, chunk: &[u8]) -> Option<usize> {
        for (i, &byte) in chunk.iter().enumerate() {
            self.step(byte);
            if self.matched == self.bytes.len() {
                return Some(i + 1);
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::Scratch;
    use std::{fs, io::Write};

    fn search(texts: &[&str]) -> Search {
        let texts: Vec<_> = texts.iter().map(|t| t.as_bytes().to_vec()).collect();
        Search::new(&texts, 0)
    }

    #[test]
    fn agrees_with_a_simple_search() {
        // Few letters, so that there are many partial matches.
        let mut seed = 7u32;
        let mut letters = |count: usize| {
            let letter = |_| {
                seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12_345);
                if seed & 0x1_0000 == 0 { b'a' } else { b'b' }
            };
            (0..count).map(letter).collect::<Vec<u8>>()
        };
        for round in 0..500 {
            let (text, content) = (letters(1 + round % 7), letters(60));
            let want = content.windows(text.len()).position(|w| w == text);
            let mut search = Text::new(&text);
            // Byte by byte must be the same as all at once.
            let split = content.iter().position(|b| search.feed(&[*b]).is_some());
            assert_eq!(split.map(|end| end + 1 - text.len()), want);
            let whole = Text::new(&text).feed(&content);
            assert_eq!(whole.map(|end| end - text.len()), want);
        }
    }

    #[test]
    fn finds_what_arrives_in_pieces() {
        let scratch = Scratch::new();
        let path = scratch.path().join("log");
        let mut writer = File::create(&path).unwrap();
        let reader = File::open(&path).unwrap();
        let mut search = search(&["DONE", "FAILED"]);
        for (piece, want) in [("compiling DO", None), ("", None), ("NE", Some((0, 10)))] {
            writer.write_all(piece.as_bytes()).unwrap();
            let found = search.scan(&reader, Deadline::never()).unwrap();
            assert_eq!(found.map(|m| (m.text, m.offset)), want);
        }
    }

    #[test]
    fn the_first_one_in_the_file_wins() {
        let scratch = Scratch::new();
        let path = scratch.path().join("log");
        fs::write(&path, "x".repeat(CHUNK - 3) + "FAILED then DONE").unwrap();
        let file = File::open(&path).unwrap();
        let mut search = search(&["DONE", "FAILED"]);
        let found = search.scan(&file, Deadline::never()).unwrap().unwrap();
        assert_eq!((found.text, found.offset), (1, CHUNK as u64 - 3));
    }

    #[test]
    fn notices_new_content_in_an_old_file() {
        let scratch = Scratch::new();
        let path = scratch.path().join("log");
        fs::write(&path, "first run, still going").unwrap();
        let file = File::open(&path).unwrap();
        let mut search = search(&["DONE"]);
        let mut scan = || search.scan(&file, Deadline::never()).unwrap();
        assert_eq!(scan(), None);
        // Longer than before, with the text in the part that was read already.
        fs::write(&path, "DONE already in the second run, which wrote more").unwrap();
        assert_eq!(scan().map(|m| m.offset), Some(0));
        fs::write(&path, "short").unwrap();
        assert_eq!(scan(), None);
    }
}
