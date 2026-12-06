//! The canonical claim the binding names: the modules of its slice, read from
//! the slice's fenced `json` claim in `core/spec/slices.md`.

use std::collections::BTreeSet;

use serde::Deserialize;

use super::InputError;
use super::markdown;

#[derive(Deserialize)]
struct Envelope {
    capabilities: Capabilities,
}

#[derive(Deserialize)]
struct Capabilities {
    modules: Vec<String>,
    #[serde(rename = "caseTags")]
    case_tags: CaseTags,
}

#[derive(Deserialize)]
struct CaseTags {
    include: Vec<String>,
}

/// The modules of `slice`'s canonical claim, among the claims `text`
/// declares, one fenced `json` block each.
pub(crate) fn canonical_modules(text: &str, slice: &str) -> Result<BTreeSet<String>, InputError> {
    let claims = markdown::fenced_blocks(text, "json")
        .into_iter()
        .map(|block| {
            serde_json::from_str::<Envelope>(block)
                .map_err(|error| InputError::new(format!("a slice claim is unreadable: {error}")))
        })
        .collect::<Result<Vec<_>, _>>()?;
    let matching: Vec<Capabilities> = claims
        .into_iter()
        .map(|claim| claim.capabilities)
        .filter(|capabilities| {
            capabilities
                .case_tags
                .include
                .iter()
                .any(|tag| tag == slice)
        })
        .collect();
    match <[Capabilities; 1]>::try_from(matching) {
        Ok([capabilities]) => Ok(capabilities.modules.into_iter().collect()),
        Err(matching) => Err(InputError::new(format!(
            "slices.md holds {} claims for `{slice}` rather than one",
            matching.len()
        ))),
    }
}

#[cfg(test)]
mod tests {
    use super::canonical_modules;

    fn claim(slice: &str, modules: &str) -> String {
        format!(
            "```json\n{{\"capabilities\": {{\"modules\": [{modules}], \"caseTags\": {{\"include\": [\"{slice}\"]}}}}}}\n```\n"
        )
    }

    #[test]
    fn reads_the_modules_of_the_named_slice() {
        let text = format!(
            "{}\n{}",
            claim("slice-a-1", "\"m-a\""),
            claim("slice-b-1", "\"m-b\", \"m-c\"")
        );

        let modules = canonical_modules(&text, "slice-b-1").expect("a claim");

        assert_eq!(modules.into_iter().collect::<Vec<_>>(), ["m-b", "m-c"]);
    }

    #[test]
    fn refuses_a_slice_with_no_claim_or_an_unreadable_one() {
        assert!(canonical_modules(&claim("slice-a-1", "\"m-a\""), "slice-b-1").is_err());
        assert!(canonical_modules("```json\n{}\n```\n", "slice-a-1").is_err());
    }
}
