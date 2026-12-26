use parallax::prelude::*;
use parallax::{AsOf, History, Latest, TypedQuery};
use parallax_case_runner::api_calls::{ApiCalls, EntityCalls, TypedCalls};

use super::super::models::position::Position;
use super::instant;

/// The writes of a position's rows.
pub fn writes() -> TypedCalls {
    ApiCalls::typed().objects(EntityCalls::new(
        |ids| Position::filter(|p| p.id.is_in(ids)),
        |row| {
            Ok(Position {
                id: row.get("id")?,
                acct_num: row.get("acctNum")?,
                value: row.get("value")?,
            })
        },
        |draft, row| {
            row.assign("acctNum", &mut draft.acct_num)?;
            row.assign("value", &mut draft.value)
        },
    ))
}

/// The first position as the latest knowledge states March's.
fn valid_in_march() -> TypedQuery<Position> {
    Position::filter(|p| p.id.eq(1))
        .valid_time(AsOf(instant("2024-03-01T00:00:00Z")))
        .tx_time(Latest)
}

/// The first position as February knew it.
fn known_in_february() -> TypedQuery<Position> {
    Position::filter(|p| p.id.eq(1))
        .valid_time(Latest)
        .tx_time(AsOf(instant("2024-02-01T00:00:00Z")))
}

pub fn first_valid_in_march() -> TypedCalls {
    writes().read(valid_in_march)
}

pub fn first_known_in_february() -> TypedCalls {
    writes().read(known_in_february)
}

pub fn first_at_each_pin() -> TypedCalls {
    writes()
        .read_step(0, valid_in_march)
        .read_step(1, known_in_february)
}

pub fn history_of_the_first() -> TypedCalls {
    ApiCalls::typed().read(|| {
        Position::filter(|p| p.id.eq(1))
            .valid_time(History)
            .tx_time(History)
    })
}

pub fn first_over_a_range_of_each_dimension() -> TypedCalls {
    ApiCalls::typed().read(|| {
        Position::filter(|p| p.id.eq(1))
            .valid_time(instant("2024-03-01T00:00:00Z")..instant("2024-06-01T00:00:00Z"))
            .tx_time(instant("2024-04-01T00:00:00Z")..instant("2024-05-01T00:00:00Z"))
    })
}
