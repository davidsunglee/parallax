use std::sync::Arc;

use super::{Ending, ObservedActivity, ObservedRoot, StreamBatchActivity};
use crate::error::Error;
use crate::execution_lifecycle::event::{
    ExecutionEvent, ReadPurpose, StreamFinished, StreamOutcome, StreamStarted,
};
use crate::model::EntityIdentity;
use crate::provenance::ModelEdition;

/// A stream with all its pages. Dropping it says that its caller stopped early.
pub(crate) struct StreamActivity(Option<ObservedActivity>);

impl StreamActivity {
    pub(crate) const fn unobserved() -> Self {
        Self(None)
    }

    pub(in crate::execution_lifecycle) fn root(
        root: &Arc<ObservedRoot>,
        target: &EntityIdentity,
        purpose: ReadPurpose,
        batch_size: u64,
        edition: &ModelEdition,
    ) -> Self {
        Self(ObservedActivity::start(root, None, |envelope| {
            ExecutionEvent::StreamStarted(StreamStarted {
                envelope,
                target,
                purpose,
                batch_size,
                edition: Some(edition),
            })
        }))
    }

    pub(super) fn under(
        attempt: Option<&ObservedActivity>,
        target: &EntityIdentity,
        purpose: ReadPurpose,
        batch_size: u64,
    ) -> Self {
        Self(attempt.and_then(|attempt| {
            attempt.start_child(|envelope| {
                ExecutionEvent::StreamStarted(StreamStarted {
                    envelope,
                    target,
                    purpose,
                    batch_size,
                    edition: None,
                })
            })
        }))
    }

    /// Starts reading the next page.
    pub(crate) fn batch(&self) -> StreamBatchActivity {
        StreamBatchActivity::under(self.0.as_ref())
    }

    pub(crate) fn exhausted(mut self) {
        self.finish(Ending::Completed(StreamOutcome::Exhausted));
    }

    pub(crate) fn failed(mut self, failure: &Error) {
        self.finish(Ending::Failed(failure));
    }

    fn finish(&mut self, ending: Ending<'_, StreamOutcome<'static>>) {
        if let Some(stream) = self.0.take() {
            stream.finish(ending, |envelope, ended| {
                let outcome = ended.unwrap_or_else(StreamOutcome::Failed);
                ExecutionEvent::StreamFinished(StreamFinished { envelope, outcome })
            });
        }
    }
}

impl Drop for StreamActivity {
    fn drop(&mut self) {
        self.finish(Ending::Completed(StreamOutcome::ClosedEarly));
    }
}
