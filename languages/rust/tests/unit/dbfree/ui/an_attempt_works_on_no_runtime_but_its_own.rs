use std::sync::Arc;

use parallax_core::{
    EntityMetadata, Opening, ReadPlan, ReadPurpose, Runtime, SequencedKey, TxnAttempt,
    WriteEvidence, WriteIntent,
};

fn read(attempt: &TxnAttempt<()>, other: &Arc<Runtime<()>>, plan: ReadPlan) {
    drop(attempt.read(other, &plan, ReadPurpose::Wire, |_, _| Ok(())));
    drop(attempt.stream(other, plan, 1, ReadPurpose::Wire));
}

fn write(
    attempt: &TxnAttempt<()>,
    other: &Arc<Runtime<()>>,
    (entity, opening): (EntityMetadata<'_>, Opening),
    key: SequencedKey<'_>,
    evidence: WriteEvidence<'_>,
) {
    drop(attempt.insert(other, entity, opening));
    drop(attempt.next_key(other, key));
    drop(attempt.write(other, evidence, (None, None), WriteIntent::Delete));
}

fn main() {}
