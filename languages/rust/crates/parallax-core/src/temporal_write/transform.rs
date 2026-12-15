//! Coverage Transforms: what one object's composed writes do to its
//! coverage, decided before any coverage is known, and the successors a
//! transform leaves of a milestone it reaches.

use crate::model::MemberPosition;
use crate::value::EntityRow;

/// One object's composed temporal writes: ordered, disjoint Coverage
/// Segments, each assigning members over its extent or destroying the
/// coverage there.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct CoverageTransform {
    segments: Vec<CoverageSegment>,
}

#[derive(Debug, Clone, PartialEq)]
struct CoverageSegment {
    extent: CoverageExtent,
    effect: SegmentEffect,
}

/// Where a segment applies.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CoverageExtent {
    /// Every milestone of the object: a Transaction-Time-only object's one
    /// extent.
    WholeObject,
}

/// What a segment does over its extent.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum SegmentEffect {
    /// Assigns the members the row states, carrying every other.
    Assign(EntityRow),
    /// States the complete writable state the row holds.
    Replace(EntityRow),
    /// Destroys the coverage.
    Destroy,
}

impl SegmentEffect {
    /// The members the effect states, each with its value: none for a
    /// destruction.
    pub(crate) fn into_row(self) -> EntityRow {
        match self {
            Self::Assign(row) | Self::Replace(row) => row,
            Self::Destroy => EntityRow::default(),
        }
    }
}

/// One piece a transform leaves of a milestone it reaches: carried where it
/// assigns nothing, changed by the members `assigned` states otherwise.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Successor<'t> {
    pub(crate) assigned: Option<&'t EntityRow>,
}

/// An assignment composed after a destruction it overlaps, which no write
/// means: no assignment resurrects coverage that is going away.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Incompatible;

impl CoverageTransform {
    /// The transform of a write of a Transaction-Time-only object, which
    /// does `effect` to the whole object.
    pub(crate) fn whole(effect: SegmentEffect) -> Self {
        Self {
            segments: vec![CoverageSegment {
                extent: CoverageExtent::WholeObject,
                effect,
            }],
        }
    }

    /// This transform followed by `later`, in authored order: a later
    /// assignment wins member by member and keeps a replacement one, and a
    /// destruction supersedes what it covers.
    ///
    /// # Errors
    ///
    /// [`Incompatible`] where `later` assigns over coverage this transform
    /// destroys.
    pub(crate) fn followed_by(self, later: Self) -> Result<Self, Incompatible> {
        let composed = self
            .segments
            .into_iter()
            .zip(later.segments)
            .map(|(earlier, later)| {
                let effect = match (earlier.effect, later.effect) {
                    (SegmentEffect::Destroy, SegmentEffect::Destroy) => SegmentEffect::Destroy,
                    (SegmentEffect::Destroy, _) => return Err(Incompatible),
                    (_, SegmentEffect::Destroy) => SegmentEffect::Destroy,
                    (SegmentEffect::Assign(mut held), SegmentEffect::Assign(over)) => {
                        held.overlay(&over);
                        SegmentEffect::Assign(held)
                    }
                    (
                        SegmentEffect::Assign(mut held) | SegmentEffect::Replace(mut held),
                        SegmentEffect::Replace(over),
                    )
                    | (SegmentEffect::Replace(mut held), SegmentEffect::Assign(over)) => {
                        held.overlay(&over);
                        SegmentEffect::Replace(held)
                    }
                };
                Ok(CoverageSegment {
                    extent: earlier.extent,
                    effect,
                })
            })
            .collect::<Result<_, _>>()?;
        Ok(Self { segments: composed })
    }

    /// Whether some segment assigns `member`.
    pub(crate) fn assigns(&self, member: MemberPosition) -> bool {
        self.segments.iter().any(|segment| {
            matches!(
                &segment.effect,
                SegmentEffect::Assign(assigned) | SegmentEffect::Replace(assigned)
                    if assigned.members().contains(member)
            )
        })
    }

    /// Whether the transform destroys every extent it names, as a
    /// termination does.
    pub(crate) fn destroys(&self) -> bool {
        self.segments
            .iter()
            .all(|segment| segment.effect == SegmentEffect::Destroy)
    }

    /// The successors the transform leaves of a milestone it reaches, in
    /// Valid-Time order: none where it destroys the milestone.
    pub(crate) fn successors(&self) -> Vec<Successor<'_>> {
        self.segments
            .iter()
            .filter_map(|segment| match (segment.extent, &segment.effect) {
                (CoverageExtent::WholeObject, SegmentEffect::Destroy) => None,
                (
                    CoverageExtent::WholeObject,
                    SegmentEffect::Assign(assigned) | SegmentEffect::Replace(assigned),
                ) => Some(Successor {
                    assigned: Some(assigned),
                }),
            })
            .collect()
    }
}
