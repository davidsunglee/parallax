//! A read delivered page by page: the stream a reader opens, which reads
//! each page when it has handed out every root of the one before.

use std::fmt;
use std::future::{Future, poll_fn};
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};

use parallax_core::{
    DatabaseRuntime, Error, InvalidRoot, ModelEdition, ModelSelection, ReadPlan, StreamAfterPage,
    StreamRead,
};

use crate::checked::{CheckedIter, CheckedSnapshot};
use crate::database::ScopedDatabase;
use crate::read::sealed::ReadSource;
use crate::read::{Query, ReadOperation};
use crate::snapshot::{Node, Publisher, Representation};
use crate::typed_model::StructIndex;

/// How many roots a stream's page holds when `page_size` sets none.
const DEFAULT_PAGE_SIZE: usize = 1024;

/// What a stream begins its read on: a scope of its own, or the reader it
/// borrows. Public only so that a stream's constructor can name it; the
/// module is private.
pub enum StreamReadSource<'r> {
    Scope(ScopedDatabase),
    Borrowed(&'r (dyn ReadSource + 'r)),
}

impl<'r> StreamReadSource<'r> {
    fn refuse_reentry(&self) -> Result<(), Error> {
        match self {
            Self::Scope(scope) => scope.refuse_reentry(),
            Self::Borrowed(reader) => reader.refuse_reentry(),
        }
    }

    fn begin_read(self) -> Result<ReadOperation<'r>, Error> {
        match self {
            Self::Scope(scope) => scope.standalone_read().map(ReadOperation::Standalone),
            Self::Borrowed(reader) => reader.begin_read(),
        }
    }
}

/// A page read: its roots before the first that fails, and what follows it.
type ReadPage<R> = (CheckedSnapshot<R>, Box<StreamAfterPage<ReadPlan>>);

/// One page in flight, which hands back the stream it is of.
type PendingPage<'r, R> = Pin<
    Box<dyn Future<Output = (Result<ReadPage<R>, Error>, StreamRead<'r, StructIndex>)> + Send + 'r>,
>;

/// The page `plan` reads of `stream`.
fn page<R: Representation>(
    stream: StreamRead<'_, StructIndex>,
    plan: ReadPlan,
) -> PendingPage<'_, R> {
    Box::pin(async move {
        let page = stream.page(&plan).await.map(|(fetched, origin)| {
            let after_page = fetched.after_page(plan);
            let publisher = Publisher {
                root: stream.runtime().id(),
                selection: stream.adopted_selection().selection(),
            };
            let (roots, failure) = CheckedSnapshot::prefix(publisher, fetched, origin);
            let after_page = failure.map_or(after_page, StreamAfterPage::Fails);
            (roots, Box::new(after_page))
        });
        (page, stream)
    })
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

/// What both streams read: the page size, and where delivery stands.
struct PagedRoots<'r, R: Representation> {
    page_size: usize,
    /// The edition of the selection the stream adopted on its first poll,
    /// which outlives the operation that adopted it.
    edition: Option<ModelEdition>,
    state: State<'r, R>,
}

/// Where a stream's delivery stands. The engine's stream, with the selection
/// it adopted and the statements rendered for it, lives until delivery ends,
/// its last page handed out, so an ended or abandoned stream holds none.
enum State<'r, R: Representation> {
    /// No page read yet, and no selection adopted.
    Unread {
        source: StreamReadSource<'r>,
        unplanned: Unplanned<'r>,
    },
    /// A page whose roots are being handed out, and what follows it.
    Ready {
        roots: CheckedIter<R>,
        after_page: Box<StreamAfterPage<ReadPlan>>,
        stream: StreamRead<'r, StructIndex>,
    },
    /// A page being read on `runtime`.
    Fetching {
        page: PendingPage<'r, R>,
        runtime: Arc<DatabaseRuntime<StructIndex>>,
    },
    /// A `try_next()` was dropped while its page was read.
    Abandoned,
    Ended,
}

impl<'r, R: Representation> State<'r, R> {
    /// The page `plan` reads of `stream`, being read.
    fn fetching(stream: StreamRead<'r, StructIndex>, plan: ReadPlan) -> Self {
        Self::Fetching {
            runtime: Arc::clone(stream.runtime()),
            page: page(stream, plan),
        }
    }

    /// Refuses a call inside a lifecycle callback of the Database the stream
    /// may still read.
    fn refuse_reentry(&self) -> Result<(), Error> {
        match self {
            Self::Unread { source, .. } => source.refuse_reentry(),
            Self::Ready { stream, .. } => stream.runtime().refuse_reentry(),
            Self::Fetching { runtime, .. } => runtime.refuse_reentry(),
            Self::Abandoned | Self::Ended => Ok(()),
        }
    }
}

/// What a stream's poll answers: the next root, `None` once the stream is
/// spent, or the failure that ends it.
type Polled<T> = Poll<Result<Option<T>, Error>>;

impl<'r, R: Representation> SnapshotStream<'r, R> {
    pub(crate) fn new<Q: Query<Target = R> + 'r>(source: StreamReadSource<'r>, query: Q) -> Self {
        Self(PagedRoots {
            page_size: DEFAULT_PAGE_SIZE,
            edition: None,
            state: State::Unread {
                source,
                unplanned: Box::new(move |selection| query.into_read_plan(selection)),
            },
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
    pub fn edition(&self) -> Option<&ModelEdition> {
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
    /// after one that was dropped while it read a page, and one coded
    /// `lifecycle-reentered` from a call inside a lifecycle callback of the
    /// stream's own Database. Each is reported once, and every call after it
    /// answers `None`. Each reports the stream's edition where the stream
    /// adopted a selection.
    ///
    /// [`ErrorKind::InvalidData`]: parallax_core::ErrorKind::InvalidData
    /// [`ErrorKind::Usage`]: parallax_core::ErrorKind::Usage
    pub async fn try_next(&mut self) -> Result<Option<Node<R>>, Error> {
        self.0.refuse_reentry()?;
        let armed = Armed(&mut self.0);
        poll_fn(|context| armed.0.next_root(context, valid)).await
    }
}

/// What an ordinary stream hands out of a root: an invalid one ends it.
fn valid<R: Representation>(root: Result<Node<R>, InvalidRoot>) -> Result<Node<R>, Error> {
    root.map_err(Error::from)
}

impl<R: Representation> CheckedSnapshotStream<'_, R> {
    /// The edition of the model selection the stream adopted, as
    /// [`SnapshotStream::edition`] reports it.
    #[must_use]
    pub fn edition(&self) -> Option<&ModelEdition> {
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
        self.0.refuse_reentry()?;
        let armed = Armed(&mut self.0);
        poll_fn(|context| armed.0.next_root(context, Ok)).await
    }
}

impl<'r, R: Representation> PagedRoots<'r, R> {
    /// Refuses a call inside a lifecycle callback of the stream's own
    /// Database, which closes the stream.
    fn refuse_reentry(&mut self) -> Result<(), Error> {
        self.state.refuse_reentry().map_err(|refusal| {
            self.state = State::Ended;
            self.stamped(refusal)
        })
    }

    /// `failure` reporting the stream's edition, where it adopted one.
    fn stamped(&self, failure: Error) -> Error {
        self.edition.iter().fold(failure, Error::with_edition)
    }

    /// Ends `stream` with `failure`, which then reports the stream's edition.
    fn failed(&self, stream: StreamRead<'r, StructIndex>, failure: Error) -> Error {
        let failure = self.stamped(failure);
        stream.failed(&failure);
        failure
    }

    /// Hands out what `accept` makes of the next root, reading pages until one
    /// holds a root or the stream ends. A root it refuses ends the stream. A
    /// failure reports the stream's edition.
    fn next_root<T>(
        &mut self,
        context: &mut Context<'_>,
        accept: impl Fn(Result<Node<R>, InvalidRoot>) -> Result<T, Error>,
    ) -> Polled<T> {
        loop {
            match std::mem::replace(&mut self.state, State::Ended) {
                State::Unread { source, unplanned } => {
                    let operation = source.begin_read()?;
                    self.edition = Some(operation.edition().clone());
                    let size = u64::try_from(self.page_size).unwrap_or(u64::MAX);
                    let plan = operation.plan(unplanned)?;
                    let (stream, first) = operation
                        .stream(plan, size, R::PURPOSE)
                        .map_err(|refusal| self.stamped(refusal))?;
                    self.state = State::fetching(stream, first);
                }
                State::Ready {
                    mut roots,
                    after_page,
                    stream,
                } => {
                    match roots.next().map(&accept) {
                        Some(Ok(accepted)) => {
                            self.state = State::Ready {
                                roots,
                                after_page,
                                stream,
                            };
                            return Poll::Ready(Ok(Some(accepted)));
                        }
                        Some(Err(refusal)) => {
                            return Poll::Ready(Err(self.failed(stream, refusal)));
                        }
                        None => {}
                    }
                    drop(roots);
                    match *after_page {
                        StreamAfterPage::Continues(plan) => {
                            self.state = State::fetching(stream, plan);
                        }
                        StreamAfterPage::Exhausted => {
                            stream.exhausted();
                            return Poll::Ready(Ok(None));
                        }
                        StreamAfterPage::Fails(failure) => {
                            return Poll::Ready(Err(self.failed(stream, failure)));
                        }
                    }
                }
                State::Fetching { mut page, runtime } => {
                    let Poll::Ready((read, stream)) = page.as_mut().poll(context) else {
                        self.state = State::Fetching { page, runtime };
                        return Poll::Pending;
                    };
                    let (roots, after_page) = match read {
                        Ok(read) => read,
                        Err(failure) => return Poll::Ready(Err(self.failed(stream, failure))),
                    };
                    self.state = State::Ready {
                        roots: roots.iter(),
                        after_page,
                        stream,
                    };
                }
                State::Abandoned => {
                    let abandoned = StreamRead::<StructIndex>::abandonment();
                    return Poll::Ready(Err(self.stamped(abandoned)));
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
            State::Unread { .. } => "unread",
            State::Ready { .. } => "ready",
            State::Fetching { .. } => "reading",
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
        if matches!(self.0.state, State::Fetching { .. }) {
            self.0.state = State::Abandoned;
        }
    }
}

/// Polls the same page a `try_next()` reads. A page in flight stays in
/// flight until the stream is polled again or dropped.
impl<R: Representation> futures_core::Stream for SnapshotStream<'_, R> {
    type Item = Result<Node<R>, Error>;

    fn poll_next(self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        let paged = &mut self.get_mut().0;
        paged.refuse_reentry()?;
        paged.next_root(context, valid).map(Result::transpose)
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
        let paged = &mut self.get_mut().0;
        paged.refuse_reentry()?;
        paged.next_root(context, Ok).map(Result::transpose)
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
