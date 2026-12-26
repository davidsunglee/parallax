use parallax::prelude::*;
use parallax::{AsOf, Latest, TypedQuery};
use parallax_case_runner::api_calls::{ApiCalls, EntityCalls, Row, TypedCalls};

use super::super::models::buffered_sequence::{Memo, SequenceAccount, SequenceSpan, SequenceTag};
use super::instant;

fn memo(row: &Row) -> Result<Option<Memo>, String> {
    let memo = row.object("memo")?.map(|memo| {
        Ok(Memo {
            note: memo.get("note")?,
        })
    });
    memo.transpose()
}

pub fn span_writes() -> TypedCalls {
    ApiCalls::typed().objects(EntityCalls::new(
        |ids| SequenceSpan::filter(|s| s.id.is_in(ids)),
        |row| {
            Ok(SequenceSpan {
                id: row.get("id")?,
                amount: row.get("amount")?,
                label: row.get("label")?,
                memo: memo(row)?,
            })
        },
        |draft, row| {
            row.assign("amount", &mut draft.amount)?;
            row.assign("label", &mut draft.label)?;
            if row.states("memo") {
                draft.memo.set(memo(row)?);
            }
            Ok(())
        },
    ))
}

pub fn account_writes() -> TypedCalls {
    ApiCalls::typed().objects(EntityCalls::new(
        |ids| SequenceAccount::filter(|a| a.id.is_in(ids)),
        |row| {
            Ok(SequenceAccount {
                id: row.get("id")?,
                balance: row.get("balance")?,
                memo: memo(row)?,
            })
        },
        |draft, row| {
            row.assign("balance", &mut draft.balance)?;
            if row.states("memo") {
                draft.memo.set(memo(row)?);
            }
            Ok(())
        },
    ))
}

/// The span `id` as the latest knowledge states what was valid from `at`.
fn span(id: i64, at: &'static str) -> impl Fn() -> TypedQuery<SequenceSpan> {
    move || {
        SequenceSpan::filter(|s| s.id.eq(id))
            .valid_time(AsOf(instant(at)))
            .tx_time(Latest)
    }
}

fn tag(id: i64) -> impl Fn() -> TypedQuery<SequenceTag> {
    move || SequenceTag::filter(|t| t.id.eq(id))
}

const FEBRUARY: &str = "2024-02-01T00:00:00Z";
const MARCH: &str = "2024-03-01T00:00:00Z";
const JUNE: &str = "2024-06-01T00:00:00Z";

pub fn ninth_span_valid_in_march() -> TypedCalls {
    span_writes().read(span(9, MARCH))
}

/// A tag read after a span's evidence flushes the write that used it.
pub fn spans_read_between_tags() -> TypedCalls {
    span_writes()
        .read_step(0, span(1, JUNE))
        .read_step(2, tag(1))
        .read_step(4, tag(2))
        .read_step(6, span(2, MARCH))
        .read_step(7, span(2, JUNE))
        .read_step(8, span(2, FEBRUARY))
        .read_step(10, tag(1))
        .read_step(12, tag(2))
        .read_step(14, span(3, FEBRUARY))
        .read_step(16, tag(1))
}

pub fn each_span_before_its_writes() -> TypedCalls {
    span_writes()
        .read_step(0, span(1, MARCH))
        .read_step(2, span(2, MARCH))
        .read_step(4, span(3, FEBRUARY))
}
