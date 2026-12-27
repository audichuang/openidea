//! Text statistics: chars, lines, words and token estimates.
//!
//! Port of `payloadStats` / `estimateTokens` from ClipCodeVSCode `src/copy.ts`.
//! One linear pass with O(1) extra memory, computed over the whole payload.

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct PayloadStats {
    /// UTF-16 code units, like JS/Kotlin `String.length`.
    pub chars: usize,
    /// Newline count + 1, or 0 for empty text. A lone `\r` is not a break.
    pub lines: usize,
    /// Maximal runs of non-separators, split on ASCII whitespace only.
    pub words: usize,
    /// `words` plus occurrences of `;,(){}[]`.
    pub tokens: usize,
}

/// UTF-16 code units of `text`, counted on its bytes (much faster than `encode_utf16` on a large
/// payload): one per character, two when it is spelled in four bytes.
pub fn utf16_len(text: &str) -> usize {
    text.as_bytes().iter().map(|&b| usize::from(b & 0xC0 != 0x80) + usize::from(b >= 0xF0)).sum()
}

pub fn payload_stats(text: &str) -> PayloadStats {
    let bytes = text.as_bytes();
    let (mut chars, mut newlines, mut words, mut punctuation) = (0, 0, 0, 0);
    let mut in_word = false;
    // Byte counts in short blocks, without a branch, so the compiler can count many bytes at once.
    for block in bytes.chunks(255) {
        let (mut c, mut n, mut w, mut p) = (0u8, 0u8, 0u8, 0u8);
        let mut wide = 0u8;
        // Byte scan is exact: every byte of a multi-byte UTF-8 char is >= 0x80, so it
        // never matches a separator or punctuation and only ever extends a word.
        // Space plus 0x09-0x0D (\t \n \x0B \f \r); u8::is_ascii_whitespace lacks \x0B.
        let word = |b: u8| (b != b' ') & (b.wrapping_sub(0x09) > 4);
        w += u8::from(word(block[0]) & !in_word);
        for pair in block.windows(2) {
            w += u8::from(word(pair[1]) & !word(pair[0]));
        }
        for &b in block {
            // UTF-16 code units: one per character, two when it is spelled in four bytes.
            c += u8::from(b & 0xC0 != 0x80);
            wide += u8::from(b >= 0xF0);
            n += u8::from(b == b'\n');
            p += u8::from(
                (b == b';')
                    | (b == b',')
                    | (b == b'(')
                    | (b == b')')
                    | (b == b'{')
                    | (b == b'}')
                    | (b == b'[')
                    | (b == b']'),
            );
        }
        in_word = word(block[block.len() - 1]);
        chars += usize::from(c) + usize::from(wide);
        newlines += usize::from(n);
        words += usize::from(w);
        punctuation += usize::from(p);
    }
    PayloadStats { chars, lines: if text.is_empty() { 0 } else { newlines + 1 }, words, tokens: words + punctuation }
}

/// The `tokens` field alone; the name the contract fixture uses.
pub fn estimate_tokens(text: &str) -> usize {
    payload_stats(text).tokens
}

// Ported from ClipCodeVSCode test/estimateTokens.test.ts.
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_string_has_no_tokens() {
        assert_eq!(estimate_tokens(""), 0);
        assert_eq!(estimate_tokens("   \n  "), 0);
    }

    #[test]
    fn counts_whitespace_separated_words() {
        assert_eq!(estimate_tokens("hello world"), 2);
    }

    #[test]
    fn splits_on_ascii_whitespace_only() {
        assert_eq!(estimate_tokens("\u{4E2D}\u{3000}\u{6587}"), 1); // ideographic space
        assert_eq!(estimate_tokens("a\u{00A0}b"), 1); // NBSP
        assert_eq!(estimate_tokens("a b"), 2);
        assert_eq!(estimate_tokens("a\x0Bb"), 2); // vertical tab is a separator
    }

    #[test]
    fn adds_structural_punctuation_to_word_count() {
        assert_eq!(estimate_tokens("foo(bar);"), 4);
        assert_eq!(estimate_tokens("a, b, c"), 5);
    }

    #[test]
    fn counts_chars_as_utf16_code_units() {
        assert_eq!(payload_stats("abc").chars, 3);
        assert_eq!(payload_stats("\u{4E2D}\u{6587}").chars, 2);
        assert_eq!(payload_stats("\u{1F44D}").chars, 2); // astral char = 2 units
        let all: String = (0..=0x10FFFF).step_by(7).filter_map(char::from_u32).collect();
        assert_eq!(utf16_len(&all), all.encode_utf16().count());
    }

    #[test]
    fn counts_lines_as_newlines_plus_one() {
        assert_eq!(payload_stats("").lines, 0);
        assert_eq!(payload_stats("one line").lines, 1);
        assert_eq!(payload_stats("a\nb").lines, 2);
        assert_eq!(payload_stats("a\nb\n").lines, 3);
        assert_eq!(payload_stats("a\r\nb\rc").lines, 2);
    }

    /// Against a plain character-by-character count, at every length around the blocks it is counted in.
    #[test]
    fn counts_the_same_as_a_plain_scan() {
        let pieces = ["a", " ", "\t", "\n", "\x0B", "(", "x;y", "é", "中", "👍", "\r\n", "}", "\u{A0}"];
        let mut seed = 1u32;
        let mut text = String::new();
        for _ in 0..3000 {
            seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12_345);
            text.push_str(pieces[(seed >> 16) as usize % pieces.len()]);
            let words = text.split([' ', '\t', '\n', '\x0B', '\x0C', '\r']).filter(|w| !w.is_empty()).count();
            let plain = PayloadStats {
                chars: text.encode_utf16().count(),
                lines: text.matches('\n').count() + 1,
                words,
                tokens: words + text.matches([';', ',', '(', ')', '{', '}', '[', ']']).count(),
            };
            assert_eq!(payload_stats(&text), plain);
        }
    }

    #[test]
    fn words_is_tokens_without_punctuation_bonus() {
        assert_eq!(payload_stats("foo(bar);").words, 1);
        assert_eq!(payload_stats("foo(bar);").tokens, 4);
        assert_eq!(payload_stats("a, b, c").words, 3);
    }
}
