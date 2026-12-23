use std::sync::Arc;

use super::{CallParent, ConnectionOwner, Ending, ObservedActivity, ObservedRoot};
use crate::error::Error;
use crate::execution_lifecycle::event::{
    ExecutionEvent, FlushFinished, FlushOutcome, FlushStarted, FlushTrigger, ReadFinished,
    ReadOutcome, ReadPurpose, ReadStarted,
};
use crate::model::EntityIdentity;
use crate::provenance::Edition;

pub(crate) struct ReadActivity(Option<ObservedActivity>);

impl ReadActivity {
    pub(crate) const fn unobserved() -> Self {
        Self(None)
    }

    pub(in crate::execution_lifecycle) fn root(
        root: &Arc<ObservedRoot>,
        target: &EntityIdentity,
        purpose: ReadPurpose,
        edition: &Edition,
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

    /// What the Read's Database Calls run under.
    pub(crate) fn call_parent(&self) -> CallParent<'_> {
        CallParent::of(self.0.as_ref())
    }

    /// What the Read's connection is acquired and released under.
    pub(crate) fn connection_owner(&self) -> ConnectionOwner {
        ConnectionOwner::of(self.0.as_ref())
    }

    pub(crate) fn finished<T>(mut self, result: &Result<T, Error>) {
        self.finish(ending(result));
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

impl Drop for ReadActivity {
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
        self.finish(ending(result));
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

fn ending<T>(result: &Result<T, Error>) -> Ending<'_, ()> {
    match result {
        Ok(_) => Ending::Completed(()),
        Err(failure) => Ending::Failed(failure),
    }
}
