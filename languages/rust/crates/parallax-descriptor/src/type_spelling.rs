//! The spelling of a Neutral Type, read and written in one place.

use parallax_core::NeutralType;
use parallax_yaml_json::Document;

use crate::element::{Element, Read};

const SCALARS: [(NeutralType, &str); 11] = [
    (NeutralType::Boolean, "boolean"),
    (NeutralType::Int32, "int32"),
    (NeutralType::Int64, "int64"),
    (NeutralType::Float32, "float32"),
    (NeutralType::Float64, "float64"),
    (NeutralType::String, "string"),
    (NeutralType::Bytes, "bytes"),
    (NeutralType::Date, "date"),
    (NeutralType::Time, "time"),
    (NeutralType::Timestamp, "timestamp"),
    (NeutralType::Uuid, "uuid"),
];

pub(crate) fn read(element: &Element<'_>) -> Read<NeutralType> {
    let spelling = element.as_text()?;
    SCALARS
        .iter()
        .find_map(|&(neutral_type, scalar)| (scalar == spelling).then_some(neutral_type))
        .or_else(|| numeric(spelling))
        .ok_or_else(|| {
            element.value_refusal(
                "type-spelling-invalid",
                format!("{spelling} denotes no Neutral Type"),
            )
        })
}

/// `numeric(<precision>,<scale>)` with canonical digits inside core's bounds.
fn numeric(spelling: &str) -> Option<NeutralType> {
    let (precision, scale) = spelling
        .strip_prefix("numeric(")?
        .strip_suffix(')')?
        .split_once(',')?;
    NeutralType::numeric(canonical_digits(precision)?, canonical_digits(scale)?)
}

fn canonical_digits(digits: &str) -> Option<u32> {
    let canonical = digits == "0" || !digits.starts_with('0');
    canonical
        .then(|| digits.parse().ok())
        .flatten()
        .filter(|_| digits.bytes().all(|byte| byte.is_ascii_digit()))
}

pub(crate) fn write(neutral_type: NeutralType) -> Document {
    let spelling = match neutral_type {
        NeutralType::Numeric(numeric) => {
            format!("numeric({},{})", numeric.precision(), numeric.scale())
        }
        scalar => SCALARS
            .iter()
            .find_map(|&(candidate, spelling)| (candidate == scalar).then_some(spelling))
            .unwrap_or_default()
            .to_owned(),
    };
    Document::String(spelling)
}

#[cfg(test)]
mod tests {
    use parallax_core::NeutralType;
    use parallax_yaml_json::Document;

    use super::{SCALARS, read, write};
    use crate::element::{Element, Refusal};

    fn read_document(document: &Document) -> Result<NeutralType, Vec<&'static str>> {
        read(&Element::root(document)).map_err(|refusal| match refusal {
            Refusal::Schema(violation) => vec![violation.rule()],
            Refusal::Value(first, rest) => [first]
                .iter()
                .chain(&rest)
                .map(crate::violation::Violation::rule)
                .collect(),
        })
    }

    fn spelled(spelling: &str) -> Result<NeutralType, Vec<&'static str>> {
        read_document(&Document::String(spelling.to_owned()))
    }

    #[test]
    fn every_spelling_round_trips() {
        let types = SCALARS
            .iter()
            .map(|&(neutral_type, _)| neutral_type)
            .chain(NeutralType::numeric(18, 2))
            .chain(NeutralType::numeric(1, 0));
        for neutral_type in types {
            assert_eq!(read_document(&write(neutral_type)), Ok(neutral_type));
        }
    }

    #[test]
    fn a_type_that_is_not_text_is_a_schema_violation() {
        assert_eq!(read_document(&Document::Integer(1)), Err(vec!["type"]));
    }

    #[test]
    fn non_canonical_or_unbounded_numerics_are_value_violations() {
        for spelling in [
            "numeric(0,9)",
            "numeric(2,5)",
            "numeric(09,2)",
            "numeric(1,+0)",
            "numeric(99999999999,2)",
            "numeric(18)",
            "decimal",
        ] {
            assert_eq!(
                spelled(spelling),
                Err(vec!["type-spelling-invalid"]),
                "{spelling}"
            );
        }
    }

    #[test]
    fn a_non_string_spelling_is_a_schema_violation() {
        let document = Document::Integer(1);
        assert!(matches!(
            read(&Element::root(&document)),
            Err(Refusal::Schema(violation)) if violation.rule() == "type"
        ));
    }
}
