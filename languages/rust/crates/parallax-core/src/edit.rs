//! Edits: a write of an edited object states exactly the fields assigned
//! along its derivation, and leaves every other field as stored.

use crate::row::EntityRow;

/// Folds the edit `over` into the write `under` it follows: the write then
/// states every field either states, holding `over`'s value where both do.
pub(crate) fn follow(under: &mut EntityRow, over: &EntityRow) {
    under.overlay(over);
}

/// The whole row `source` holds once `edit` is made of it: each field `edit`
/// assigns, and every other as `source` holds it, its framework-owned ones
/// among them.
pub(crate) fn derived(mut source: EntityRow, edit: &EntityRow) -> EntityRow {
    follow(&mut source, edit);
    source
}
