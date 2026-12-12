//! A read delivered page by page: the stream a reader opens, which reads
//! each page when it has handed out every root of the one before.

use std::fmt;
use std::future::{Future, poll_fn};
use std::pin::Pin;
use std::task::{Context, Poll};

use parallax_core::{Error, ErrorKind, FetchedGraph, Origin, ReadPlan, StreamAfterPage};

use crate::database::{Root, ScopedDatabase};
use crate::read::Query;
use crate::read::sealed::ReadSource;
use crate::snapshot::{Node, NodeIter, Representation, Snapshot};

/// How many roots a stream's page holds when `page_size` sets none.
const DEFAULT_PAGE_SIZE: usize = 1024;

/// What a stream reads its pages through: a scope of its own, or the
/// transaction context it borrows. Public only so that the read trait's
/// hidden items can name it; the module is private.
pub enum Source<'r> {
    Scope(ScopedDatabase),
    Borrowed(&'r (dyn ReadSource + 'r)),
}

/// One page in flight, which answers with the plan it read so that the
/// page after it can continue from that plan.
type PageFuture<'r> =
    Pin<Box<dyn Future<Output = (Result<(FetchedGraph, Origin), Error>, ReadPlan)> + Send + 'r>>;

impl<'r> Source<'r> {
    fn root(&self) -> &Root {
        match self {
            Self::Scope(scope) => scope.root(),
            Self::Borrowed(reader) => reader.root(),
        }
    }

    /// The page `plan` reads. A scope's page holds a clone of the scope,
    /// which leases a connection for that page alone.
    fn page(&self, plan: ReadPlan) -> PageFuture<'r> {
        match self {
            Self::Scope(scope) => {
                let scope = scope.clone();
                Box::pin(async move {
                    let fetched = scope.fetch(&plan).await;
                    (fetched, plan)
                })
            }
            Self::Borrowed(reader) => {
                let reader = *reader;
                Box::pin(async move {
                    let fetched = reader.fetch(&plan).await;
                    (fetched, plan)
                })
            }
        }
    }
}

/// A query not yet planned, which the stream plans when its first page is
/// read, so that opening a stream reaches nothing and cannot fail.
type Unplanned<'r> = Box<dyn FnOnce(&Root) -> Result<ReadPlan, Error> + Send + 'r>;

/// The roots of a read, delivered page by page: each `try_next()` hands out
/// the next root, and the one at a page boundary reads the next page first.
/// A stream opened on a scope owns its scope, and one opened in a
/// transaction borrows that transaction's context.
#[must_use = "a stream reads nothing until it is polled"]
pub struct SnapshotStream<'r, R: Representation> {
    source: Source<'r>,
    page_size: usize,
    state: State<'r, R>,
}

enum State<'r, R: Representation> {
    /// No page read yet.
    Unplanned(Unplanned<'r>),
    /// A page whose roots are being handed out, and what follows it.
    Ready {
        roots: NodeIter<R>,
        after_page: StreamAfterPage<ReadPlan>,
    },
    /// A page being read.
    Fetching(PageFuture<'r>),
    /// A `try_next()` was dropped while its page was read.
    Abandoned,
    Ended,
}

impl<'r, R: Representation> SnapshotStream<'r, R> {
    pub(crate) fn new<Q: Query<Target = R> + 'r>(source: Source<'r>, query: Q) -> Self {
        Self {
            source,
            page_size: DEFAULT_PAGE_SIZE,
            state: State::Unplanned(Box::new(move |root| query.into_read_plan(root))),
        }
    }

    /// The stream reading `count` roots a page, in place of the 1024 it
    /// reads by default. It applies once the stream reads its first page;
    /// pages of no roots are refused there.
    pub fn page_size(self, count: usize) -> Self {
        Self {
            page_size: count,
            ..self
        }
    }

    /// The next root, reading the next page first where the page before is
    /// spent; `None` once the stream is spent.
    ///
    /// # Errors
    ///
    /// The failure of the page being read, after every root before it. An
    /// [`ErrorKind::InvalidData`] error coded
    /// `snapshot-stream-continuation-order-not-total` where two roots stand
    /// at one Continuation Order coordinate, after every root before them.
    /// An [`ErrorKind::Usage`] error coded `stream-abandoned` from the call
    /// after one that was dropped while it read a page. Each is reported
    /// once, and every call after it answers `None`.
    pub async fn try_next(&mut self) -> Result<Option<Node<R>>, Error> {
        let armed = Armed(self);
        poll_fn(|context| armed.0.advance(context)).await
    }

    /// Hands out the next root, reading pages until one holds a root or the
    /// stream ends.
    fn advance(&mut self, context: &mut Context<'_>) -> Poll<Result<Option<Node<R>>, Error>> {
        loop {
            match std::mem::replace(&mut self.state, State::Ended) {
                State::Unplanned(unplanned) => {
                    let size = u64::try_from(self.page_size).unwrap_or(u64::MAX);
                    match unplanned(self.source.root()).and_then(|plan| plan.streamed(size)) {
                        Ok(plan) => self.state = State::Fetching(self.source.page(plan)),
                        Err(refusal) => return Poll::Ready(Err(refusal)),
                    }
                }
                State::Ready {
                    mut roots,
                    after_page,
                } => {
                    if let Some(node) = roots.next() {
                        self.state = State::Ready { roots, after_page };
                        return Poll::Ready(Ok(Some(node)));
                    }
                    drop(roots);
                    match after_page {
                        StreamAfterPage::Continues(plan) => {
                            self.state = State::Fetching(self.source.page(plan));
                        }
                        StreamAfterPage::Exhausted => return Poll::Ready(Ok(None)),
                        StreamAfterPage::StoppedAtTie(refusal) => {
                            return Poll::Ready(Err(refusal));
                        }
                    }
                }
                State::Fetching(mut page) => {
                    let Poll::Ready((fetched, plan)) = page.as_mut().poll(context) else {
                        self.state = State::Fetching(page);
                        return Poll::Pending;
                    };
                    let published = fetched.and_then(|(fetched, origin)| {
                        let after_page = fetched.after_page(plan);
                        Snapshot::<R>::publish(self.source.root(), fetched, origin)
                            .map(|page| (page, after_page))
                    });
                    match published {
                        Ok((page, after_page)) => {
                            self.state = State::Ready {
                                roots: page.iter(),
                                after_page,
                            };
                        }
                        Err(failure) => return Poll::Ready(Err(failure)),
                    }
                }
                State::Abandoned => {
                    return Poll::Ready(Err(Error::new(
                        ErrorKind::Usage,
                        "stream-abandoned",
                        "a try_next() of this stream was dropped while it read a page, so the \
                         stream ended before its last root",
                    )));
                }
                State::Ended => return Poll::Ready(Ok(None)),
            }
        }
    }
}

/// A `try_next()` under way: dropped while its page is read, it cancels the
/// page and leaves the stream abandoned. A poll through `Stream` cannot tell
/// a dropped poll from a paused one, so only `try_next()` arms this.
struct Armed<'s, 'r, R: Representation>(&'s mut SnapshotStream<'r, R>);

impl<R: Representation> Drop for Armed<'_, '_, R> {
    fn drop(&mut self) {
        if matches!(self.0.state, State::Fetching(_)) {
            self.0.state = State::Abandoned;
        }
    }
}

/// Polls the same page a `try_next()` reads. A page in flight stays in
/// flight until the stream is polled again or dropped.
impl<R: Representation> futures_core::Stream for SnapshotStream<'_, R> {
    type Item = Result<Node<R>, Error>;

    fn poll_next(self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        self.get_mut().advance(context).map(Result::transpose)
    }
}

impl<R: Representation> futures_core::FusedStream for SnapshotStream<'_, R> {
    fn is_terminated(&self) -> bool {
        matches!(self.state, State::Ended)
    }
}

impl<R: Representation> fmt::Debug for SnapshotStream<'_, R> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let state = match &self.state {
            State::Unplanned(_) => "unread",
            State::Ready { .. } => "ready",
            State::Fetching(_) => "reading",
            State::Abandoned => "abandoned",
            State::Ended => "ended",
        };
        formatter
            .debug_struct("SnapshotStream")
            .field("page_size", &self.page_size)
            .field("state", &state)
            .finish()
    }
}
