use std::sync::Arc;

use parallax_core::{
    AdmittedInsertion, DatabaseRuntime, EntityMetadata, ReadPlan, ReadPurpose, TransactionAttempt,
    WriteEvidence, WriteIntent,
};

fn read(attempt: &TransactionAttempt<()>, other: &Arc<DatabaseRuntime<()>>, plan: ReadPlan) {
    drop(attempt.read(other, &plan, ReadPurpose::Wire, |_, _| Ok(())));
    drop(attempt.stream(other, plan, 1, ReadPurpose::Wire));
}

fn write(
    attempt: &TransactionAttempt<()>,
    other: &Arc<DatabaseRuntime<()>>,
    (entity, insertion): (EntityMetadata<'_>, AdmittedInsertion),
    evidence: WriteEvidence<'_>,
) {
    drop(attempt.insert(other, entity, insertion));
    drop(attempt.next_key(other, entity));
    drop(attempt.write(other, evidence, (None, None), WriteIntent::Delete));
}

fn main() {}
