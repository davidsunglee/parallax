use serde_json::json;

use super::{Violation, check};
use crate::test_support::{package, workspace_of};

const MANIFEST: &str = "[workspace.package]\nrust-version = \"1.100\"\n";

fn toolchain(channel: &str) -> String {
    format!("[toolchain]\nchannel = \"{channel}\"\n")
}

#[test]
fn a_pin_on_the_floor_minor_passes() {
    let members = workspace_of(&[package("xtask", "xtask", &[])]);
    let patch_floor = "[workspace.package]\nrust-version = \"1.100.0\"\n";

    assert_eq!(
        check(&toolchain("1.100.1"), MANIFEST, members.members()),
        Ok(vec![])
    );
    assert_eq!(check(&toolchain("1.100.1"), patch_floor, &[]), Ok(vec![]));
}

#[test]
fn a_pin_above_or_below_the_floor_fails() {
    for channel in ["1.101.0", "1.99.3", "2.100.0"] {
        let violations = check(&toolchain(channel), MANIFEST, &[]).expect("readable inputs");

        assert_eq!(
            violations,
            [Violation::FloorMismatch {
                channel: channel.to_owned(),
                rust_version: "1.100".to_owned()
            }],
            "{channel}"
        );
    }
}

#[test]
fn a_channel_that_is_no_exact_release_fails() {
    for channel in ["stable", "1.100", "nightly-2026-12-01", "1.100.1-beta"] {
        let violations = check(&toolchain(channel), MANIFEST, &[]).expect("readable inputs");

        assert_eq!(
            violations,
            [Violation::ChannelNotPinned {
                channel: channel.to_owned()
            }],
            "{channel}"
        );
    }
}

#[test]
fn a_member_stating_its_own_floor_fails() {
    let mut own = package("parallax-core", "crates/parallax-core", &[]);
    own["rust_version"] = json!("1.85");
    let mut none = package("parallax", "crates/parallax", &[]);
    none["rust_version"] = json!(null);
    let members = workspace_of(&[own, none]);

    let violations =
        check(&toolchain("1.100.1"), MANIFEST, members.members()).expect("readable inputs");

    assert_eq!(
        violations,
        [
            Violation::MemberFloor {
                package: "parallax-core".to_owned(),
                rust_version: Some("1.85".to_owned())
            },
            Violation::MemberFloor {
                package: "parallax".to_owned(),
                rust_version: None
            },
        ]
    );
}

#[test]
fn refuses_an_input_stating_no_version() {
    assert!(check("[toolchain]\n", MANIFEST, &[]).is_err());
    assert!(check(&toolchain("1.100.1"), "[workspace]\n", &[]).is_err());
    assert!(check("not toml [", MANIFEST, &[]).is_err());
}
