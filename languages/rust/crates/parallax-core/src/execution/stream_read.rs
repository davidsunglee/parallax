use std::sync::Arc;

use super::{AdoptedSelection, Runtime, StandaloneRead, TxnAttempt};
use crate::error::{Error, ErrorKind};
use crate::execution_lifecycle::StreamActivity;
use crate::provenance::Origin;
use crate::read_delivery::FetchedGraph;
use crate::read_planning::ReadPlan;

/// One stream, which its caller holds from its first page to its end and says
/// the end of. Dropping it instead closes it early.
pub struct StreamRead<'r, X> {
    reader: PageReader<'r, X>,
    activity: StreamActivity,
}

/// What reads a stream's pages.
enum PageReader<'r, X> {
    /// Each on a connection leased for it.
    Standalone(StandaloneRead<X>),
    /// Each on the attempt's connection, after the writes buffered before it.
    Attempt(&'r TxnAttempt<X>, &'r Arc<Runtime<X>>),
}

impl<'r, X> StreamRead<'r, X> {
    pub(super) fn standalone(read: StandaloneRead<X>, activity: StreamActivity) -> Self {
        Self {
            reader: PageReader::Standalone(read),
            activity,
        }
    }

    pub(super) fn of_attempt(
        attempt: &'r TxnAttempt<X>,
        runtime: &'r Arc<Runtime<X>>,
        activity: StreamActivity,
    ) -> Self {
        Self {
            reader: PageReader::Attempt(attempt, runtime),
            activity,
        }
    }

    /// The runtime the stream reads on.
    #[must_use]
    pub fn runtime(&self) -> &Arc<Runtime<X>> {
        match &self.reader {
            PageReader::Standalone(read) => read.runtime(),
            PageReader::Attempt(_, runtime) => runtime,
        }
    }

    /// The selection every page is read under, with its statements.
    #[must_use]
    pub fn adopted_selection(&self) -> &Arc<AdoptedSelection<X>> {
        match &self.reader {
            PageReader::Standalone(read) => read.adopted_selection(),
            PageReader::Attempt(attempt, _) => attempt.adopted_selection(),
        }
    }

    /// What `plan`, a page of the stream, fetches, with the origin its rows
    /// carry. A standalone stream has given the page's connection back by then.
    /// A failure ends the stream, which the caller then says with
    /// [`Self::failed`].
    ///
    /// # Errors
    ///
    /// As [`Runtime::refuse_reentry`], and when no connection could be acquired
    /// or a statement fails. In an attempt, as [`TxnAttempt::read`].
    pub async fn page(&self, plan: &ReadPlan) -> Result<(FetchedGraph, Origin), Error> {
        match &self.reader {
            PageReader::Standalone(read) => read.page(&self.activity, plan).await,
            PageReader::Attempt(attempt, runtime) => {
                attempt.page(runtime, &self.activity, plan).await
            }
        }
    }

    /// Ends the stream after its last root.
    pub fn exhausted(self) {
        self.activity.exhausted();
    }

    /// Ends the stream with `failure`, a page's or that of a root it could not
    /// publish.
    pub fn failed(self, failure: &Error) {
        self.activity.failed(failure);
    }

    /// What a stream fails with once the reading of a page of it was dropped.
    #[must_use]
    pub fn abandonment() -> Error {
        Error::new(
            ErrorKind::Usage,
            "stream-abandoned",
            "the stream was dropped, or a try_next() of it was, while it read a page, so it ended \
             before its last root",
        )
    }
}
