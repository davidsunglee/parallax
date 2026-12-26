//! The differences that leave a case no public call to make, and which of them a
//! case meets in the Typed form: what its text states, and no Typed call can.

use std::collections::BTreeSet;

use parallax::InheritanceMetadata;
use parallax_yaml_json::{JsonValue, Mapping};

use crate::case::Case;
use crate::corpus::{self, Unassembled};
use crate::json::{member, sequence, text};
use crate::perform::write_sequence::{self, Mutation, Write};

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
        }
    }
}

type Met = BTreeSet<RecordedDifference>;

impl Case {
    /// Each difference that leaves a query, a write or a refused input of the
    /// case no Typed call, none where Typed calls can state them all. It reads
    /// the shape of each query, the entity and key of each write and the rule of
    /// each refusal. It does not read whether structs can mirror the model, nor
    /// what an edit, a boundary or an action on an object asks for.
    ///
    /// # Errors
    ///
    /// The case states a form that no Typed call takes and no difference
    /// explains, or one this knows nothing of, or the runner cannot read a write.
    pub fn met_in_typed(&self) -> Result<Met, Unassembled> {
        let when = self.when();
        let mut met = Met::new();
        let encodings = stated(when, "equivalentEncodings");
        let encodings = encodings
            .into_iter()
            .flat_map(|encodings| sequence(Some(encodings)));
        for stated in stated(when, "objectQuery").into_iter().chain(encodings) {
            query(stated, &mut met)?;
        }
        for refusal in stated(when, "expectError") {
            met.extend(refused(text(Some(refusal)))?);
        }
        let rule = || text(self.then().get("rejectedRule"));
        if self.shape == "rejected" && when.get("objectQuery").is_some() {
            met.extend(refused(rule())?);
        }
        for step in sequence(when.get("scenario")) {
            if let Some(JsonValue::Mapping(_)) = member(step, "write") {
                return Err("Rust has no write selected by a predicate".to_owned());
            }
        }
        if ["scenario", "write", "writeSequence"]
            .iter()
            .any(|input| when.get(input).is_some())
        {
            for write in write_sequence::units(self)?.into_values().flatten() {
                self.written(&write, &mut met)?;
                if self.shape == "rejected" && !keyless(&write) {
                    met.extend(refused(rule())?);
                }
            }
        }
        Ok(met)
    }

    /// What `write` meets in the entity it names and the key it states.
    fn written(&self, write: &Write, met: &mut Met) -> Result<(), Unassembled> {
        if keyless(write) {
            met.insert(RecordedDifference::StructsAlwaysHoldTheirKey);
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

/// Whether `write` leaves its key out or states it null.
fn keyless(write: &Write) -> bool {
    matches!(
        write.row.stated().get(&write.key),
        None | Some(JsonValue::Null)
    )
}

/// Every value `within` states as `key`, at any depth.
fn stated<'c>(within: &'c Mapping, key: &str) -> Vec<&'c JsonValue> {
    fn beneath<'c>(value: &'c JsonValue, key: &str) -> Vec<&'c JsonValue> {
        match value {
            JsonValue::Mapping(fields) => stated(fields, key),
            JsonValue::Sequence(items) => {
                items.iter().flat_map(|item| beneath(item, key)).collect()
            }
            _ => Vec::new(),
        }
    }
    let members = within.iter().flat_map(|(name, value)| {
        let named = (name == key).then_some(value);
        named.into_iter().chain(beneath(value, key))
    });
    members.collect()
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

/// What the Object Query `query` meets in the clauses it states.
fn query(query: &JsonValue, met: &mut Met) -> Result<(), Unassembled> {
    let clauses = fields(query)?;
    for (clause, stated) in clauses.iter() {
        match clause {
            "target" | "temporal" | "limit" => {}
            "predicate" => predicate(stated, None, met)?,
            "narrowTo" => {
                met.insert(RecordedDifference::QueriesNarrowByNamingTheSubtype);
            }
            "orderBy" => sort_keys(sequence(Some(stated)), met)?,
            "includes" => {
                for path in sequence(Some(stated)) {
                    let segments = sequence(member(path, "segments")).iter();
                    let narrowed = segments.map(|segment| member(segment, "narrowTo"));
                    narrowed
                        .chain([member(path, "appliesTo")])
                        .flatten()
                        .for_each(|selection| selected(selection, met));
                }
            }
            clause => return Err(unknown(&format!("the clause {clause}"))),
        }
    }
    Ok(())
}

/// The most Sort Keys one `order_by` takes.
const SORT_KEYS: usize = 6;

fn sort_keys(keys: &[JsonValue], met: &mut Met) -> Result<(), Unassembled> {
    if keys.len() > SORT_KEYS {
        return Err(unknown(&format!("{} Sort Keys", keys.len())));
    }
    if keys.iter().any(|key| member(key, "direction").is_none()) {
        met.insert(RecordedDifference::SortKeysStateTheirDirection);
    }
    Ok(())
}

/// A Subtype Selection, which a Typed call states by the one subtype it names.
fn selected(selection: &JsonValue, met: &mut Met) {
    if sequence(Some(selection)).len() != 1 {
        met.insert(RecordedDifference::QueriesNarrowByNamingTheSubtype);
    }
}

/// What the predicate `node`, an operand of `within`, meets. `and` and `or` each
/// join their operands in one list, and an `or` within an `and` is grouped.
fn predicate(node: &JsonValue, within: Option<&str>, met: &mut Met) -> Result<(), Unassembled> {
    let node = fields(node)?;
    let Some((operation, body)) = node.iter().next().filter(|_| node.len() == 1) else {
        return Err("a predicate states other than one operation".to_owned());
    };
    let operand = |met: &mut Met| match member(body, "operand") {
        Some(operand) => predicate(operand, Some(operation), met),
        None => Err(format!("{operation} states no operand")),
    };
    match operation {
        "true" | "false" | "eq" | "notEq" | "lessThan" | "lessThanEquals" | "greaterThan"
        | "greaterThanEquals" | "between" | "in" | "notIn" | "isNull" | "isNotNull" => Ok(()),
        "like" | "notLike" | "startsWith" | "endsWith" | "contains" => {
            match member(body, "caseInsensitive") {
                None | Some(JsonValue::Bool(true)) => Ok(()),
                Some(_) => Err(unknown("a match stated to regard case")),
            }
        }
        "any" | "all" | "none" | "exists" | "notExists" => match member(body, "where") {
            Some(condition) => predicate(condition, Some(operation), met),
            None => Ok(()),
        },
        "narrow" => {
            if let Some(selection) = member(body, "to") {
                selected(selection, met);
            }
            operand(met)
        }
        "not" => operand(met),
        "group" if within == Some("and") => match member(body, "operand") {
            Some(JsonValue::Mapping(grouped)) if grouped.get("or").is_some() => operand(met),
            _ => Err(unknown("a group of anything but an or")),
        },
        "and" if !matches!(within, Some("and")) => joined(operation, body, met),
        "or" if !matches!(within, Some("and" | "or")) => joined(operation, body, met),
        operation => Err(unknown(&match within {
            Some(within) => format!("{operation} within {within}"),
            None => format!("{operation} alone"),
        })),
    }
}

fn joined(operation: &str, body: &JsonValue, met: &mut Met) -> Result<(), Unassembled> {
    let operands = sequence(member(body, "operands"));
    if operands.len() < 2 {
        return Err(unknown(&format!("{operation} of fewer than two operands")));
    }
    operands
        .iter()
        .try_for_each(|operand| predicate(operand, Some(operation), met))
}

fn fields(value: &JsonValue) -> Result<&Mapping, Unassembled> {
    match value {
        JsonValue::Mapping(fields) => Ok(fields),
        _ => Err("a query states a list or a scalar where it owes an object".to_owned()),
    }
}

fn unknown(form: &str) -> Unassembled {
    format!("no Typed query is known to state {form}")
}

#[cfg(test)]
mod tests;
