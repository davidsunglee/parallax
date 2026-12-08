//! Each writer's output read back by its own reader.

use parallax_yaml_json::{JsonValue, Mapping, parse_json, parse_yaml, to_json, to_yaml};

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

    /// An `i64`, or an integer of up to 40 digits that one rarely holds.
    fn integer(&mut self) -> JsonValue {
        if self.below(2) == 0 {
            return JsonValue::Integer(self.next().cast_signed().into());
        }
        let sign = if self.below(2) == 0 { "-" } else { "" };
        let wide = format!("{sign}{}{:020}", self.next() | 1, self.next());
        parse_json(&wide).unwrap()
    }

    fn value(&mut self, depth: usize) -> JsonValue {
        match self.below(if depth == 0 { 5 } else { 7 }) {
            0 => JsonValue::Null,
            1 => JsonValue::Bool(self.below(2) == 0),
            2 => self.integer(),
            3 => JsonValue::Float(self.float()),
            4 => JsonValue::String(self.text()),
            5 => JsonValue::Sequence((0..self.below(4)).map(|_| self.value(depth - 1)).collect()),
            _ => {
                let entries: Vec<_> = (0..self.below(4))
                    .map(|_| (self.text(), self.value(depth - 1)))
                    .collect();
                Mapping::from_entries(entries).map_or(JsonValue::Null, JsonValue::Mapping)
            }
        }
    }
}

#[test]
fn both_writers_produce_text_their_reader_reads_back_to_the_same_value() {
    let mut generator = Generator(0x9E37_79B9_7F4A_7C15);
    for _ in 0..2000 {
        let value = generator.value(4);
        let yaml = to_yaml(&value);
        assert_eq!(parse_yaml(&yaml).unwrap(), value, "{yaml}");
        let json = to_json(&value).unwrap();
        assert_eq!(parse_json(&json).unwrap(), value, "{json}");
    }
}

#[test]
fn writing_is_deterministic() {
    let value = Generator(7).value(4);
    assert_eq!(to_yaml(&value), to_yaml(&value.clone()));
    assert_eq!(to_json(&value).unwrap(), to_json(&value.clone()).unwrap());
}
