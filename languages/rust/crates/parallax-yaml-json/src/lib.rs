//! The YAML and JSON reader and writer shared by the crates that read
//! documents. Both formats decode to one [`Document`] tree.

mod core_schema;
mod document;
mod error;
mod read_json;
mod read_yaml;
mod write_json;
mod write_yaml;

pub use document::{Document, Mapping, RepeatedKey};
pub use error::{Format, SyntaxError};
pub use read_json::parse_json;
pub use read_yaml::parse_yaml;
pub use write_json::{JsonWriteError, to_json};
pub use write_yaml::to_yaml;

#[cfg(test)]
mod round_trip {
    use super::*;

    const TRICKY: [&str; 24] = [
        "",
        " ",
        "~",
        "null",
        "yes",
        "No",
        "0o17",
        "0x1F",
        "123",
        "-1",
        "1.5",
        ".inf",
        "1:30",
        "2024-01-01",
        "a: b",
        "a #b",
        "- x",
        "\"",
        "'",
        "\\",
        "line\nbreak",
        "nel\u{85}",
        "numeric(12,2)",
        "Ünïcödé",
    ];
    const ALPHABET: &[char] = &[
        'a', 'Z', '0', '9', ' ', ':', '#', '-', '.', ',', '[', '{', '"', '\'', '\\', '\n', '\t',
        '\u{0}', '\u{85}', '\u{2028}', '\u{FEFF}', 'é', '💡',
    ];

    struct Generator(u64);

    impl Generator {
        fn next(&mut self) -> u64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            self.0
        }

        fn below(&mut self, bound: u64) -> usize {
            usize::try_from(self.next() % bound).unwrap()
        }

        fn text(&mut self) -> String {
            if self.below(2) == 0 {
                return TRICKY[self.below(TRICKY.len() as u64)].to_owned();
            }
            (0..self.below(6))
                .map(|_| ALPHABET[self.below(ALPHABET.len() as u64)])
                .collect()
        }

        fn float(&mut self) -> f64 {
            let value = f64::from_bits(self.next());
            if value.is_finite() { value } else { 0.5 }
        }

        fn document(&mut self, depth: usize) -> Document {
            match self.below(if depth == 0 { 5 } else { 7 }) {
                0 => Document::Null,
                1 => Document::Bool(self.below(2) == 0),
                2 => Document::Integer(self.next().cast_signed()),
                3 => Document::Float(self.float()),
                4 => Document::String(self.text()),
                5 => Document::Sequence(
                    (0..self.below(4))
                        .map(|_| self.document(depth - 1))
                        .collect(),
                ),
                _ => {
                    let entries: Vec<_> = (0..self.below(4))
                        .map(|_| (self.text(), self.document(depth - 1)))
                        .collect();
                    Mapping::from_entries(entries).map_or(Document::Null, Document::Mapping)
                }
            }
        }
    }

    #[test]
    fn both_writers_produce_text_their_reader_reads_back_to_the_same_document() {
        let mut generator = Generator(0x9E37_79B9_7F4A_7C15);
        for _ in 0..2000 {
            let document = generator.document(4);
            let yaml = to_yaml(&document);
            assert_eq!(parse_yaml(&yaml).unwrap(), document, "{yaml}");
            let json = to_json(&document).unwrap();
            assert_eq!(parse_json(&json).unwrap(), document, "{json}");
        }
    }

    #[test]
    fn writing_is_deterministic() {
        let document = Generator(7).document(4);
        assert_eq!(to_yaml(&document), to_yaml(&document.clone()));
        assert_eq!(
            to_json(&document).unwrap(),
            to_json(&document.clone()).unwrap()
        );
    }
}
