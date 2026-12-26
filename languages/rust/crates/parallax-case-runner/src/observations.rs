//! What performing a case observed: the statements it presented and the
//! observations object a `run` envelope reports of it.

pub(crate) mod lifecycle;
mod table_state;

use parallax_core::Bind;
use parallax_yaml_json::{JsonValue, Mapping, parse_json};

use crate::json::{count, mapping, member};
use crate::wire;
use lifecycle::{Activity, Call, Purpose};

/// One statement the run presented to the database, under the case pointer
/// of the step that presented it, and what it served where that was other
/// than its step's own read or write.
#[derive(Debug, Clone, PartialEq)]
pub struct Emission {
    pub pointer: String,
    pub purpose: Option<String>,
    pub sql: String,
    pub binds: Vec<JsonValue>,
    /// The Database Call that presented it, where a Database made one.
    pub(crate) call: Option<Activity>,
}

impl Emission {
    pub(crate) fn of(pointer: impl Into<String>, call: &Call) -> Self {
        let statement = &call.statement;
        Self {
            pointer: pointer.into(),
            purpose: (call.purpose == Purpose::Reservation).then(|| "reservation".to_owned()),
            sql: statement.sql().to_string(),
            binds: statement
                .binds()
                .iter()
                .map(|bind| match bind {
                    Bind::Scalar(value) => wire::literal(value),
                    Bind::Array(_, values) => {
                        JsonValue::Sequence(values.iter().map(wire::literal).collect())
                    }
                    Bind::TemporalBound(bound) => wire::bound(*bound),
                    Bind::TemporalBounds(bounds) => {
                        JsonValue::Sequence(bounds.iter().copied().map(wire::bound).collect())
                    }
                    Bind::Native(_) => {
                        unreachable!("only stored data outside conforming DDL binds undecoded")
                    }
                    Bind::Json(text) => document(text.as_deref()),
                    Bind::JsonArray(texts) => JsonValue::Sequence(
                        texts.iter().map(|text| document(text.as_deref())).collect(),
                    ),
                })
                .collect(),
            call: Some(call.activity),
        }
    }

    /// The emission `reported`, an envelope's record of one, spells.
    fn read(reported: &JsonValue) -> Result<Self, String> {
        const MEMBERS: [&str; 4] = ["casePointer", "purpose", "sql", "binds"];
        if let JsonValue::Mapping(members) = reported
            && let Some((unknown, _)) = members.iter().find(|(name, _)| !MEMBERS.contains(name))
        {
            return Err(format!("an emission holds {unknown:?}"));
        }
        let text = |name| match member(reported, name) {
            None => Ok(None),
            Some(JsonValue::String(text)) => Ok(Some(text.clone())),
            Some(_) => Err(format!("an emission's {name} is not a string")),
        };
        let stated = |name| text(name)?.ok_or_else(|| format!("an emission names no {name}"));
        let Some(JsonValue::Sequence(binds)) = member(reported, "binds") else {
            return Err("an emission lists no binds".to_owned());
        };
        Ok(Self {
            pointer: stated("casePointer")?,
            purpose: text("purpose")?,
            sql: stated("sql")?,
            binds: binds.clone(),
            call: None,
        })
    }
}

/// A document bind as the JSON it carries, null for SQL NULL.
fn document(text: Option<&str>) -> JsonValue {
    text.map_or(JsonValue::Null, |text| {
        parse_json(text).unwrap_or_else(|_| unreachable!("a document binds JSON text"))
    })
}

/// What performing a case observed, each value in the form a case states it.
#[derive(Debug, Clone, PartialEq)]
pub struct Observations {
    pub emissions: Vec<Emission>,
    observed: Mapping,
}

impl Observations {
    pub(crate) fn new(
        emissions: Vec<Emission>,
        observed: impl IntoIterator<Item = (&'static str, JsonValue)>,
    ) -> Self {
        Self {
            emissions,
            observed: mapping(observed),
        }
    }

    /// What a rejected case observes when `refusal` refuses its input ahead of
    /// any statement: the rule or issues, under the key a case states them by.
    #[must_use]
    pub fn refused(refusal: (&'static str, JsonValue)) -> Self {
        Self::new(Vec::new(), [refusal, ("databaseCalls", count(0))])
    }

    /// These observations and `value`, observed under `name` besides.
    pub(crate) fn with(self, name: &str, value: JsonValue) -> Self {
        let Self {
            emissions,
            observed,
        } = self;
        let held = observed
            .iter()
            .map(|(name, value)| (name.to_owned(), value.clone()));
        Self {
            emissions,
            observed: mapping(held.chain([(name.to_owned(), value)])),
        }
    }

    /// The observations a `run` envelope reports, whatever status it claims.
    ///
    /// # Errors
    ///
    /// The envelope reports no emissions or no observations object, or an
    /// emission is not one.
    pub fn read(envelope: &JsonValue) -> Result<Self, String> {
        let Some(JsonValue::Sequence(emissions)) = member(envelope, "emissions") else {
            return Err("the envelope lists no emissions".to_owned());
        };
        let Some(JsonValue::Mapping(observed)) = member(envelope, "observations") else {
            return Err("the envelope holds no observations".to_owned());
        };
        Ok(Self {
            emissions: emissions
                .iter()
                .map(Emission::read)
                .collect::<Result<_, _>>()?,
            observed: observed.clone(),
        })
    }

    /// The observations object, by the keys a `run` envelope reports.
    #[must_use]
    pub fn observed(&self) -> &Mapping {
        &self.observed
    }
}
