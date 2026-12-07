#[test]
fn the_derive_refuses_what_it_owns_at_compile_time() {
    trybuild::TestCases::new().compile_fail("ui/*.rs");
}
