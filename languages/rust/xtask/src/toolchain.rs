//! `check-toolchain`: the pinned toolchain is a release of the lowest
//! supported compiler's minor, the workspace's `rust-version`, and every
//! member states that same `rust-version`.

use std::error::Error;
use std::fmt;
use std::fs;
use std::process::ExitCode;

use crate::topology::InputError;
use crate::workspace::{Member, Workspace};

const TOOLCHAIN_FILE: &str = "rust-toolchain.toml";
const MANIFEST: &str = "Cargo.toml";

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Violation {
    /// The toolchain file names a channel that is no exact release.
    ChannelNotPinned { channel: String },
    /// The pinned release's major and minor are not the workspace
    /// `rust-version`'s.
    FloorMismatch {
        channel: String,
        rust_version: String,
    },
    /// A member's `rust-version` differs from the workspace's.
    MemberFloor {
        package: String,
        rust_version: Option<String>,
    },
}

impl fmt::Display for Violation {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ChannelNotPinned { channel } => write!(
                formatter,
                "{TOOLCHAIN_FILE} names the channel `{channel}` rather than an exact release"
            ),
            Self::FloorMismatch {
                channel,
                rust_version,
            } => write!(
                formatter,
                "{TOOLCHAIN_FILE} pins `{channel}`, whose minor is not the workspace's rust-version `{rust_version}`"
            ),
            Self::MemberFloor {
                package,
                rust_version,
            } => write!(
                formatter,
                "package `{package}` states the rust-version {} rather than the workspace's",
                rust_version
                    .as_deref()
                    .map_or_else(|| "(none)".to_owned(), |value| format!("`{value}`"))
            ),
        }
    }
}

fn numbers(version: &str) -> Option<Vec<u64>> {
    version.split('.').map(|part| part.parse().ok()).collect()
}

fn string_at<'t>(
    document: &'t toml::Value,
    keys: &[&str],
    file: &str,
) -> Result<&'t str, InputError> {
    keys.iter()
        .try_fold(document, |value, key| value.get(*key))
        .and_then(toml::Value::as_str)
        .ok_or_else(|| InputError::new(format!("{file} states no string `{}`", keys.join("."))))
}

fn parse(text: &str, file: &str) -> Result<toml::Value, InputError> {
    text.parse::<toml::Table>()
        .map(toml::Value::Table)
        .map_err(|error| InputError::new(format!("{file} is unreadable: {error}")))
}

/// What the toolchain file `toolchain`, the workspace manifest `manifest` and
/// the `members` violate.
pub(crate) fn check(
    toolchain: &str,
    manifest: &str,
    members: &[Member],
) -> Result<Vec<Violation>, InputError> {
    let toolchain = parse(toolchain, TOOLCHAIN_FILE)?;
    let manifest = parse(manifest, MANIFEST)?;
    let channel = string_at(&toolchain, &["toolchain", "channel"], TOOLCHAIN_FILE)?;
    let rust_version = string_at(
        &manifest,
        &["workspace", "package", "rust-version"],
        MANIFEST,
    )?;
    let pinned = numbers(channel).filter(|parts| parts.len() == 3);
    let floor = numbers(rust_version).filter(|parts| (2..=3).contains(&parts.len()));
    let release = match (pinned, floor) {
        (None, _) => Some(Violation::ChannelNotPinned {
            channel: channel.to_owned(),
        }),
        (Some(pinned), floor) if floor.as_ref().is_none_or(|floor| floor[..2] != pinned[..2]) => {
            Some(Violation::FloorMismatch {
                channel: channel.to_owned(),
                rust_version: rust_version.to_owned(),
            })
        }
        _ => None,
    };
    let members = members
        .iter()
        .filter(|member| member.rust_version() != Some(rust_version))
        .map(|member| Violation::MemberFloor {
            package: member.name().to_owned(),
            rust_version: member.rust_version().map(str::to_owned),
        });
    Ok(release.into_iter().chain(members).collect())
}

/// Checks the workspace enclosing the current directory.
///
/// # Errors
///
/// When the workspace, its toolchain file or its manifest cannot be read.
pub fn run() -> Result<ExitCode, Box<dyn Error>> {
    let workspace = Workspace::load()?;
    let read = |file: &str| {
        fs::read_to_string(workspace.root().join(file))
            .map_err(|error| format!("cannot read {file}: {error}"))
    };
    let violations = check(
        &read(TOOLCHAIN_FILE)?,
        &read(MANIFEST)?,
        workspace.members(),
    )?;
    Ok(crate::verdict(
        "The pinned toolchain is a release of the workspace's rust-version.",
        "The pinned toolchain and the workspace's rust-version disagree:",
        &violations,
    ))
}

#[cfg(test)]
mod tests {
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
}
