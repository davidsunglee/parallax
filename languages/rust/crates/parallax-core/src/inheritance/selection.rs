//! Subtype Selection: the concretes a read of one position selects, and an
//! authored narrowing resolved inside the position it narrows.

use std::collections::BTreeSet;
use std::sync::Arc;

use crate::error::{Error, ErrorKind};
use crate::model::{EntityId, EntityIdentity, EntityMetadata, Spelled};

/// A Subtype Selection as a query states it: the entities its alternatives
/// spell, bare or canonical, in any order, which its equality ignores.
/// Resolution against the position it narrows refuses a repeated,
/// overlapping or escaping alternative.
#[derive(Debug, Clone, Eq)]
pub struct SubtypeSelection {
    pub alternatives: Vec<String>,
}

impl PartialEq for SubtypeSelection {
    fn eq(&self, other: &Self) -> bool {
        self.sorted() == other.sorted()
    }
}

impl SubtypeSelection {
    fn sorted(&self) -> Vec<&str> {
        let mut alternatives: Vec<&str> = self.alternatives.iter().map(String::as_str).collect();
        alternatives.sort_unstable();
        alternatives
    }

    /// The entities the alternatives name, of a selection that resolved in
    /// the model of `position`.
    pub(crate) fn identities<'m>(
        &self,
        position: EntityMetadata<'m>,
    ) -> BTreeSet<&'m EntityIdentity> {
        let named = |spelling: &String| spelled(position, spelling).map(|named| named.identity());
        self.alternatives
            .iter()
            .map(|spelling| named(spelling).unwrap_or_else(|error| unreachable!("{error}")))
            .collect()
    }

    /// The selection naming `identities`, entities of `position`'s model,
    /// each canonically.
    pub(crate) fn naming(
        position: EntityMetadata<'_>,
        identities: BTreeSet<&EntityIdentity>,
    ) -> Result<Self, Error> {
        identities
            .into_iter()
            .map(|identity| spelling(position, identity))
            .collect::<Result<_, _>>()
            .map(|alternatives| Self { alternatives })
    }
}

/// The concretes a read of one position selects: every concrete at or
/// below its entity, or those an authored Subtype Selection resolves to.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) struct ConcreteSelection {
    /// The entity the position is declared as.
    pub(crate) entity: EntityId,
    /// The concretes selected, in canonical order.
    pub(crate) concretes: Arc<[EntityId]>,
    /// Whether an authored Subtype Selection chose them: a read of such a
    /// selection tests each row's concrete even where it selects every
    /// concrete of the position.
    pub(crate) authored: bool,
}

impl ConcreteSelection {
    /// Every concrete at or below `entity`.
    pub(crate) fn whole(entity: EntityMetadata<'_>) -> Self {
        Self {
            entity: entity.id(),
            concretes: entity.concretes().map(|concrete| concrete.id()).collect(),
            authored: false,
        }
    }

    /// The concretes an authored Subtype Selection of `entity` resolved to.
    pub(crate) fn authored(entity: EntityMetadata<'_>, concretes: Arc<[EntityId]>) -> Self {
        Self {
            entity: entity.id(),
            concretes,
            authored: true,
        }
    }

    pub(crate) fn admits(&self, concrete: EntityId) -> bool {
        self.concretes.contains(&concrete)
    }
}

/// Where a Subtype Selection narrows, which names the refusal of one that
/// escapes it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Narrowing {
    /// The query's result, a predicate's position or a path root's guard.
    Position,
    /// A relationship's target: inside a quantifier, at a path-targeted
    /// narrow's reached target, or on an Include segment.
    RelationshipTarget,
}

/// The concretes `selection` resolves to inside `position`, whose active
/// effective set is `active`, in canonical order: each alternative's
/// concretes, which no other alternative's may share, and no alternative
/// twice, together naming at least one concrete and none outside `active`.
pub(crate) fn resolve(
    selection: &SubtypeSelection,
    position: EntityMetadata<'_>,
    active: &[EntityId],
    narrowing: Narrowing,
) -> Result<Arc<[EntityId]>, Error> {
    if let Some(repeated) = selection
        .alternatives
        .iter()
        .enumerate()
        .find_map(|(at, spelling)| {
            selection.alternatives[..at]
                .contains(spelling)
                .then_some(spelling)
        })
    {
        return Err(duplicate(repeated));
    }
    let alternatives = selection
        .alternatives
        .iter()
        .map(|spelling| spelled(position, spelling))
        .collect::<Result<Vec<_>, _>>()?;
    if let Some(repeated) = alternatives
        .iter()
        .enumerate()
        .find_map(|(at, alternative)| {
            alternatives[..at]
                .iter()
                .any(|earlier| earlier.id() == alternative.id())
                .then_some(alternative)
        })
    {
        return Err(duplicate(&repeated.identity().to_string()));
    }
    let resolved: Vec<Vec<EntityId>> = alternatives
        .iter()
        .map(|alternative| {
            alternative
                .concretes()
                .map(|concrete| concrete.id())
                .collect()
        })
        .collect();
    for (at, alternative) in alternatives.iter().enumerate() {
        let overlapping = alternatives[..at]
            .iter()
            .zip(&resolved)
            .find(|(_, set)| set.iter().any(|concrete| resolved[at].contains(concrete)));
        if let Some((earlier, _)) = overlapping {
            return Err(Error::new(
                ErrorKind::Usage,
                "subtype-selection-overlapping-alternatives",
                format!(
                    "the Subtype Selection names {} and {}, whose concrete subtypes overlap",
                    earlier.identity(),
                    alternative.identity()
                ),
            ));
        }
    }
    let union: Vec<EntityId> = resolved.into_iter().flatten().collect();
    if union.is_empty() {
        return Err(Error::new(
            ErrorKind::Usage,
            "narrow-empty-effective-set",
            "the Subtype Selection resolves to no concrete subtype",
        ));
    }
    if let Some(&escaping) = union.iter().find(|concrete| !active.contains(concrete)) {
        let (code, place) = match narrowing {
            Narrowing::Position => ("narrow-outside-position", "the position it narrows"),
            Narrowing::RelationshipTarget => (
                "narrow-outside-relationship-target",
                "the relationship target it narrows",
            ),
        };
        return Err(Error::new(
            ErrorKind::Usage,
            code,
            format!(
                "the Subtype Selection reaches {}, which is outside {place}, {}",
                position.entity_by_id(escaping).identity(),
                position.identity()
            ),
        ));
    }
    Ok(active
        .iter()
        .copied()
        .filter(|concrete| union.contains(concrete))
        .collect())
}

/// The most specific entity at or above every concrete in `concretes`,
/// whose fields each of them has: `position` where it selects none.
pub(crate) fn covering<'m>(
    position: EntityMetadata<'m>,
    concretes: &[EntityId],
) -> EntityMetadata<'m> {
    let Some(&first) = concretes.first() else {
        return position;
    };
    std::iter::successors(Some(position.entity_by_id(first)), |entity| {
        entity
            .inheritance()
            .and_then(|inheritance| inheritance.parent())
    })
    .find(|candidate| {
        concretes
            .iter()
            .all(|&concrete| candidate.concretes().any(|held| held.id() == concrete))
    })
    .unwrap_or(position)
}

/// The refusal of a Subtype Selection that names `entity` twice.
fn duplicate(entity: &str) -> Error {
    Error::new(
        ErrorKind::Usage,
        "subtype-selection-duplicate-alternative",
        format!("the Subtype Selection names {entity} more than once"),
    )
}

/// The entity `spelling` names, which a Subtype Selection's alternative
/// must name alone.
fn spelled<'m>(position: EntityMetadata<'m>, spelling: &str) -> Result<EntityMetadata<'m>, Error> {
    match position.spelled(spelling) {
        Spelled::One(entity) => Ok(entity),
        Spelled::Ambiguous => Err(Error::new(
            ErrorKind::Usage,
            "reference-ambiguous-entity-name",
            format!(
                "the Subtype Selection spells {spelling}, which entities of several namespaces share"
            ),
        )),
        Spelled::Unknown => Err(Error::new(
            ErrorKind::Usage,
            "entity-not-in-model",
            format!("the model holds no entity {spelling}, which a Subtype Selection names"),
        )),
    }
}

/// How a document names `identity`, an entity of `position`'s model.
///
/// # Errors
///
/// An entity with no namespace whose name another entity shares has no
/// spelling, since every reference to it is ambiguous.
pub(crate) fn spelling(
    position: EntityMetadata<'_>,
    identity: &EntityIdentity,
) -> Result<String, Error> {
    let spelling = identity.to_string();
    match position.spelled(&spelling) {
        Spelled::One(_) | Spelled::Unknown => Ok(spelling),
        Spelled::Ambiguous => Err(Error::new(
            ErrorKind::Usage,
            "reference-ambiguous-entity-name",
            format!(
                "no document names the entity {spelling}, which has no namespace and shares its \
                 name with an entity of another"
            ),
        )),
    }
}
