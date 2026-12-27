#[test]
fn a_runtime_runs_nothing_under_the_authority_of_another() {
    trybuild::TestCases::new().compile_fail("ui/*.rs");
}
