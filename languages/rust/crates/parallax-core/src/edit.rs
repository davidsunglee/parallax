//! Edits: a write of an edited object states exactly the members assigned
//! along its derivation, and leaves every other member as stored.

use crate::value::EntityRow;

/// Folds the edit `over` into the write `under` it follows: the write then
/// states every member either states, holding `over`'s value where both do.
pub(crate) fn follow(under: &mut EntityRow, over: &EntityRow) {
    under.overlay(over);
}
