//! Coverage Transforms: what one object's composed writes do to its
//! coverage, decided before any coverage is known, and the successors a
//! transform leaves of a milestone it reaches.

use crate::model::MemberPosition;
use crate::temporal_read::{TemporalBound, TemporalInterval, uncovered};
use crate::value::EntityRow;
use crate::value_types::Timestamp;

/// One object's composed temporal writes: ordered, disjoint Coverage
/// Segments, each assigning members over its extent or destroying the
/// coverage there. Outside every segment coverage is carried unchanged.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct CoverageTransform {
    segments: Vec<CoverageSegment>,
}

#[derive(Debug, Clone, PartialEq)]
struct CoverageSegment {
    /// Where the segment applies: a Valid-Time window, or every milestone
    /// of a Transaction-Time-only object where none.
    extent: Option<TemporalInterval>,
    effect: SegmentEffect,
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

    fn assigned(&self) -> Option<&EntityRow> {
        match self {
            Self::Assign(row) | Self::Replace(row) => Some(row),
            Self::Destroy => None,
        }
    }

    /// This effect followed by `later` over the same extent: a later
    /// assignment wins member by member and keeps a replacement one, and a
    /// later replacement or destruction stands alone. Admission refuses an
    /// assignment after a destruction it overlaps.
    fn followed_by(&self, later: &Self) -> Self {
        let overlaid = |held: &EntityRow, over: &EntityRow| {
            let mut held = held.clone();
            held.overlay(over);
            held
        };
        match (self, later) {
            (Self::Assign(held), Self::Assign(over)) => Self::Assign(overlaid(held, over)),
            (Self::Replace(held), Self::Assign(over)) => Self::Replace(overlaid(held, over)),
            _ => later.clone(),
        }
    }
}

/// One piece a transform leaves of a milestone it reaches: its Valid-Time
/// coverage, none on a Transaction-Time-only object, carried where it
/// assigns nothing and changed by the members `assigned` states otherwise.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Successor<'t> {
    pub(crate) coverage: Option<TemporalInterval>,
    pub(crate) assigned: Option<&'t EntityRow>,
}

impl CoverageTransform {
    /// The transform of one write that does `effect` over the Valid-Time
    /// `window`, or to the whole of a Transaction-Time-only object where
    /// none.
    pub(crate) fn over(window: Option<TemporalInterval>, effect: SegmentEffect) -> Self {
        Self {
            segments: vec![CoverageSegment {
                extent: window,
                effect,
            }],
        }
    }

    /// This transform followed by `later`, in authored order: where their
    /// extents overlap, `later`'s effect follows this one's, and outside the
    /// overlap each keeps its own.
    pub(crate) fn followed_by(self, later: Self) -> Self {
        later
            .segments
            .into_iter()
            .fold(self, |composed, segment| composed.then(&segment))
    }

    fn then(self, later: &CoverageSegment) -> Self {
        let Some(window) = later.extent else {
            return Self::over(None, self.segments[0].effect.followed_by(&later.effect));
        };
        let mut composed = Vec::new();
        // Where the part of the window no earlier segment reaches resumes.
        let mut cursor = TemporalBound::At(window.start());
        let rest = |composed: &mut Vec<CoverageSegment>, cursor: TemporalBound| {
            if let Some(stretch) = cursor
                .instant()
                .and_then(|from| TemporalInterval::nonempty(from, window.end()))
            {
                composed.push(CoverageSegment {
                    extent: Some(stretch),
                    effect: later.effect.clone(),
                });
            }
        };
        for segment in self.segments {
            let extent = segment.extent.unwrap_or_else(|| unreachable!());
            let Some(overlap) = extent.intersection(window) else {
                if window.end() <= TemporalBound::At(extent.start()) {
                    rest(&mut composed, cursor);
                    cursor = window.end();
                }
                composed.push(segment);
                continue;
            };
            let piece = |start: Timestamp, end: TemporalBound, effect: SegmentEffect| {
                TemporalInterval::nonempty(start, end).map(|extent| CoverageSegment {
                    extent: Some(extent),
                    effect,
                })
            };
            composed.extend(piece(
                extent.start(),
                TemporalBound::At(window.start()),
                segment.effect.clone(),
            ));
            composed.extend(cursor.instant().and_then(|from| {
                piece(
                    from,
                    TemporalBound::At(overlap.start()),
                    later.effect.clone(),
                )
            }));
            composed.push(CoverageSegment {
                extent: Some(overlap),
                effect: segment.effect.followed_by(&later.effect),
            });
            composed.extend(
                window
                    .end()
                    .instant()
                    .and_then(|end| piece(end, extent.end(), segment.effect.clone())),
            );
            cursor = overlap.end();
        }
        rest(&mut composed, cursor);
        Self {
            segments: joined(composed),
        }
    }

    /// Whether some segment assigns `member`.
    pub(crate) fn assigns(&self, member: MemberPosition) -> bool {
        self.segments.iter().any(|segment| {
            segment
                .effect
                .assigned()
                .is_some_and(|assigned| assigned.members().contains(member))
        })
    }

    /// Whether every segment destroys the coverage it names, as a
    /// termination does.
    pub(crate) fn destroys(&self) -> bool {
        self.segments
            .iter()
            .all(|segment| segment.effect == SegmentEffect::Destroy)
    }

    /// Whether some segment destroys the coverage it names.
    pub(crate) fn destroys_any(&self) -> bool {
        self.segments
            .iter()
            .any(|segment| segment.effect == SegmentEffect::Destroy)
    }

    /// The Valid-Time extent of each segment that destroys the coverage
    /// there.
    pub(crate) fn destroyed(&self) -> impl Iterator<Item = TemporalInterval> + '_ {
        self.segments
            .iter()
            .filter(|segment| segment.effect == SegmentEffect::Destroy)
            .filter_map(|segment| segment.extent)
    }

    /// The Valid-Time window enclosing every segment, from the first's start
    /// to the last's end; none on a Transaction-Time-only object.
    pub(crate) fn window(&self) -> Option<TemporalInterval> {
        let first = self.segments.first()?.extent?;
        let last = self.segments.last()?.extent?;
        Some(TemporalInterval::new(first.start(), last.end()))
    }

    /// The transform with every Valid-Time extent, each starting before
    /// `end`, ended no later than `end`.
    pub(crate) fn clipped(self, end: TemporalBound) -> Self {
        Self {
            segments: self
                .segments
                .into_iter()
                .map(|segment| CoverageSegment {
                    extent: segment
                        .extent
                        .map(|extent| TemporalInterval::new(extent.start(), extent.end().min(end))),
                    ..segment
                })
                .collect(),
        }
    }

    /// Whether some segment states a complete state over its extent.
    pub(crate) fn replaces(&self) -> bool {
        self.segments
            .iter()
            .any(|segment| matches!(segment.effect, SegmentEffect::Replace(_)))
    }

    /// The stretches of each replacing segment's Valid-Time extent that
    /// `coverage` leaves uncovered, in Valid-Time order, each with the
    /// complete state the replacement opens there; none on a
    /// Transaction-Time-only object.
    pub(crate) fn gaps(
        &self,
        coverage: &[TemporalInterval],
    ) -> Vec<(TemporalInterval, &EntityRow)> {
        self.segments
            .iter()
            .filter_map(|segment| match (&segment.effect, segment.extent) {
                (SegmentEffect::Replace(state), Some(extent)) => Some((extent, state)),
                _ => None,
            })
            .flat_map(|(extent, state)| {
                uncovered(coverage.iter().copied(), extent)
                    .into_iter()
                    .map(move |gap| (gap, state))
            })
            .collect()
    }

    /// Whether some segment reaches a milestone covering `coverage`, none
    /// on a Transaction-Time-only object.
    pub(crate) fn reaches(&self, coverage: Option<TemporalInterval>) -> bool {
        self.segments
            .iter()
            .any(|segment| match (segment.extent, coverage) {
                (Some(extent), Some(coverage)) => extent.overlaps(coverage),
                _ => true,
            })
    }

    /// The nonempty pieces a milestone covering `coverage` becomes, in
    /// Valid-Time order, none on a Transaction-Time-only object: carried
    /// outside every segment, changed where one assigns, and absent where
    /// one destroys.
    pub(crate) fn successors(&self, coverage: Option<TemporalInterval>) -> Vec<Successor<'_>> {
        let Some(coverage) = coverage else {
            return self
                .segments
                .iter()
                .filter_map(|segment| segment.effect.assigned())
                .map(|assigned| Successor {
                    coverage: None,
                    assigned: Some(assigned),
                })
                .collect();
        };
        let carried = |start: Timestamp, end: TemporalBound| {
            TemporalInterval::nonempty(start, end).map(|piece| Successor {
                coverage: Some(piece),
                assigned: None,
            })
        };
        let (mut successors, cursor) = self
            .segments
            .iter()
            .filter_map(|segment| {
                let overlap = segment.extent.unwrap_or_else(|| unreachable!());
                overlap
                    .intersection(coverage)
                    .map(|overlap| (overlap, segment.effect.assigned()))
            })
            .fold(
                (Vec::new(), TemporalBound::At(coverage.start())),
                |(mut successors, cursor), (overlap, assigned)| {
                    successors.extend(
                        cursor
                            .instant()
                            .and_then(|from| carried(from, TemporalBound::At(overlap.start()))),
                    );
                    successors.extend(assigned.map(|assigned| Successor {
                        coverage: Some(overlap),
                        assigned: Some(assigned),
                    }));
                    (successors, overlap.end())
                },
            );
        successors.extend(
            cursor
                .instant()
                .and_then(|from| carried(from, coverage.end())),
        );
        successors
    }
}

/// `segments` with each run of adjacent ones that state the same thing
/// joined into one, since successor merging cannot join rows whose members
/// are not known until the database writes them.
fn joined(segments: Vec<CoverageSegment>) -> Vec<CoverageSegment> {
    segments
        .into_iter()
        .fold(Vec::new(), |mut joined: Vec<CoverageSegment>, segment| {
            match (joined.last_mut(), segment.extent) {
                (
                    Some(CoverageSegment {
                        extent: Some(before),
                        effect,
                    }),
                    Some(after),
                ) if *effect == segment.effect && before.meets(after) => {
                    *before = TemporalInterval::new(before.start(), after.end());
                }
                _ => joined.push(segment),
            }
            joined
        })
}
