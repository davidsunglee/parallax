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
