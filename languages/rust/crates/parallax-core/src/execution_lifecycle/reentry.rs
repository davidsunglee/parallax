use std::cell::RefCell;

use crate::provenance::RootId;

thread_local! {
    /// Each Database a lifecycle callback of which is running on this thread,
    /// outermost first: a callback of one may use another, whose callback then
    /// runs inside it.
    static DELIVERING: RefCell<Vec<RootId>> = const { RefCell::new(Vec::new()) };
}

/// Marks this thread as inside a lifecycle callback of one Database. A thread
/// whose locals are already gone runs no operation, and is not marked.
pub(super) struct Delivering;

impl Delivering {
    pub(super) fn enter(database: RootId) -> Self {
        DELIVERING
            .try_with(|delivering| delivering.borrow_mut().push(database))
            .ok();
        Self
    }

    pub(super) fn is_inside(database: RootId) -> bool {
        DELIVERING
            .try_with(|delivering| delivering.borrow().contains(&database))
            .unwrap_or(false)
    }
}

impl Drop for Delivering {
    fn drop(&mut self) {
        DELIVERING
            .try_with(|delivering| delivering.borrow_mut().pop())
            .ok();
    }
}
