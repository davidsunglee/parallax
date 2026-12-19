//! A read delivered page by page: the stream a reader opens, which reads
//! each page when it has handed out every root of the one before.

use std::fmt;
use std::future::{Future, poll_fn};
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};

use parallax_core::{
    AdoptedSelection, Edition, Error, ErrorKind, FetchedGraph, InvalidRoot, ModelSelection, Origin,
    ReadPlan, StreamAfterPage,
};

use crate::checked::{CheckedIter, CheckedSnapshot};
use crate::database::ScopedDatabase;
use crate::read::Query;
use crate::read::sealed::ReadSource;
use crate::snapshot::{Node, Publisher, Representation};
use crate::typed_model::StructIndex;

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
type PendingPage<'r> =
    Pin<Box<dyn Future<Output = (Result<(FetchedGraph, Origin), Error>, ReadPlan)> + Send + 'r>>;

impl<'r> Source<'r> {
    fn reader(&self) -> &dyn ReadSource {
        match self {
            Self::Scope(scope) => scope,
            Self::Borrowed(reader) => *reader,
        }
    }

    /// The page `plan` reads under `adopted`. A scope's page holds a clone
    /// of the scope, which leases a connection for that page alone.
    fn page(
        &self,
        plan: ReadPlan,
        adopted: &Arc<AdoptedSelection<StructIndex>>,
    ) -> PendingPage<'r> {
        let adopted = Arc::clone(adopted);
        match self {
            Self::Scope(scope) => {
                let scope = scope.clone();
                Box::pin(async move {
                    let fetched = scope.fetch(&plan, &adopted).await;
                    (fetched, plan)
                })
            }
            Self::Borrowed(reader) => {
                let reader = *reader;
                Box::pin(async move {
                    let fetched = reader.fetch(&plan, &adopted).await;
                    (fetched, plan)
                })
            }
        }
    }
}

/// A query not yet planned, which the stream plans against the selection it
/// adopts when its first page is read, so that opening a stream reaches
/// nothing and cannot fail.
type Unplanned<'r> =
    Box<dyn FnOnce(&ModelSelection<StructIndex>) -> Result<ReadPlan, Error> + Send + 'r>;

/// The roots of a read, delivered page by page: each `try_next()` hands out
/// the next root, and the one at a page boundary reads the next page first.
/// A stream opened on a scope owns its scope, and one opened in a
/// transaction borrows that transaction's context.
#[must_use = "a stream reads nothing until it is polled"]
pub struct SnapshotStream<'r, R: Representation>(PagedRoots<'r, R>);

/// The roots of a checked read, delivered page by page as a
/// [`SnapshotStream`] delivers them, a root whose stored data contradicts
/// the model as an [`InvalidRoot`] in its place.
#[must_use = "a stream reads nothing until it is polled"]
pub struct CheckedSnapshotStream<'r, R: Representation>(PagedRoots<'r, R>);

/// What both streams read: the source, the page size, the selection the
/// stream adopted on its first poll, and where delivery stands.
struct PagedRoots<'r, R: Representation> {
    source: Source<'r>,
    page_size: usize,
    /// The selection every page reads under, with its statements, from the
    /// first poll until the stream ends or is abandoned.
    adopted: Option<Arc<AdoptedSelection<StructIndex>>>,
    /// That selection's edition, which outlives the statements.
    edition: Option<Edition>,
    state: State<'r, R>,
}

enum State<'r, R: Representation> {
    /// No page read yet, and no selection adopted.
    Unplanned(Unplanned<'r>),
    /// A page whose roots are being handed out, and what follows it.
    Ready {
        roots: CheckedIter<R>,
        after_page: Box<StreamAfterPage<ReadPlan>>,
    },
    /// A page being read.
    Fetching(PendingPage<'r>),
    /// A `try_next()` was dropped while its page was read.
    Abandoned,
    Ended,
}

/// What a stream's poll answers: the next root, invalid or not, `None` once
/// the stream is spent, or the failure that ends it.
type Polled<R> = Poll<Result<Option<Result<Node<R>, InvalidRoot>>, Error>>;

impl<'r, R: Representation> SnapshotStream<'r, R> {
    pub(crate) fn new<Q: Query<Target = R> + 'r>(source: Source<'r>, query: Q) -> Self {
        Self(PagedRoots {
            source,
            page_size: DEFAULT_PAGE_SIZE,
            adopted: None,
            edition: None,
            state: State::Unplanned(Box::new(move |selection| query.into_read_plan(selection))),
        })
    }

    /// The stream reading `count` roots a page, in place of the 1024 it
    /// reads by default. It applies once the stream reads its first page;
    /// pages of no roots are refused there.
    pub fn page_size(self, count: usize) -> Self {
        Self(PagedRoots {
            page_size: count,
            ..self.0
        })
    }

    /// The stream delivering a root whose stored data contradicts the model
    /// as an [`InvalidRoot`] in its place, and carrying on past it.
    pub fn checked(self) -> CheckedSnapshotStream<'r, R> {
        CheckedSnapshotStream(self.0)
    }

    /// The edition of the model selection the stream adopted when its first
    /// page was read, which every page is read under; none before then. It
    /// stays once the stream has ended.
    #[must_use]
    pub fn edition(&self) -> Option<&Edition> {
        self.0.edition.as_ref()
    }

    /// The next root, reading the next page first where the page before is
    /// spent; `None` once the stream is spent.
    ///
    /// # Errors
    ///
    /// The failure of a page's read, after every root of the pages before
    /// it. The failure of the first root that fails, such as one reaching
    /// unequal observations of one logical row, after every root before it.
    /// An [`ErrorKind::InvalidData`] error at a root whose stored data
    /// contradicts the model, after every root before it. An
    /// [`ErrorKind::InvalidData`] error coded
    /// `snapshot-stream-continuation-order-not-total` where two roots stand
    /// at one Continuation Order coordinate, after every root before them.
    /// An [`ErrorKind::Usage`] error coded `stream-abandoned` from the call
    /// after one that was dropped while it read a page. Each is reported
    /// once, and every call after it answers `None`. Each reports the
    /// stream's edition where the stream adopted a selection.
    pub async fn try_next(&mut self) -> Result<Option<Node<R>>, Error> {
        let armed = Armed(&mut self.0);
        poll_fn(|context| refusing(armed.0, context)).await
    }
}

/// The next root `paged` delivers, a stream refusing an invalid root ending
/// at it.
fn refusing<R: Representation>(
    paged: &mut PagedRoots<'_, R>,
    context: &mut Context<'_>,
) -> Poll<Result<Option<Node<R>>, Error>> {
    paged.next_root(context).map(|polled| match polled? {
        Some(Ok(node)) => Ok(Some(node)),
        Some(Err(invalid)) => {
            paged.state = State::Ended;
            paged.release();
            Err(invalid.into())
        }
        None => Ok(None),
    })
}

impl<R: Representation> CheckedSnapshotStream<'_, R> {
    /// The edition of the model selection the stream adopted, as
    /// [`SnapshotStream::edition`] reports it.
    #[must_use]
    pub fn edition(&self) -> Option<&Edition> {
        self.0.edition.as_ref()
    }

    /// The next root, or the invalid root in its place, reading the next
    /// page first where the page before is spent; `None` once the stream is
    /// spent.
    ///
    /// # Errors
    ///
    /// As [`SnapshotStream::try_next`], but for an invalid root, which ends
    /// nothing.
    pub async fn try_next(&mut self) -> Result<Option<Result<Node<R>, InvalidRoot>>, Error> {
        let armed = Armed(&mut self.0);
        poll_fn(|context| armed.0.next_root(context)).await
    }
}

impl<R: Representation> PagedRoots<'_, R> {
    /// Hands out the next root as [`Self::advance`] does, its failure
    /// reporting the stream's edition, and releases the adopted statements
    /// once the stream has ended.
    fn next_root(&mut self, context: &mut Context<'_>) -> Polled<R> {
        let polled = self.advance(context).map(|polled| {
            polled.map_err(|failure| self.edition.iter().fold(failure, Error::with_edition))
        });
        self.release();
        polled
    }

    /// The selection a stream that has read its first page and not yet
    /// ended holds.
    fn held(&self) -> &Arc<AdoptedSelection<StructIndex>> {
        self.adopted.as_ref().unwrap_or_else(|| unreachable!())
    }

    /// Keeps only the edition of the selection an ended or abandoned stream
    /// adopted, dropping the statements rendered for it.
    fn release(&mut self) {
        if matches!(self.state, State::Ended | State::Abandoned) {
            self.adopted = None;
        }
    }

    /// Hands out the next root, reading pages until one holds a root or the
    /// stream ends. The first page adopts the selection every page reads
    /// under.
    fn advance(&mut self, context: &mut Context<'_>) -> Polled<R> {
        loop {
            match std::mem::replace(&mut self.state, State::Ended) {
                State::Unplanned(unplanned) => {
                    let adopted = self.source.reader().adopt();
                    let size = u64::try_from(self.page_size).unwrap_or(u64::MAX);
                    let planned =
                        unplanned(adopted.selection()).and_then(|plan| plan.streamed(size));
                    let page = planned.map(|plan| self.source.page(plan, &adopted));
                    self.edition = Some(adopted.edition().clone());
                    self.adopted = Some(adopted);
                    match page {
                        Ok(page) => self.state = State::Fetching(page),
                        Err(refusal) => return Poll::Ready(Err(refusal)),
                    }
                }
                State::Ready {
                    mut roots,
                    after_page,
                } => {
                    if let Some(root) = roots.next() {
                        self.state = State::Ready { roots, after_page };
                        return Poll::Ready(Ok(Some(root)));
                    }
                    drop(roots);
                    match *after_page {
                        StreamAfterPage::Continues(plan) => {
                            let page = self.source.page(plan, self.held());
                            self.state = State::Fetching(page);
                        }
                        StreamAfterPage::Exhausted => return Poll::Ready(Ok(None)),
                        StreamAfterPage::Fails(failure) => return Poll::Ready(Err(failure)),
                    }
                }
                State::Fetching(mut page) => {
                    let Poll::Ready((fetched, plan)) = page.as_mut().poll(context) else {
                        self.state = State::Fetching(page);
                        return Poll::Pending;
                    };
                    let publisher = Publisher {
                        root: self.source.reader().runtime().id(),
                        selection: self.held().selection(),
                    };
                    let delivered = fetched.map(|(fetched, origin)| {
                        let after_page = fetched.after_page(plan);
                        let (page, failure) =
                            CheckedSnapshot::<R>::prefix(publisher, fetched, origin);
                        (page, failure.map_or(after_page, StreamAfterPage::Fails))
                    });
                    match delivered {
                        Ok((page, after_page)) => {
                            self.state = State::Ready {
                                roots: page.iter(),
                                after_page: Box::new(after_page),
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

    fn is_terminated(&self) -> bool {
        matches!(self.state, State::Ended)
    }

    fn fmt(&self, name: &str, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let state = match &self.state {
            State::Unplanned(_) => "unread",
            State::Ready { .. } => "ready",
            State::Fetching(_) => "reading",
            State::Abandoned => "abandoned",
            State::Ended => "ended",
        };
        formatter
            .debug_struct(name)
            .field("page_size", &self.page_size)
            .field("edition", &self.edition)
            .field("state", &state)
            .finish()
    }
}

/// A `try_next()` under way: dropped while its page is read, it cancels the
/// page and leaves the stream abandoned. A poll through `Stream` cannot tell
/// a dropped poll from a paused one, so only `try_next()` arms this.
struct Armed<'s, 'r, R: Representation>(&'s mut PagedRoots<'r, R>);

impl<R: Representation> Drop for Armed<'_, '_, R> {
    fn drop(&mut self) {
        if matches!(self.0.state, State::Fetching(_)) {
            self.0.state = State::Abandoned;
            self.0.release();
        }
    }
}

/// Polls the same page a `try_next()` reads. A page in flight stays in
/// flight until the stream is polled again or dropped.
impl<R: Representation> futures_core::Stream for SnapshotStream<'_, R> {
    type Item = Result<Node<R>, Error>;

    fn poll_next(self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        refusing(&mut self.get_mut().0, context).map(Result::transpose)
    }
}

impl<R: Representation> futures_core::FusedStream for SnapshotStream<'_, R> {
    fn is_terminated(&self) -> bool {
        self.0.is_terminated()
    }
}

impl<R: Representation> fmt::Debug for SnapshotStream<'_, R> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt("SnapshotStream", formatter)
    }
}

/// Polls the same page a `try_next()` reads, as a [`SnapshotStream`] does.
impl<R: Representation> futures_core::Stream for CheckedSnapshotStream<'_, R> {
    type Item = Result<Result<Node<R>, InvalidRoot>, Error>;

    fn poll_next(self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        self.get_mut().0.next_root(context).map(Result::transpose)
    }
}

impl<R: Representation> futures_core::FusedStream for CheckedSnapshotStream<'_, R> {
    fn is_terminated(&self) -> bool {
        self.0.is_terminated()
    }
}

impl<R: Representation> fmt::Debug for CheckedSnapshotStream<'_, R> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt("CheckedSnapshotStream", formatter)
    }
}
