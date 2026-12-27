//! The differences that leave a case no public call to make, and which of them a
//! case meets in the Typed form: what its text states, and no Typed call can.

use std::collections::BTreeSet;

use parallax::InheritanceMetadata;
use parallax_core::{NodeKind, ObjectQuery, Predicate, SortKey, SubtypeSelection};
use parallax_yaml_json::JsonValue;

use crate::case::Case;
use crate::corpus::{self, Unassembled};
use crate::json::{member, sequence, text};
use crate::perform::StatedCalls;
use crate::perform::read::equivalent_encodings;
use crate::perform::write_sequence::{Mutation, Write, units};
use crate::set_up::PreparedModel;

/// A difference `spec/rust.md` records, which leaves a case no public call to
/// make.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum RecordedDifference {
    CallsAreCheckedByTheCompiler,
    FieldsHoldNativeValues,
    InsertsTakeConstructedValues,
    JoinsPassTheContext,
    QueriesNarrowByNamingTheSubtype,
    SortKeysStateTheirDirection,
    StructUpdateEditsPlainValues,
    StructsAlwaysHoldTheirKey,
    StructsHoldTheirDeclaredMembers,
    TokensNameTheirEntity,
    WireAllocatesKeysOnInsert,
}

impl RecordedDifference {
    /// The ID the binding's manifest records the difference under.
    #[must_use]
    pub fn id(self) -> &'static str {
        match self {
            Self::CallsAreCheckedByTheCompiler => "calls-are-checked-by-the-compiler",
            Self::FieldsHoldNativeValues => "fields-hold-native-values",
            Self::InsertsTakeConstructedValues => "inserts-take-constructed-values",
            Self::JoinsPassTheContext => "joins-pass-the-context",
            Self::QueriesNarrowByNamingTheSubtype => "queries-narrow-by-naming-the-subtype",
            Self::SortKeysStateTheirDirection => "sort-keys-state-their-direction",
            Self::StructUpdateEditsPlainValues => "struct-update-edits-plain-values",
            Self::StructsAlwaysHoldTheirKey => "structs-always-hold-their-key",
            Self::StructsHoldTheirDeclaredMembers => "structs-hold-their-declared-members",
            Self::TokensNameTheirEntity => "tokens-name-their-entity",
            Self::WireAllocatesKeysOnInsert => "wire-allocates-keys-on-insert",
        }
    }
}

type Met = BTreeSet<RecordedDifference>;

impl Case {
    /// Each difference that leaves a query, a write or a refused input of the
    /// case no Typed call, none where Typed calls can state them all. It reads
    /// the shape of each query, the entity and key of each write and the rule of
    /// each refusal. It does not read whether structs can mirror the model, nor
    /// what an edit, a conflict's attempt, a boundary or an action on an object
    /// asks for.
    ///
    /// # Errors
    ///
    /// The case states a form that no Typed call takes and no difference
    /// explains, or one this knows nothing of, or the runner cannot read a query
    /// or a write.
    pub fn met_in_typed(&self) -> Result<Met, Unassembled> {
        let when = self.when();
        let reads = StatedCalls::of(self)?.reads;
        let encodings = equivalent_encodings(when.get("equivalentEncodings"))?;
        let mut queries: Vec<_> = reads.values().chain(encodings).collect();
        let mut met = Met::new();
        for step in sequence(when.get("scenario")) {
            if let Some(JsonValue::Mapping(_)) = member(step, "write") {
                return Err("Rust has no write selected by a predicate".to_owned());
            }
            let encodings = member(step, "equivalentEncodings");
            queries.extend(equivalent_encodings(encodings)?);
            if let Some(refusal) = member(step, "expectError") {
                met.extend(refused(text(Some(refusal)))?);
            }
        }
        let rejected = self.shape == "rejected";
        let rule = rejected.then(|| text(self.then().get("rejectedRule")));
        if !queries.is_empty() {
            let model = PreparedModel::of(self)?;
            for stated in queries {
                query(&model.stated(stated)?, &mut met)?;
            }
            if let Some(rule) = rule {
                met.extend(refused(rule)?);
            }
        }
        for write in units(self)?.into_values().flatten() {
            self.written(&write, rule, &mut met)?;
        }
        Ok(met)
    }

    /// What `write`, which the case has `rule` refuse where it is rejected, meets
    /// in the entity it names, the key it states and its refusal. One that leaves
    /// its key out or states it null meets that whatever refuses it.
    fn written(&self, write: &Write, rule: Option<&str>, met: &mut Met) -> Result<(), Unassembled> {
        let key = write.row.stated().get(&write.key);
        if matches!(key, None | Some(JsonValue::Null)) {
            met.insert(RecordedDifference::StructsAlwaysHoldTheirKey);
        } else if let Some(rule) = rule {
            met.extend(refused(rule)?);
        }
        if let Some(refusal) = &write.refusal {
            met.extend(refused(refusal)?);
        }
        let entity = corpus::entity(self.model()?, &write.entity)?;
        let position = matches!(
            entity.inheritance(),
            Some(InheritanceMetadata::Root(_) | InheritanceMetadata::AbstractSubtype { .. })
        );
        let states_a_struct = matches!(write.mutation, Mutation::Insert | Mutation::Replace);
        if position && (states_a_struct || write.condition.is_some()) {
            met.insert(RecordedDifference::CallsAreCheckedByTheCompiler);
        }
        Ok(())
    }
}

/// The difference that leaves an input refused by `rule` no Typed call, none
/// where the refusal is of a call an application can make, or where the shape of
/// the query already tells.
fn refused(rule: &str) -> Result<Option<RecordedDifference>, Unassembled> {
    use RecordedDifference::{
        CallsAreCheckedByTheCompiler, FieldsHoldNativeValues, StructsHoldTheirDeclaredMembers,
        TokensNameTheirEntity,
    };
    Ok(match rule {
        "abstract-write-target"
        | "attribute-outside-active-position"
        | "deep-fetch-value-object-segment"
        | "narrow-outside-position"
        | "narrow-outside-relationship-target"
        | "null-check-non-nullable-member"
        | "path-crosses-many"
        | "path-target-kind-mismatch"
        | "path-unknown-member"
        | "predicate-subject-outside-scope"
        | "scalar-collection-unquantified"
        | "string-predicate-non-string-member"
        | "subtype-attribute-outside-narrow-scope"
        | "temporal-read-dimension-selection-cardinality" => Some(CallsAreCheckedByTheCompiler),
        "neutral-literal-noncanonical"
        | "neutral-literal-out-of-space"
        | "neutral-literal-type-mismatch" => Some(FieldsHoldNativeValues),
        "framework-owned-member-assigned"
        | "subtype-write-metadata-field"
        | "subtype-write-sibling-attribute"
        | "write-required-attribute-missing"
        | "write-required-value-object-missing"
        | "write-value-type-mismatch" => Some(StructsHoldTheirDeclaredMembers),
        "reference-ambiguous-entity-name" => Some(TokensNameTheirEntity),
        "between-bounds-inverted"
        | "deep-fetch-past-back-reference"
        | "narrow-empty-effective-set"
        | "read-only-write-target"
        | "sort-key-duplicate-attribute"
        | "subtype-selection-duplicate-alternative"
        | "subtype-selection-overlapping-alternatives"
        | "transaction-time-pin-read-only"
        | "write-evidence-already-claimed"
        | "write-evidence-consumed"
        | "write-evidence-inserted"
        | "write-evidence-unavailable"
        | "write-precondition-failed"
        | "write-value-not-stored" => None,
        rule => {
            return Err(format!(
                "nothing says whether a Typed call states what {rule:?} refuses"
            ));
        }
    })
}

/// What `query` meets in the clauses it states.
fn query(query: &ObjectQuery, met: &mut Met) -> Result<(), Unassembled> {
    let ObjectQuery {
        predicate: filter,
        order_by,
        limit: _,
        narrow_to,
        includes,
        temporal: _,
    } = query;
    predicate(filter, None, met)?;
    sort_keys(order_by, met)?;
    if narrow_to.is_some() {
        met.insert(RecordedDifference::QueriesNarrowByNamingTheSubtype);
    }
    for path in includes {
        let narrowed = path.segments.iter().map(|segment| &segment.narrow_to);
        narrowed
            .chain([&path.applies_to])
            .flatten()
            .for_each(|selection| selected(selection, met));
    }
    Ok(())
}

/// The most Sort Keys one `order_by` takes.
const SORT_KEYS: usize = 6;

fn sort_keys(keys: &[SortKey], met: &mut Met) -> Result<(), Unassembled> {
    if keys.len() > SORT_KEYS {
        return Err(unknown(&format!("{} Sort Keys", keys.len())));
    }
    if keys.iter().any(|key| key.direction.is_none()) {
        met.insert(RecordedDifference::SortKeysStateTheirDirection);
    }
    Ok(())
}

/// A Subtype Selection, which a Typed call states by the one subtype it names.
fn selected(selection: &SubtypeSelection, met: &mut Met) {
    if selection.alternatives.len() != 1 {
        met.insert(RecordedDifference::QueriesNarrowByNamingTheSubtype);
    }
}

/// What the predicate `node`, an operand of a node of the kind `within`, meets.
/// `and` and `or` each join their operands in one list, and an `or` within an
/// `and` is grouped.
fn predicate(node: &Predicate, within: Option<NodeKind>, met: &mut Met) -> Result<(), Unassembled> {
    let kind = node.kind();
    let mut operand = |operand: &Predicate| predicate(operand, Some(kind), met);
    match node {
        Predicate::Match {
            case_insensitive: Some(false),
            ..
        } => Err(unknown("a match stated to regard case")),
        Predicate::Constant(_)
        | Predicate::Compare { .. }
        | Predicate::Between { .. }
        | Predicate::NullCheck { .. }
        | Predicate::Match { .. }
        | Predicate::Membership { .. } => Ok(()),
        Predicate::Quantified { condition, .. } | Predicate::Presence { condition, .. } => {
            condition
                .iter()
                .try_for_each(|condition| operand(condition))
        }
        Predicate::Narrow {
            selection,
            operand: narrowed,
            ..
        } => {
            operand(narrowed)?;
            selected(selection, met);
            Ok(())
        }
        Predicate::Not(negated) => operand(negated),
        Predicate::Group(grouped) if within == Some(NodeKind::And) => match **grouped {
            Predicate::Or(_) => operand(grouped),
            _ => Err(unknown("a group of anything but an or")),
        },
        Predicate::And(operands) if within != Some(NodeKind::And) => {
            operands.iter().try_for_each(operand)
        }
        Predicate::Or(operands) if !matches!(within, Some(NodeKind::And | NodeKind::Or)) => {
            operands.iter().try_for_each(operand)
        }
        Predicate::Group(_) | Predicate::And(_) | Predicate::Or(_) => {
            let place = within.map_or("alone".to_owned(), |within| {
                format!("within {}", within.key())
            });
            Err(unknown(&format!("{} {place}", kind.key())))
        }
    }
}

fn unknown(form: &str) -> Unassembled {
    format!("no Typed query is known to state {form}")
}

#[cfg(test)]
mod tests;
