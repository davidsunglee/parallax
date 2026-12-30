//! The requests each temporal profile of a Typed entity admits. The public
//! API tells the profiles apart by type, so a write a profile has no request
//! for is refused here rather than by the API.

use parallax::__private::{
    BitemporalIntervals, ExplicitVersion, FrameworkOwned, KeyFieldType, TransactionTimeIntervals,
    UnversionedNontemporal,
};
use parallax::{
    Amend, AsOf, ConcreteEntity, Entity, Insert, Latest, Node, Replace, StatedTargets, TemporalPin,
    Timestamp, TransactionContext, TypedQuery,
};

use super::objects::{ObjectHandle, Pending};
use crate::corpus::Unassembled;
use crate::perform::write_sequence::Condition;

/// The Valid-Time window a write states.
#[derive(Debug, Clone, Copy, Default)]
pub struct Window {
    pub(super) valid_from: Option<Timestamp>,
    pub(super) until: Option<Timestamp>,
}

impl Window {
    /// The Valid-Time start a bitemporal insertion or stated target needs.
    fn start(self) -> Result<Timestamp, Unassembled> {
        self.valid_from
            .ok_or_else(|| "a bitemporal write states no validFrom".to_owned())
    }

    /// Refuses a window stated for an entity with no Valid Time.
    fn unstated(self) -> Result<(), Unassembled> {
        match self {
            Self {
                valid_from: None,
                until: None,
            } => Ok(()),
            _ => Err("a write states Valid Time its entity does not declare".to_owned()),
        }
    }
}

/// What a write of a stated target does to it.
pub enum Verb<T: Entity> {
    Amend(T::Draft),
    Replace(T),
    Delete,
    Terminate,
}

fn unadmitted<T>(verb: &str) -> Result<T, Unassembled> {
    Err(format!(
        "the entity's temporal profile admits no {verb} in Typed form"
    ))
}

fn awaited<'t>(
    request: impl IntoFuture<Output = Result<(), parallax::Error>, IntoFuture: 't> + 't,
) -> Pending<'t, ()> {
    let request = request.into_future();
    Box::pin(async move { Ok(request.await?) })
}

/// The framework-owned fields of an entity's temporal profile, and with them
/// the requests its reads and writes make. A verb the profile's entities have
/// is implemented, and any other is refused.
pub trait Profile: FrameworkOwned {
    /// Where the read of `node` stood.
    fn pin<T: Entity<FrameworkOwned = Self>>(_: &Node<T>) -> Option<TemporalPin> {
        None
    }

    /// `query` over the current rows, as of `valid_at` on Valid Time where a
    /// write states it.
    fn current<T: Entity<FrameworkOwned = Self>>(
        query: TypedQuery<T, Self::Selection>,
        valid_at: Option<Timestamp>,
    ) -> TypedQuery<T>;

    fn insert<T: ConcreteEntity<FrameworkOwned = Self>>(
        tx: &TransactionContext,
        row: T,
        window: Window,
    ) -> Result<Insert<'_, T>, Unassembled>;

    /// `request` ending before `until`, where a write states an end.
    fn amend<T: ConcreteEntity<FrameworkOwned = Self>>(
        request: Amend<'_, T>,
        until: Option<Timestamp>,
    ) -> Result<Amend<'_, T>, Unassembled> {
        ending(until)?;
        Ok(request)
    }

    /// As [`amend`](Self::amend).
    fn replace<T: ConcreteEntity<FrameworkOwned = Self>>(
        request: Replace<'_, T>,
        until: Option<Timestamp>,
    ) -> Result<Replace<'_, T>, Unassembled> {
        ending(until)?;
        Ok(request)
    }

    fn delete<'t, T: ConcreteEntity<FrameworkOwned = Self>>(
        _: &'t TransactionContext,
        _: &ObjectHandle<T>,
    ) -> Result<Pending<'t, ()>, Unassembled> {
        unadmitted("deletion")
    }

    fn terminate<'t, T: ConcreteEntity<FrameworkOwned = Self>>(
        _: &'t TransactionContext,
        _: &ObjectHandle<T>,
        _: Option<Timestamp>,
    ) -> Result<Pending<'t, ()>, Unassembled> {
        unadmitted("termination")
    }

    /// `verb` of the target `condition` states of the object keyed `key`.
    fn target<T: ConcreteEntity<FrameworkOwned = Self, Key: KeyFieldType>>(
        _: &TransactionContext,
        _: T::Key,
        _: Condition,
        _: Verb<T>,
        _: Window,
    ) -> Result<Pending<'_, ()>, Unassembled> {
        unadmitted("stated target")
    }
}

/// Refuses an end stated for an entity with no Valid Time.
fn ending(until: Option<Timestamp>) -> Result<(), Unassembled> {
    Window {
        valid_from: None,
        until,
    }
    .unstated()
}

impl Profile for UnversionedNontemporal {
    fn current<T: Entity<FrameworkOwned = Self>>(
        query: TypedQuery<T>,
        _: Option<Timestamp>,
    ) -> TypedQuery<T> {
        query
    }

    fn insert<T: ConcreteEntity<FrameworkOwned = Self>>(
        tx: &TransactionContext,
        row: T,
        window: Window,
    ) -> Result<Insert<'_, T>, Unassembled> {
        window.unstated()?;
        Ok(tx.insert(row))
    }

    fn delete<'t, T: ConcreteEntity<FrameworkOwned = Self>>(
        tx: &'t TransactionContext,
        handle: &ObjectHandle<T>,
    ) -> Result<Pending<'t, ()>, Unassembled> {
        Ok(awaited(handle.delete(tx)))
    }
}

impl Profile for ExplicitVersion {
    fn current<T: Entity<FrameworkOwned = Self>>(
        query: TypedQuery<T>,
        _: Option<Timestamp>,
    ) -> TypedQuery<T> {
        query
    }

    fn insert<T: ConcreteEntity<FrameworkOwned = Self>>(
        tx: &TransactionContext,
        row: T,
        window: Window,
    ) -> Result<Insert<'_, T>, Unassembled> {
        window.unstated()?;
        Ok(tx.insert(row))
    }

    fn delete<'t, T: ConcreteEntity<FrameworkOwned = Self>>(
        tx: &'t TransactionContext,
        handle: &ObjectHandle<T>,
    ) -> Result<Pending<'t, ()>, Unassembled> {
        Ok(awaited(handle.delete(tx)))
    }

    fn target<T: ConcreteEntity<FrameworkOwned = Self, Key: KeyFieldType>>(
        tx: &TransactionContext,
        key: T::Key,
        condition: Condition,
        verb: Verb<T>,
        window: Window,
    ) -> Result<Pending<'_, ()>, Unassembled> {
        window.unstated()?;
        let Condition::Version(version) = condition else {
            return unadmitted("Transaction-Time start");
        };
        let target = T::if_version(key, version);
        match verb {
            Verb::Amend(draft) => {
                let edit = target.edit(|assigned| *assigned = draft);
                Ok(awaited(tx.amend(edit)))
            }
            Verb::Replace(row) => Ok(awaited(tx.replace(target.with(row)))),
            Verb::Delete => Ok(awaited(tx.delete(target))),
            Verb::Terminate => unadmitted("termination"),
        }
    }
}

impl Profile for TransactionTimeIntervals {
    fn pin<T: Entity<FrameworkOwned = Self>>(node: &Node<T>) -> Option<TemporalPin> {
        Some(node.temporal_pin())
    }

    fn current<T: Entity<FrameworkOwned = Self>>(
        query: TypedQuery<T>,
        _: Option<Timestamp>,
    ) -> TypedQuery<T> {
        query.tx_time(Latest)
    }

    fn insert<T: ConcreteEntity<FrameworkOwned = Self>>(
        tx: &TransactionContext,
        row: T,
        window: Window,
    ) -> Result<Insert<'_, T>, Unassembled> {
        window.unstated()?;
        Ok(tx.insert(row))
    }

    fn terminate<'t, T: ConcreteEntity<FrameworkOwned = Self>>(
        tx: &'t TransactionContext,
        handle: &ObjectHandle<T>,
        until: Option<Timestamp>,
    ) -> Result<Pending<'t, ()>, Unassembled> {
        ending(until)?;
        Ok(awaited(handle.terminate(tx)))
    }

    fn target<T: ConcreteEntity<FrameworkOwned = Self, Key: KeyFieldType>>(
        tx: &TransactionContext,
        key: T::Key,
        condition: Condition,
        verb: Verb<T>,
        window: Window,
    ) -> Result<Pending<'_, ()>, Unassembled> {
        window.unstated()?;
        let Condition::TxStart(start) = condition else {
            return unadmitted("version");
        };
        let target = T::if_tx_start(key, start);
        match verb {
            Verb::Amend(draft) => {
                let edit = target.edit(|assigned| *assigned = draft);
                Ok(awaited(tx.amend(edit)))
            }
            Verb::Replace(row) => Ok(awaited(tx.replace(target.with(row)))),
            Verb::Terminate => Ok(awaited(tx.terminate(target))),
            Verb::Delete => unadmitted("deletion"),
        }
    }
}

/// `$request` ending before `$until`, where a write states an end.
macro_rules! ending {
    ($request:expr, $until:expr) => {{
        let request = $request;
        match $until {
            Some(end) => request.until(end),
            None => request,
        }
    }};
}

impl Profile for BitemporalIntervals {
    fn pin<T: Entity<FrameworkOwned = Self>>(node: &Node<T>) -> Option<TemporalPin> {
        Some(node.temporal_pin())
    }

    fn current<T: Entity<FrameworkOwned = Self>>(
        query: TypedQuery<T, Self::Selection>,
        valid_at: Option<Timestamp>,
    ) -> TypedQuery<T> {
        let query = query.tx_time(Latest);
        match valid_at {
            Some(instant) => query.valid_time(AsOf(instant)),
            None => query.valid_time(Latest),
        }
    }

    fn insert<T: ConcreteEntity<FrameworkOwned = Self>>(
        tx: &TransactionContext,
        row: T,
        window: Window,
    ) -> Result<Insert<'_, T>, Unassembled> {
        let insert = tx.insert(row).valid_from(window.start()?);
        Ok(ending!(insert, window.until))
    }

    fn amend<T: ConcreteEntity<FrameworkOwned = Self>>(
        request: Amend<'_, T>,
        until: Option<Timestamp>,
    ) -> Result<Amend<'_, T>, Unassembled> {
        Ok(ending!(request, until))
    }

    fn replace<T: ConcreteEntity<FrameworkOwned = Self>>(
        request: Replace<'_, T>,
        until: Option<Timestamp>,
    ) -> Result<Replace<'_, T>, Unassembled> {
        Ok(ending!(request, until))
    }

    fn terminate<'t, T: ConcreteEntity<FrameworkOwned = Self>>(
        tx: &'t TransactionContext,
        handle: &ObjectHandle<T>,
        until: Option<Timestamp>,
    ) -> Result<Pending<'t, ()>, Unassembled> {
        Ok(awaited(ending!(handle.terminate(tx), until)))
    }

    fn target<T: ConcreteEntity<FrameworkOwned = Self, Key: KeyFieldType>>(
        tx: &TransactionContext,
        key: T::Key,
        condition: Condition,
        verb: Verb<T>,
        window: Window,
    ) -> Result<Pending<'_, ()>, Unassembled> {
        let Condition::TxStart(start) = condition else {
            return unadmitted("version");
        };
        let (target, from) = (T::if_tx_start(key, start), window.start()?);
        match verb {
            Verb::Amend(draft) => {
                let edit = target.edit(|assigned| *assigned = draft);
                let amend = tx.amend(edit).valid_from(from);
                Ok(awaited(ending!(amend, window.until)))
            }
            Verb::Replace(row) => {
                let replace = tx.replace(target.with(row)).valid_from(from);
                Ok(awaited(ending!(replace, window.until)))
            }
            Verb::Terminate => {
                let terminate = tx.terminate(target).valid_from(from);
                Ok(awaited(ending!(terminate, window.until)))
            }
            Verb::Delete => unadmitted("deletion"),
        }
    }
}
