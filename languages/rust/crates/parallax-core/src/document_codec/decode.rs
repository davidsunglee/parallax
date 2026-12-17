//! Text to values: a stored document's JSON text read once, guided by its
//! shape, into each field's value, the keys no field declares delimited and
//! kept as text, and every finding of a document that contradicts its
//! shape collected in the same pass.

use std::borrow::Cow;
use std::collections::BTreeMap;

use super::{Finding, FindingKind, PathStep, Rejected};
use crate::model::{DocumentShape, FieldForm, FieldShape};
use crate::neutral_type::NeutralType;
use crate::value::{Document, FieldValue, UndeclaredKeys, Value};
use crate::wire::{Literal, LiteralNumber, same_number, write_float};

/// The value a field holding `text`, its JSON text or none for no value,
/// holds as `shape` reads it, or every finding of a stored value that
/// contradicts the shape, each at its path below the field.
pub(super) fn field(shape: &FieldShape, text: Option<&str>) -> Result<FieldValue, Vec<Finding>> {
    let mut decoder = Decoder {
        findings: Vec::new(),
        path: Vec::new(),
    };
    let value = match text {
        None => decoder.absent(shape),
        Some(text) => {
            let mut scanner = Scanner::new(text);
            let value = decoder.present(shape, &mut scanner);
            scanner.skip_whitespace();
            if scanner.at < scanner.bytes.len() {
                decoder.finding(FindingKind::LeafUndecodable, Rejected::Json(text.into()));
            }
            value
        }
    };
    if decoder.findings.is_empty() {
        Ok(value)
    } else {
        Err(decoder.findings)
    }
}

/// The fields' values the JSON text of an entity's shared document holds
/// as `shape` reads it, each finding at its path from the document's root,
/// which starts at a field's name; none where the text holds no object.
pub(super) fn shared(shape: &DocumentShape, text: &str) -> Option<Result<Document, Vec<Finding>>> {
    let mut decoder = Decoder {
        findings: Vec::new(),
        path: Vec::new(),
    };
    let mut scanner = Scanner::new(text);
    scanner.skip_whitespace();
    if scanner.peek() != Some(b'{') {
        return None;
    }
    let document = decoder.document(shape, &mut scanner).ok()?;
    scanner.skip_whitespace();
    let complete = scanner.at == scanner.bytes.len();
    let outcome = if decoder.findings.is_empty() {
        Ok(document)
    } else {
        Err(decoder.findings)
    };
    complete.then_some(outcome)
}

/// The text of the value the object `text` holds under each of `shape`'s
/// fields' names, in the shape's field order, read in one pass: a field's
/// last where the object repeats its key, none where it holds none. None
/// where `text` is no object.
pub(super) fn members<'t>(shape: &DocumentShape, text: &'t str) -> Option<Box<[Option<&'t str>]>> {
    let fields = shape.fields();
    let mut found = vec![None; fields.len()];
    let mut scanner = Scanner::new(text);
    let walked = scanner.members(|name, scanner| {
        let value = scanner.skip_value();
        if let Some(index) = fields.iter().position(|field| field.name() == name) {
            found[index] = Some(value);
        }
    });
    walked.ok().map(|()| found.into())
}

/// One decoding's findings, and the path of the position it reads, each
/// field by the name its shape holds.
struct Decoder<'s> {
    findings: Vec<Finding>,
    path: Vec<Step<'s>>,
}

#[derive(Clone, Copy)]
enum Step<'s> {
    Field(&'s str),
    Index(usize),
}

impl<'s> Decoder<'s> {
    fn finding(&mut self, kind: FindingKind, rejected: Rejected) {
        let path = self
            .path
            .iter()
            .map(|step| match *step {
                Step::Field(name) => PathStep::Field(name.into()),
                Step::Index(index) => PathStep::Index(index),
            })
            .collect();
        self.findings.push(Finding {
            kind,
            path,
            rejected,
        });
    }

    /// The finding `kind` of the stored value that starts at `start`,
    /// which the scanner passes over.
    fn rejecting(&mut self, kind: FindingKind, start: usize, scanner: &mut Scanner<'_>) {
        scanner.at = start;
        let rejected = scanner.skip_value();
        self.finding(kind, Rejected::Json(rejected.into()));
    }

    /// What a field with no key, or no value, holds: none, or an empty
    /// collection; a required single field's absence is a finding.
    fn absent(&mut self, shape: &'s FieldShape) -> FieldValue {
        self.missing(shape, FindingKind::RequiredMemberAbsent, Rejected::Missing)
    }

    fn missing(
        &mut self,
        shape: &'s FieldShape,
        kind: FindingKind,
        rejected: Rejected,
    ) -> FieldValue {
        match shape.form() {
            FieldForm::Scalars(_) => FieldValue::Scalars(Box::new([])),
            FieldForm::Documents(_) => FieldValue::Documents(Box::new([])),
            FieldForm::Scalar(_) | FieldForm::Document(_) => {
                if !shape.nullable() {
                    self.finding(kind, rejected);
                }
                match shape.form() {
                    FieldForm::Scalar(_) => FieldValue::Scalar(Value::Null),
                    _ => FieldValue::Document(None),
                }
            }
        }
    }

    /// The value of the field `shape` describes, whose stored value starts
    /// at the scanner.
    fn present(&mut self, shape: &'s FieldShape, scanner: &mut Scanner<'_>) -> FieldValue {
        scanner.skip_whitespace();
        if scanner.peek() == Some(b'n') {
            let start = scanner.at;
            if scanner.word(b"null").is_ok() {
                return self.missing(shape, FindingKind::RequiredMemberNull, Rejected::Null);
            }
            scanner.at = start;
        }
        match shape.form() {
            FieldForm::Scalar(neutral_type) => match leaf(*neutral_type, scanner) {
                Ok(value) => FieldValue::Scalar(value),
                Err(rejected) => {
                    self.finding(FindingKind::LeafUndecodable, rejected);
                    FieldValue::Scalar(Value::Null)
                }
            },
            FieldForm::Scalars(neutral_type) => self.scalars(*neutral_type, scanner),
            FieldForm::Document(document) => {
                let start = scanner.at;
                let mark = self.findings.len();
                if scanner.peek() == Some(b'{')
                    && let Ok(document) = self.document(document, scanner)
                {
                    return FieldValue::Document(Some(document));
                }
                self.findings.truncate(mark);
                self.rejecting(FindingKind::OneWrongKind, start, scanner);
                FieldValue::Document(None)
            }
            FieldForm::Documents(document) => self.documents(document, scanner),
        }
    }

    /// A scalar collection's values, or none with a finding for a stored
    /// value that is no array and one for each element that is no value of
    /// `neutral_type`, in element order.
    fn scalars(&mut self, neutral_type: NeutralType, scanner: &mut Scanner<'_>) -> FieldValue {
        let start = scanner.at;
        let mut values = Vec::new();
        let mut failed = Vec::new();
        let elements = scanner.elements(|index, scanner| {
            match leaf(neutral_type, scanner) {
                Ok(Value::Null) => failed.push((index, Rejected::Null)),
                Ok(value) => values.push(value),
                Err(rejected) => failed.push((index, rejected)),
            }
            Ok(())
        });
        if elements.is_err() {
            self.rejecting(FindingKind::LeafUndecodable, start, scanner);
            return FieldValue::Scalars(Box::new([]));
        }
        if failed.is_empty() {
            return FieldValue::Scalars(values.into());
        }
        for (index, rejected) in failed {
            self.path.push(Step::Index(index));
            self.finding(FindingKind::LeafUndecodable, rejected);
            self.path.pop();
        }
        FieldValue::Scalars(Box::new([]))
    }

    /// A collection of value objects, or none with one finding where the
    /// stored value is not an array whose every element is an object, and
    /// none of the findings its elements met before that showed.
    fn documents(&mut self, shape: &'s DocumentShape, scanner: &mut Scanner<'_>) -> FieldValue {
        let start = scanner.at;
        let mark = self.findings.len();
        let mut documents = Vec::new();
        let objects = scanner.peek() == Some(b'[')
            && scanner
                .elements(|index, scanner| {
                    if scanner.peek() != Some(b'{') {
                        return Err(Malformed);
                    }
                    self.path.push(Step::Index(index));
                    let document = self.document(shape, scanner);
                    self.path.pop();
                    documents.push(document?);
                    Ok(())
                })
                .is_ok();
        if !objects {
            self.findings.truncate(mark);
            self.rejecting(FindingKind::ManyWrongKind, start, scanner);
            return FieldValue::Documents(Box::new([]));
        }
        FieldValue::Documents(documents.into())
    }

    /// The value object whose object starts at the scanner: each declared
    /// field's value in shape order, and each undeclared key's text.
    fn document(
        &mut self,
        shape: &'s DocumentShape,
        scanner: &mut Scanner<'_>,
    ) -> Result<Document, Malformed> {
        let fields = shape.fields();
        let mut values: Vec<Option<FieldValue>> = fields.iter().map(|_| None).collect();
        let mut undeclared = Vec::new();
        let mark = self.findings.len();
        // The field each finding since `mark` is about, by its index.
        let mut owners = Vec::new();
        scanner.members(|key, scanner| {
            if let Some(index) = fields.iter().position(|field| field.name() == key) {
                let found = self.findings.len();
                let field = &fields[index];
                self.path.push(Step::Field(field.name()));
                values[index] = Some(self.present(field, scanner));
                self.path.pop();
                owners.resize(owners.len() + self.findings.len() - found, index);
            } else {
                let value = scanner.skip_value();
                undeclared.push((key.into(), value.into()));
            }
        })?;
        let fields: Box<[FieldValue]> = fields
            .iter()
            .zip(values)
            .enumerate()
            .map(|(index, (field, value))| {
                value.unwrap_or_else(|| {
                    let found = self.findings.len();
                    self.path.push(Step::Field(field.name()));
                    let absent = self.absent(field);
                    self.path.pop();
                    owners.resize(owners.len() + self.findings.len() - found, index);
                    absent
                })
            })
            .collect();
        if !owners.is_empty() {
            let mut owned: Vec<_> = owners
                .into_iter()
                .zip(self.findings.drain(mark..))
                .collect();
            owned.sort_by_key(|&(index, _)| index);
            self.findings
                .extend(owned.into_iter().map(|(_, finding)| finding));
        }
        Ok(Document::new(fields).with_undeclared(UndeclaredKeys::of(undeclared)))
    }
}

/// The value of `neutral_type` the leaf at the scanner holds in its
/// canonical spelling, a JSON null as [`Value::Null`], or the stored value
/// it rejects.
fn leaf(neutral_type: NeutralType, scanner: &mut Scanner<'_>) -> Result<Value, Rejected> {
    scanner.skip_whitespace();
    let start = scanner.at;
    let literal = match scanner.peek() {
        Some(b'"') => scanner
            .string()
            .ok()
            .map(|text| Literal::String(text.into_owned())),
        Some(b't') => scanner.word(b"true").ok().map(|()| Literal::Boolean(true)),
        Some(b'f') => scanner
            .word(b"false")
            .ok()
            .map(|()| Literal::Boolean(false)),
        Some(b'n') if scanner.word(b"null").is_ok() => return Ok(Value::Null),
        Some(b'-' | b'0'..=b'9') => scanner
            .number()
            .ok()
            .and_then(|digits| LiteralNumber::digits(digits.to_owned()))
            .map(Literal::Number),
        _ => None,
    };
    let rejected = |scanner: &mut Scanner<'_>| {
        scanner.at = start;
        Rejected::Json(scanner.skip_value().into())
    };
    let Some(literal) = literal else {
        return Err(rejected(scanner));
    };
    let stored = &scanner.text[start..scanner.at];
    canonical(neutral_type, literal, stored).ok_or_else(|| rejected(scanner))
}

/// The value `literal`, stored as `stored`, denotes at `neutral_type`,
/// where `stored` is that value's canonical spelling: any spelling of an
/// integer's exact value, the canonical float's exact number, and the
/// canonical text's characters however they are escaped.
fn canonical(neutral_type: NeutralType, literal: Literal, stored: &str) -> Option<Value> {
    let value = literal
        .decode(neutral_type)
        .ok()?
        .admitted_as(neutral_type)
        .ok()?;
    let spelled = match &value {
        Value::Null | Value::Boolean(_) | Value::Int32(_) | Value::Int64(_) | Value::String(_) => {
            true
        }
        Value::Float32(float) => is_float(*float, stored),
        Value::Float64(float) => is_float(*float, stored),
        Value::Numeric(_)
        | Value::Bytes(_)
        | Value::Date(_)
        | Value::Time(_)
        | Value::Timestamp(_)
        | Value::Uuid(_) => super::encode::text(&value)
            .is_some_and(|text| characters(stored).is_some_and(|stored| stored == text)),
    };
    spelled.then_some(value)
}

/// Whether `stored` writes the canonical number of `float`.
fn is_float<F>(float: F, stored: &str) -> bool
where
    F: Copy + std::fmt::Display + std::fmt::LowerExp + std::str::FromStr + PartialEq,
{
    let mut canonical = String::new();
    write_float(float, &mut canonical);
    same_number(stored, &canonical)
}

/// A stored string's characters inside its quotes, its escapes resolved.
fn characters(stored: &str) -> Option<Cow<'_, str>> {
    resolved(stored.strip_prefix('"')?.strip_suffix('"')?).ok()
}

/// Whether two JSON texts write one structure: numbers by their meaning,
/// strings by their characters, object members in any order, the last of
/// a repeated key, and JSON kinds distinct. Malformed text is the same only
/// as identical text.
pub(crate) fn same_json(left: &str, right: &str) -> bool {
    left == right
        || matches!((Tree::of(left), Tree::of(right)), (Ok(left), Ok(right)) if left == right)
}

/// A JSON value's structure, read in full.
enum Tree<'t> {
    Word(&'t str),
    Number(&'t str),
    String(Cow<'t, str>),
    Array(Vec<Self>),
    Object(BTreeMap<String, Self>),
}

impl<'t> Tree<'t> {
    fn of(text: &'t str) -> Result<Self, Malformed> {
        let mut scanner = Scanner::new(text);
        let tree = Self::read(&mut scanner)?;
        scanner.skip_whitespace();
        if scanner.at == scanner.bytes.len() {
            Ok(tree)
        } else {
            Err(Malformed)
        }
    }

    fn read(scanner: &mut Scanner<'t>) -> Result<Self, Malformed> {
        scanner.skip_whitespace();
        match scanner.peek() {
            Some(b'"') => scanner.string().map(Self::String),
            Some(b'-' | b'0'..=b'9') => scanner.number().map(Self::Number),
            Some(b'[') => {
                let mut items = Vec::new();
                scanner.elements(|_, scanner| {
                    items.push(Self::read(scanner)?);
                    Ok(())
                })?;
                Ok(Self::Array(items))
            }
            Some(b'{') => {
                let mut members = BTreeMap::new();
                let mut malformed = false;
                scanner.members(|key, scanner| match Self::read(scanner) {
                    Ok(value) => {
                        members.insert(key.to_owned(), value);
                    }
                    Err(Malformed) => malformed = true,
                })?;
                if malformed {
                    Err(Malformed)
                } else {
                    Ok(Self::Object(members))
                }
            }
            _ => {
                let start = scanner.at;
                ["true", "false", "null"]
                    .into_iter()
                    .find(|word| scanner.word(word.as_bytes()).is_ok())
                    .map(|_| Self::Word(&scanner.text[start..scanner.at]))
                    .ok_or(Malformed)
            }
        }
    }
}

impl PartialEq for Tree<'_> {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Word(left), Self::Word(right)) => left == right,
            (Self::Number(left), Self::Number(right)) => same_number(left, right),
            (Self::String(left), Self::String(right)) => left == right,
            (Self::Array(left), Self::Array(right)) => left == right,
            (Self::Object(left), Self::Object(right)) => left == right,
            _ => false,
        }
    }
}

/// JSON text the scanner cannot read as one value.
#[derive(Debug)]
pub(super) struct Malformed;

/// A cursor over JSON text that reads only what a shape asks for and
/// delimits everything else without parsing it.
struct Scanner<'t> {
    text: &'t str,
    bytes: &'t [u8],
    at: usize,
}

impl<'t> Scanner<'t> {
    fn new(text: &'t str) -> Self {
        Self {
            text,
            bytes: text.as_bytes(),
            at: 0,
        }
    }

    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.at).copied()
    }

    fn skip_whitespace(&mut self) {
        while matches!(self.peek(), Some(b' ' | b'\t' | b'\n' | b'\r')) {
            self.at += 1;
        }
    }

    fn expect(&mut self, byte: u8) -> Result<(), Malformed> {
        self.skip_whitespace();
        if self.peek() == Some(byte) {
            self.at += 1;
            Ok(())
        } else {
            Err(Malformed)
        }
    }

    fn word(&mut self, word: &[u8]) -> Result<(), Malformed> {
        if self.bytes[self.at..].starts_with(word) {
            self.at += word.len();
            Ok(())
        } else {
            Err(Malformed)
        }
    }

    /// The number at the scanner, as its text.
    fn number(&mut self) -> Result<&'t str, Malformed> {
        let start = self.at;
        while matches!(
            self.peek(),
            Some(b'-' | b'+' | b'.' | b'e' | b'E' | b'0'..=b'9')
        ) {
            self.at += 1;
        }
        (self.at > start)
            .then(|| &self.text[start..self.at])
            .ok_or(Malformed)
    }

    /// The string at the scanner, its escapes resolved.
    fn string(&mut self) -> Result<Cow<'t, str>, Malformed> {
        self.expect(b'"')?;
        let start = self.at;
        let end = self.string_end()?;
        self.at = end + 1;
        resolved(&self.text[start..end])
    }

    /// The index of the closing quote of the string whose characters start
    /// at the scanner.
    fn string_end(&self) -> Result<usize, Malformed> {
        let mut at = self.at;
        loop {
            match self.bytes.get(at) {
                Some(b'"') => return Ok(at),
                Some(b'\\') => at += 2,
                Some(_) => at += 1,
                None => return Err(Malformed),
            }
        }
    }

    /// The text of the value at the scanner, which it passes over by
    /// counting brackets, never descending.
    fn skip_value(&mut self) -> &'t str {
        self.skip_whitespace();
        let start = self.at;
        let mut depth = 0_usize;
        while let Some(byte) = self.peek() {
            match byte {
                b'"' => {
                    self.at += 1;
                    self.at = self.string_end().map_or(self.bytes.len(), |end| end + 1);
                }
                b'{' | b'[' => {
                    depth += 1;
                    self.at += 1;
                }
                b'}' | b']' | b',' if depth == 0 => break,
                b'}' | b']' => {
                    depth -= 1;
                    self.at += 1;
                }
                _ => self.at += 1,
            }
            if depth == 0 && matches!(byte, b'"' | b'}' | b']') {
                break;
            }
        }
        self.text[start..self.at].trim_end()
    }

    /// Calls `element` for each element of the array at the scanner, with
    /// its index, the scanner at the element.
    fn elements(
        &mut self,
        mut element: impl FnMut(usize, &mut Self) -> Result<(), Malformed>,
    ) -> Result<(), Malformed> {
        self.expect(b'[')?;
        self.skip_whitespace();
        if self.peek() == Some(b']') {
            self.at += 1;
            return Ok(());
        }
        let mut index = 0;
        loop {
            self.skip_whitespace();
            element(index, self)?;
            index += 1;
            self.skip_whitespace();
            match self.peek() {
                Some(b',') => self.at += 1,
                Some(b']') => {
                    self.at += 1;
                    return Ok(());
                }
                _ => return Err(Malformed),
            }
        }
    }

    /// Calls `member` for each member of the object at the scanner, with
    /// its key, the scanner at the member's value.
    fn members(&mut self, mut member: impl FnMut(&str, &mut Self)) -> Result<(), Malformed> {
        self.expect(b'{')?;
        self.skip_whitespace();
        if self.peek() == Some(b'}') {
            self.at += 1;
            return Ok(());
        }
        loop {
            self.skip_whitespace();
            let key = self.string()?;
            self.expect(b':')?;
            self.skip_whitespace();
            member(&key, self);
            self.skip_whitespace();
            match self.peek() {
                Some(b',') => self.at += 1,
                Some(b'}') => {
                    self.at += 1;
                    return Ok(());
                }
                _ => return Err(Malformed),
            }
        }
    }
}

/// The characters a JSON string's text inside its quotes, `raw`, stands
/// for.
fn resolved(raw: &str) -> Result<Cow<'_, str>, Malformed> {
    if raw.contains('\\') {
        unescape(raw).map(Cow::Owned)
    } else {
        Ok(Cow::Borrowed(raw))
    }
}

/// The characters a JSON string's escaped text `raw` stands for.
fn unescape(raw: &str) -> Result<String, Malformed> {
    let mut text = String::with_capacity(raw.len());
    let mut characters = raw.chars();
    while let Some(character) = characters.next() {
        if character != '\\' {
            text.push(character);
            continue;
        }
        let escaped = match characters.next().ok_or(Malformed)? {
            '"' => '"',
            '\\' => '\\',
            '/' => '/',
            'b' => '\u{8}',
            'f' => '\u{c}',
            'n' => '\n',
            'r' => '\r',
            't' => '\t',
            'u' => {
                let high = hex(&mut characters)?;
                let code = if (0xD800..0xDC00).contains(&high) {
                    if characters.next() != Some('\\') || characters.next() != Some('u') {
                        return Err(Malformed);
                    }
                    let low = hex(&mut characters)?;
                    if !(0xDC00..0xE000).contains(&low) {
                        return Err(Malformed);
                    }
                    0x10000 + ((high - 0xD800) << 10) + (low - 0xDC00)
                } else {
                    high
                };
                char::from_u32(code).ok_or(Malformed)?
            }
            _ => return Err(Malformed),
        };
        text.push(escaped);
    }
    Ok(text)
}

fn hex(characters: &mut std::str::Chars<'_>) -> Result<u32, Malformed> {
    (0..4).try_fold(0, |code, _| {
        let digit = characters.next().and_then(|digit| digit.to_digit(16));
        digit.map(|digit| code * 16 + digit).ok_or(Malformed)
    })
}
