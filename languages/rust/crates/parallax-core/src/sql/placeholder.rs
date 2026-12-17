//! Placeholders: what each `?` of a statement binds, pushed where the text
//! writes it, and the one loop that resolves them against what the
//! statement's submitter supplies.

use crate::document_codec::{candidate, extracted};
use crate::model::{FieldPosition, TemporalDimension};
use crate::neutral_type::NeutralType;
use crate::object_query::TemporalSelection;
use crate::port::{Bind, NativeCell};
use crate::predicate::OperandValue;
use crate::read_planning::ReadPlan;
use crate::temporal_read::TemporalBound;
use crate::value::{FetchedCell, Value};

/// What one `?` binds.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Placeholder<Input> {
    /// One value the submitter supplies.
    Scalar(Input),
    /// One array of elements of this type, cast as the text spells it, with
    /// a value for each row the submitter supplies.
    Array(NeutralType, Input),
    /// One document the submitter supplies, as JSON text.
    Json(Input),
    /// One array of documents, cast as the text spells it, with one for
    /// each row the submitter supplies.
    JsonArray(Input),
    /// One value the statement itself holds: a concrete subtype's tag.
    Fixed(Value),
    /// One array of elements of this type the statement itself holds: the
    /// keys an update removes from a shared document.
    FixedArray(NeutralType, Box<[Value]>),
    /// One array of elements of this type, cast as the text spells it,
    /// holding the value the statement itself holds once for each row the
    /// submitter supplies to the input.
    Repeated(NeutralType, Value, Input),
    /// The open end of an As-Of Axis's current milestone, which the
    /// statement itself holds.
    OpenEnd,
}

/// What a read's submitter supplies.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ReadInput {
    /// The predicate's operand at this index, as resolving the query formed
    /// it: one for each placeholder its text writes, in text order.
    Operand(usize),
    /// The same operand as an operation reading a document's stored leaf
    /// of its type compares it.
    Extracted(usize),
    /// How many roots the statement reads: the cap, or a page's window.
    RowCount,
    /// How many roots an offset page passes over.
    Offset,
    /// How many leading rows of one branch of a union the union's window
    /// can reach: the window's count, and its offset.
    Prefix,
    /// The carrier of a continuation's coordinate for the term at this
    /// index.
    Carrier(usize),
    /// The distinct values the parent's objects of an included tree
    /// position hold for the field its rows are matched on.
    ParentKey,
    /// The instant the read's as-of selection on this dimension stands at.
    Coordinate(TemporalDimension),
    /// The start or the end of the window the read's range selection on
    /// this dimension scans.
    Window(TemporalDimension, WindowBound),
}

/// One bound of a range selection's half-open window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum WindowBound {
    Start,
    End,
}

/// What a write's submitter supplies, from the steps the statement submits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum WriteInput {
    /// The value a step holds for the field: its key's, for a key field.
    Field(FieldPosition),
    /// What a gated step starts from, which its gate compares: a versioned
    /// row's version or a milestone's Transaction-Time start, in the gated
    /// field's type.
    Starting,
    /// The object of the fields a step states that its entity's shared
    /// document holds: an insertion's every one, or an update's assigned
    /// ones.
    Shared,
}

impl WriteInput {
    /// The field this input supplies the value of; none for a gate's
    /// starting point.
    pub(crate) fn field(self) -> Option<FieldPosition> {
        match self {
            Self::Field(field) => Some(field),
            Self::Starting | Self::Shared => None,
        }
    }
}

/// The values a statement's submitter holds for its inputs.
pub(crate) trait InputSupplier<Input> {
    /// How many values `input` supplies to an array.
    fn rows(&self, input: &Input) -> usize;

    /// The value `input` supplies at `row`: the first for a scalar.
    fn value(&self, input: &Input, row: usize) -> Value;

    /// The As-Of Axis endpoint `input` supplies at each row, where it
    /// supplies endpoints, which no value space holds; none where it
    /// supplies values.
    fn temporal_bounds(&self, input: &Input) -> Option<Vec<TemporalBound>>;

    /// The undecoded cell `input` supplies, where it supplies one the
    /// provider could not read as a value or an endpoint.
    fn native(&self, input: &Input) -> Option<NativeCell>;

    /// The JSON text of the document `input` supplies at `row`, the first
    /// for a scalar; none for SQL NULL, or where it supplies no document.
    fn document(&self, input: &Input, row: usize) -> Option<String>;
}

/// The bind of each of `placeholders`, in order.
pub(crate) fn binds<Input>(
    placeholders: &[Placeholder<Input>],
    supplier: &impl InputSupplier<Input>,
) -> Vec<Bind> {
    placeholders
        .iter()
        .map(|placeholder| match placeholder {
            Placeholder::Scalar(input) => {
                match (supplier.native(input), supplier.temporal_bounds(input)) {
                    (Some(cell), _) => Bind::Native(cell),
                    (None, Some(bounds)) => Bind::TemporalBound(bounds[0]),
                    (None, None) => Bind::Scalar(supplier.value(input, 0)),
                }
            }
            Placeholder::Array(element, input) => match supplier.temporal_bounds(input) {
                Some(bounds) => Bind::TemporalBounds(bounds),
                None => Bind::Array(
                    *element,
                    (0..supplier.rows(input))
                        .map(|row| supplier.value(input, row))
                        .collect(),
                ),
            },
            Placeholder::Json(input) => Bind::Json(supplier.document(input, 0)),
            Placeholder::JsonArray(input) => Bind::JsonArray(
                (0..supplier.rows(input))
                    .map(|row| supplier.document(input, row))
                    .collect(),
            ),
            Placeholder::Fixed(value) => Bind::Scalar(value.clone()),
            Placeholder::FixedArray(element, values) => Bind::Array(*element, values.to_vec()),
            Placeholder::Repeated(element, value, input) => {
                Bind::Array(*element, vec![value.clone(); supplier.rows(input)])
            }
            Placeholder::OpenEnd => Bind::TemporalBound(TemporalBound::Infinity),
        })
        .collect()
}

/// What a read's statements bind: its plan's operands, window and
/// continuation, and, for an included tree position's fetch, the values its
/// parent's entries hold.
pub(crate) struct ReadInputs<'p> {
    pub(crate) plan: &'p ReadPlan,
    pub(crate) parent_keys: &'p [Value],
}

impl InputSupplier<ReadInput> for ReadInputs<'_> {
    fn rows(&self, input: &ReadInput) -> usize {
        match *input {
            ReadInput::Operand(operand) | ReadInput::Extracted(operand) => {
                self.plan.operands()[operand].values().len()
            }
            _ => self.parent_keys.len(),
        }
    }

    fn value(&self, input: &ReadInput, row: usize) -> Value {
        let count = |count: u64| Value::Int64(i64::try_from(count).unwrap_or(i64::MAX));
        match *input {
            ReadInput::Operand(operand) => self.plan.operands()[operand].values()[row].clone(),
            ReadInput::Extracted(operand) => {
                extracted(&self.plan.operands()[operand].values()[row])
            }
            ReadInput::RowCount => count(self.plan.root_rows()),
            ReadInput::Offset => count(self.plan.root_offset()),
            ReadInput::Prefix => count(
                self.plan
                    .root_rows()
                    .saturating_add(self.plan.root_offset()),
            ),
            ReadInput::Carrier(term) => {
                let value = self.carrier(term).value().cloned();
                value.unwrap_or_else(|| unreachable!("a bound or native carrier binds as itself"))
            }
            ReadInput::ParentKey => self.parent_keys[row].clone(),
            ReadInput::Coordinate(dimension) => {
                let selection = self.plan.temporal_selection(dimension);
                let instant = selection.and_then(TemporalSelection::as_of);
                Value::Timestamp(*instant.unwrap_or_else(|| unreachable!("an as-of selection")))
            }
            ReadInput::Window(dimension, bound) => {
                let window = self.plan.temporal_selection(dimension);
                let window = window.and_then(TemporalSelection::range);
                let (start, end) = window.unwrap_or_else(|| unreachable!("a range selection"));
                Value::Timestamp(*match bound {
                    WindowBound::Start => start,
                    WindowBound::End => end,
                })
            }
        }
    }

    /// A continuation carrier that holds an axis end, as the bound it is.
    fn temporal_bounds(&self, input: &ReadInput) -> Option<Vec<TemporalBound>> {
        match *input {
            ReadInput::Carrier(term) => {
                self.carrier(term).temporal_bound().map(|bound| vec![bound])
            }
            _ => None,
        }
    }

    /// A continuation carrier the provider could not read as its field's
    /// type, as the adapter fetched it.
    fn native(&self, input: &ReadInput) -> Option<NativeCell> {
        match *input {
            ReadInput::Carrier(term) => match self.carrier(term) {
                FetchedCell::Native(cell) => Some(cell.clone()),
                FetchedCell::Value(_) | FetchedCell::TemporalBound(_) | FetchedCell::Json(_) => {
                    None
                }
            },
            _ => None,
        }
    }

    /// A containment's candidate, the one document a read binds: an array
    /// holding the element its operand describes.
    fn document(&self, input: &ReadInput, _: usize) -> Option<String> {
        match *input {
            ReadInput::Operand(operand) => match &self.plan.operands()[operand] {
                OperandValue::Element(leaves) => {
                    let leaves: Vec<_> = leaves
                        .iter()
                        .map(|leaf| (&*leaf.path, &leaf.value))
                        .collect();
                    Some(candidate(&leaves))
                }
                OperandValue::Scalar(_) | OperandValue::Array(_) => None,
            },
            _ => None,
        }
    }
}

impl ReadInputs<'_> {
    /// The carrier of the continuation's coordinate for the term at `term`.
    fn carrier(&self, term: usize) -> &FetchedCell {
        #[expect(clippy::expect_used, reason = "only a continuing page renders a seek")]
        let after = self
            .plan
            .continuation()
            .expect("a seek follows a continuation");
        &after.coordinate[term]
    }
}
