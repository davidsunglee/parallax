use parallax::prelude::*;
use parallax::{AsOf, Latest, TypedQuery};
use parallax_case_runner::api_calls::{ApiCalls, EntityCalls, Row, TypedCalls};

use super::super::models::unchanged_milestone::{KeptLog, KeptSpan, Memo};
use super::instant;

fn memo(row: &Row) -> Result<Option<Memo>, String> {
    let memo = row.object("memo")?.map(|memo| {
        Ok(Memo {
            note: memo.get("note")?,
        })
    });
    memo.transpose()
}

pub fn writes() -> TypedCalls {
    let spans = EntityCalls::new(
        |ids| KeptSpan::filter(|s| s.id.is_in(ids)),
        |row| {
            Ok(KeptSpan {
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
    );
    let logs = EntityCalls::new(
        |ids| KeptLog::filter(|l| l.id.is_in(ids)),
        |row| {
            Ok(KeptLog {
                id: row.get("id")?,
                amount: row.get("amount")?,
                memo: memo(row)?,
            })
        },
        |draft, row| {
            row.assign("amount", &mut draft.amount)?;
            if row.states("memo") {
                draft.memo.set(memo(row)?);
            }
            Ok(())
        },
    );
    ApiCalls::typed().objects(spans).objects(logs)
}

fn span(id: i64, at: &'static str) -> impl Fn() -> TypedQuery<KeptSpan> {
    move || {
        KeptSpan::filter(|s| s.id.eq(id))
            .valid_time(AsOf(instant(at)))
            .tx_time(Latest)
    }
}

fn log(id: i64) -> impl Fn() -> TypedQuery<KeptLog> {
    move || KeptLog::filter(|l| l.id.eq(id)).tx_time(Latest)
}

pub fn each_milestone_before_its_amendment() -> TypedCalls {
    writes()
        .read_step(0, span(1, "2024-03-01T00:00:00Z"))
        .read_step(2, span(2, "2024-02-01T00:00:00Z"))
        .read_step(4, log(1))
        .read_step(6, log(2))
        .read_step(8, span(2, "2024-07-01T00:00:00Z"))
}
