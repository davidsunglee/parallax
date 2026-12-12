//! The concrete-subtype write protocol: the names a write to a family
//! member may carry, judged before what those names resolve to, and the
//! concrete target every write names.

use std::collections::BTreeSet;

use super::WIRE_TYPE_KEY;
use crate::error::{Error, ErrorKind};
use crate::model::EntityMetadata;

/// The handles of a family's tag no write may carry beside its tag column.
const METADATA_NAMES: [&str; 3] = ["tag", "tagValue", WIRE_TYPE_KEY];

/// Judges a write to `entity` as a family member: the names `stated` gives,
/// where the write states members, keyless, then metadata, then sibling
/// members, and then whether `entity` is concrete. A name the family
/// declares nowhere is left for member resolution to refuse. An entity
/// outside a family passes.
pub(crate) fn judge_write(
    entity: EntityMetadata<'_>,
    stated: Option<&[&str]>,
) -> Result<(), Error> {
    let Some(placement) = entity.placement() else {
        return Ok(());
    };
    let refused = |code, why: String| {
        Error::new(
            ErrorKind::Usage,
            code,
            format!("{}: {why}", entity.identity()),
        )
    };
    if let Some(stated) = stated {
        let key = entity.primary_key().name();
        if !stated.contains(&key) {
            return Err(refused(
                "subtype-write-set-based-unsupported",
                format!(
                    "the write carries no key {key}, so it would select its rows by a predicate, \
                     which no write to an inheritance family does"
                ),
            ));
        }
        let tag_column = placement.tag_column();
        let metadata: BTreeSet<&str> = stated
            .iter()
            .copied()
            .filter(|name| METADATA_NAMES.contains(name) || Some(*name) == tag_column)
            .collect();
        if !metadata.is_empty() {
            return Err(refused(
                "subtype-write-metadata-field",
                format!(
                    "the write carries {metadata:?}, which the framework derives and no write \
                     states"
                ),
            ));
        }
        let declared: BTreeSet<&str> = placement.family().flat_map(names).collect();
        let candidates: BTreeSet<&str> = stated
            .iter()
            .copied()
            .filter(|name| declared.contains(name))
            .collect();
        if !placement
            .concretes()
            .any(|concrete| candidates.is_subset(&names(concrete)))
        {
            return Err(refused(
                "subtype-write-sibling-attribute",
                format!(
                    "no concrete subtype at or below it accepts every member of {candidates:?}: \
                     a write carries the members of one concrete subtype's ancestry alone"
                ),
            ));
        }
    }
    if !placement.is_concrete() {
        return Err(refused(
            "abstract-write-target",
            "it is abstract, and a write names a concrete subtype".to_owned(),
        ));
    }
    Ok(())
}

/// The names a write to `entity` may carry where it is concrete: its
/// ancestry's attributes and value objects.
fn names(entity: EntityMetadata<'_>) -> BTreeSet<&str> {
    entity
        .attributes()
        .map(|attribute| attribute.name())
        .chain(
            entity
                .value_objects()
                .map(|value_object| value_object.name()),
        )
        .collect()
}
