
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
