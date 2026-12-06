
# ===========================================================================
# Language: Rust. A Cargo workspace whose tests nextest runs.
# ===========================================================================

rust := "languages/rust"

[doc("Merge gate over the Rust scope.")]
rust-check: rust-check-dbfree rust-check-shared

[doc("Repository checks that a change confined to the Rust scope can fail.")]
rust-check-shared: check-gates lint-markdown

[doc("Every Rust check that needs no live database.")]
rust-check-dbfree: rust-check-static rust-test-dbfree

[doc("Independent Rust source and dependency validation.")]
rust-check-static: rust-format-check rust-lint rust-audit

[metadata("runtime:medium", "scheduling:dbfree")]
rust-test-dbfree:
    cd {{rust}} && cargo llvm-cov nextest --profile dbfree --locked --lcov --output-path reports/dbfree.lcov

[metadata("runtime:medium")]
rust-test-unit:
    cd {{rust}} && cargo xtask test-surface tests/unit

[metadata("runtime:medium")]
rust-test-compatibility:
    cd {{rust}} && cargo xtask test-surface tests/compatibility

[metadata("runtime:medium")]
rust-test-api:
    cd {{rust}} && cargo xtask test-surface tests/api

[metadata("runtime:medium")]
rust-test-dialect:
    cd {{rust}} && cargo xtask test-surface tests/dialect

[metadata("runtime:medium")]
rust-test-provider-contract:
    cd {{rust}} && cargo xtask test-surface tests/provider_contract

[metadata("runtime:medium")]
rust-test-distribution:
    cd {{rust}} && cargo xtask test-surface tests/distribution

[metadata("runtime:fast")]
rust-format-check:
    cd {{rust}} && cargo fmt --all --check

[metadata("runtime:medium")]
rust-lint:
    cd {{rust}} && cargo clippy --workspace --all-targets --locked -- -D warnings

[metadata("runtime:fast")]
rust-audit:
    cd {{rust}} && cargo deny check

[metadata("runtime:fast")]
rust-format:
    cd {{rust}} && cargo fmt --all
