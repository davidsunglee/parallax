from __future__ import annotations

from collections.abc import Callable, Iterator, Mapping
from typing import Protocol

from parallax.core.execution_lifecycle._events import ResultRepresentation
from parallax.core.internal import read_planning
from parallax.core.internal.read_delivery._page import Page
from parallax.core.internal.read_delivery._page_reader import PageResult
from parallax.core.internal.temporal_read import TemporalShape

__all__ = ["Publication", "RootsOf"]


class RootsOf[Origin](Protocol):
    """One lifecycle's publication of the roots one sealed Page carries.

    ``includes`` is the requested Include Path tree. ``ordinal_offset`` is where
    this Page's roots start in the ordered result being published, which is
    nonzero wherever one result spans several Pages. ``origins`` is the origin
    each observed fetched row's value carries, keyed by fetched row index.
    ``milestones`` is the target family's Temporal Shape for a milestone-set
    read, whose roots each stand at their own edge. An ``atomic`` publication
    publishes nothing until every root of the Page has been published.
    """

    def __call__(
        self,
        page: Page,
        includes: read_planning.IncludeTree,
        /,
        *,
        atomic: bool = False,
        ordinal_offset: int = 0,
        origins: Mapping[int, Origin] = ...,
        milestones: TemporalShape | None = None,
    ) -> Iterator[object]: ...


class Publication[Origin, Eager, Paged](Protocol):
    """How one delivery turns its Pages' judged states into lifecycle values.

    Delivery-scoped: a whole-result read or a page uses it once and a stream
    reuses it across every bounded Page, then :attr:`release` drops any
    representation-specific reuse state. Delivery invokes it inside the read or
    stream activity that owns the Page, so no Page outlives the operation that
    read it. Delivery releases it before any terminal failure reaches the
    consumer, including a refused root, so a :attr:`roots_of` iterator may still
    be suspended at the root it last published when :attr:`release` runs.
    :meth:`from_find` and :meth:`from_page` compose :attr:`roots_of` into an
    envelope, so neither is a conversion that could drift from the streamed
    one; ``milestones`` is the target family's Temporal Shape for a
    milestone-set read. ``representation`` is the purpose the activity reports,
    and ``edition`` the Model Edition every published envelope is stamped with.
    """

    @property
    def representation(self) -> ResultRepresentation: ...

    @property
    def roots_of(self) -> RootsOf[Origin]: ...

    @property
    def edition(self) -> str: ...

    @property
    def release(self) -> Callable[[], None]: ...

    def from_find(
        self, result: PageResult[Origin], milestones: TemporalShape | None, /
    ) -> Eager: ...

    def from_page(
        self, result: PageResult[Origin], milestones: TemporalShape | None, /
    ) -> Paged: ...
