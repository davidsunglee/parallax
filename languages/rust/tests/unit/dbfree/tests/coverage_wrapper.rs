//! The compiler wrapper of the shared coverage build.

use std::process::Command;

#[test]
fn a_wrapped_compiler_gets_a_variable_no_shell_can_spell() {
    let wrapper = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../../xtask/keep-macro-profile.sh"
    );
    let compiled = Command::new(wrapper)
        .arg("env")
        .env("CARGO_BIN_EXE_with-hyphen", "program")
        .output()
        .expect("a wrapped program");
    let environment = String::from_utf8(compiled.stdout).expect("a UTF-8 environment");
    assert!(environment.contains("CARGO_BIN_EXE_with-hyphen=program"));
}
