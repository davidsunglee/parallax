use std::sync::Arc;

use super::{CallParent, ConnectionOwner, Ending, ObservedActivity, ObservedRoot};
use crate::error::Error;
use crate::execution_lifecycle::event::{
    ExecutionEvent, FlushFinished, FlushOutcome, FlushStarted, FlushTrigger, ReadFinished,
    ReadOutcome, ReadPurpose, ReadStarted, StreamBatchFinished, StreamBatchOutcome,
    StreamBatchStarted,
};
use crate::model::EntityIdentity;
use crate::provenance::ModelEdition;

/// An activity that fetches what one plan reads, on a connection of its own or
/// on one it is lent.
pub(crate) trait FetchActivity {
    /// What its Database Calls run under.
    fn call_parent(&self) -> CallParent<'_>;

    /// What a connection of its own is acquired and released under.
    fn connection_owner(&self) -> ConnectionOwner;

    fn finished<T>(self, result: &Result<T, Error>);
}

pub(crate) struct ReadActivity(Option<ObservedActivity>);

impl ReadActivity {
    pub(crate) const fn unobserved() -> Self {
        Self(None)
    }

    pub(in crate::execution_lifecycle) fn root(
        root: &Arc<ObservedRoot>,
        target: &EntityIdentity,
        purpose: ReadPurpose,
        edition: &ModelEdition,
    ) -> Self {
        Self(ObservedActivity::start(root, None, |envelope| {
            ExecutionEvent::ReadStarted(ReadStarted {
                envelope,
                target,
                purpose,
                edition: Some(edition),
            })
        }))
    }

    pub(super) fn under(
        attempt: Option<&ObservedActivity>,
        target: &EntityIdentity,
        purpose: ReadPurpose,
    ) -> Self {
        Self(attempt.and_then(|attempt| {
            attempt.start_child(|envelope| {
                ExecutionEvent::ReadStarted(ReadStarted {
                    envelope,
                    target,
                    purpose,
                    edition: None,
                })
            })
        }))
    }

    fn finish(&mut self, ending: Ending<'_, ()>) {
        if let Some(read) = self.0.take() {
            read.finish(ending, |envelope, ended| {
                let outcome = ended.map_or_else(ReadOutcome::Failed, |()| ReadOutcome::Completed);
                ExecutionEvent::ReadFinished(ReadFinished { envelope, outcome })
            });
        }
    }
}

impl FetchActivity for ReadActivity {
    fn call_parent(&self) -> CallParent<'_> {
        CallParent::of(self.0.as_ref())
    }

    fn connection_owner(&self) -> ConnectionOwner {
        ConnectionOwner::of(self.0.as_ref())
    }

    fn finished<T>(mut self, result: &Result<T, Error>) {
        self.finish(Ending::of(result));
    }
}

impl Drop for ReadActivity {
    fn drop(&mut self) {
        self.finish(Ending::AsReported);
    }
}

/// The reading of one page of a stream.
pub(crate) struct StreamBatchActivity(Option<ObservedActivity>);

impl StreamBatchActivity {
    pub(super) fn under(stream: Option<&ObservedActivity>) -> Self {
        Self(stream.and_then(|stream| {
            stream.start_child(|envelope| {
                ExecutionEvent::StreamBatchStarted(StreamBatchStarted { envelope })
            })
        }))
    }

    fn finish(&mut self, ending: Ending<'_, ()>) {
        if let Some(batch) = self.0.take() {
            batch.finish(ending, |envelope, ended| {
                let outcome = ended.map_or_else(StreamBatchOutcome::Failed, |()| {
                    StreamBatchOutcome::Completed
                });
                ExecutionEvent::StreamBatchFinished(StreamBatchFinished { envelope, outcome })
            });
        }
    }
}

impl FetchActivity for StreamBatchActivity {
    fn call_parent(&self) -> CallParent<'_> {
        CallParent::of(self.0.as_ref())
    }

    fn connection_owner(&self) -> ConnectionOwner {
        ConnectionOwner::of(self.0.as_ref())
    }

    fn finished<T>(mut self, result: &Result<T, Error>) {
        self.finish(Ending::of(result));
    }
}

impl Drop for StreamBatchActivity {
    fn drop(&mut self) {
        self.finish(Ending::AsReported);
    }
}

pub(crate) struct FlushActivity(Option<ObservedActivity>);

impl FlushActivity {
    pub(super) fn under(attempt: Option<&ObservedActivity>, trigger: FlushTrigger) -> Self {
        Self(attempt.and_then(|attempt| {
            attempt.start_child(|envelope| {
                ExecutionEvent::FlushStarted(FlushStarted { envelope, trigger })
            })
        }))
    }

    /// What the Flush's Database Calls run under.
    pub(crate) fn call_parent(&self) -> CallParent<'_> {
        CallParent::of(self.0.as_ref())
    }

    pub(crate) fn finished(mut self, result: &Result<(), Error>) {
        self.finish(Ending::of(result));
    }

    fn finish(&mut self, ending: Ending<'_, ()>) {
        if let Some(flush) = self.0.take() {
            flush.finish(ending, |envelope, ended| {
                let outcome = ended.map_or_else(FlushOutcome::Failed, |()| FlushOutcome::Completed);
                ExecutionEvent::FlushFinished(FlushFinished { envelope, outcome })
            });
        }
    }
}

impl Drop for FlushActivity {
    fn drop(&mut self) {
        self.finish(Ending::AsReported);
    }
}
