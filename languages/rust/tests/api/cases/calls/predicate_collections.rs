use parallax::Numeric;
use parallax::prelude::*;
use parallax_case_runner::api_calls::{ApiCalls, TypedCalls};

use super::super::models::predicate_collections::Basket;

pub fn a_score_strictly_inside() -> TypedCalls {
    ApiCalls::typed().read(|| Basket::filter(|b| b.scores.any(|s| s.gt(10).and(s.lt(20)))))
}

pub fn a_score_between() -> TypedCalls {
    ApiCalls::typed().read(|| Basket::filter(|b| b.scores.any(|s| s.between(10, 20))))
}

pub fn every_score_over_ten() -> TypedCalls {
    ApiCalls::typed().read(|| Basket::filter(|b| b.scores.all(|s| s.gt(10))))
}

pub fn no_score_over_ten() -> TypedCalls {
    ApiCalls::typed().read(|| Basket::filter(|b| b.scores.none(|s| s.gt(10))))
}

pub fn a_parcel_noting_nothing_urgent() -> TypedCalls {
    ApiCalls::typed()
        .read(|| Basket::filter(|b| b.parcels.any(|p| p.notes.none(|n| n.eq("urgent")))))
}

pub fn a_price_and_a_flag() -> TypedCalls {
    ApiCalls::typed().read(|| {
        Basket::filter(|b| {
            b.prices
                .any(|p| p.ge("2.00".parse::<Numeric>().unwrap()))
                .and(b.flags.any(|f| f.eq(false)))
        })
    })
}

pub fn every_parcel_filled() -> TypedCalls {
    ApiCalls::typed().read(|| Basket::filter(|b| b.parcels.all(|p| p.qty.gt(0))))
}

pub fn ownerless() -> TypedCalls {
    ApiCalls::typed().read(|| Basket::filter(|b| b.owner().not_exists()))
}

pub fn an_untagged_owner() -> TypedCalls {
    ApiCalls::typed().read(|| Basket::filter(|b| b.owner().tags.is_empty()))
}

pub fn a_tagged_owner() -> TypedCalls {
    ApiCalls::typed()
        .read(|| Basket::filter(|b| b.owner().exists().and(b.owner().tags.not_empty())))
}

pub fn an_owner_tagged_with_v_alone() -> TypedCalls {
    ApiCalls::typed().read(|| Basket::filter(|b| b.owner().tags.all(|t| t.starts_with("v"))))
}

pub fn an_owner_managed_by_bob_or_an_undecided_one() -> TypedCalls {
    ApiCalls::typed().read(|| {
        Basket::filter(|b| {
            let manager = b.owner().manager();
            let decided = manager.name.eq("Bob").or(manager.active.is_null());
            b.owner().name.ne("Ada").and(decided)
        })
    })
}

pub fn an_inactive_owner_other_than_cy() -> TypedCalls {
    ApiCalls::typed().read(|| {
        Basket::filter(|b| {
            b.owner()
                .name
                .ne("Cy")
                .and(b.owner().not_exists_where(|o| o.active.eq(true)))
        })
    })
}

pub fn an_owner_whose_baskets_all_end_in_e() -> TypedCalls {
    ApiCalls::typed()
        .read(|| Basket::filter(|b| b.owner().baskets().all(|b| b.label.ends_with("e"))))
}
