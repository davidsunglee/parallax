use parallax::prelude::*;
use parallax_case_runner::api_calls::{ApiCalls, EntityCalls, Row, TypedCalls};

use super::super::models::customer::{Address, Customer, Geo, Phone, Point};

fn point(row: &Row) -> Result<Point, String> {
    Ok(Point {
        lat: row.get("lat")?,
        lon: row.get("lon")?,
    })
}

fn geo(row: &Row) -> Result<Geo, String> {
    Ok(Geo {
        country: row.get("country")?,
        elevation: row.get("elevation")?,
        point: row.object("point")?.as_ref().map(point).transpose()?,
    })
}

fn phone(row: &Row) -> Result<Phone, String> {
    Ok(Phone {
        r#type: row.get("type")?,
        number: row.get("number")?,
    })
}

fn address(row: &Row) -> Result<Address, String> {
    Ok(Address {
        street: row.get("street")?,
        city: row.get("city")?,
        geo: row.object("geo")?.as_ref().map(geo).transpose()?,
        phones: row
            .objects("phones")?
            .iter()
            .map(phone)
            .collect::<Result<_, _>>()?,
    })
}

/// The address of a customer's row, none where the row states none.
fn lives_at(row: &Row) -> Result<Option<Address>, String> {
    row.object("address")?.as_ref().map(address).transpose()
}

pub fn writes() -> TypedCalls {
    ApiCalls::typed().objects(EntityCalls::new(
        |ids| Customer::filter(|c| c.id.is_in(ids)),
        |row| {
            Ok(Customer {
                id: row.get("id")?,
                name: row.get("name")?,
                address: lives_at(row)?,
            })
        },
        |draft, row| {
            row.assign("name", &mut draft.name)?;
            if row.states("address") {
                draft.address.set(lives_at(row)?);
            }
            Ok(())
        },
    ))
}

pub fn customers_with_and_without_an_address() -> TypedCalls {
    writes().read(|| Customer::filter(|c| c.id.is_in([301_i64, 302, 303])))
}

pub fn placed() -> TypedCalls {
    ApiCalls::typed().read(|| Customer::filter(|c| c.address.geo.exists()))
}

pub fn unplaced() -> TypedCalls {
    ApiCalls::typed().read(|| Customer::filter(|c| c.address.geo.not_exists()))
}

pub fn higher_than_eight() -> TypedCalls {
    ApiCalls::typed().read(|| Customer::filter(|c| c.address.geo.elevation.gt(8.0)))
}

pub fn lower_than_eight() -> TypedCalls {
    ApiCalls::typed().read(|| Customer::filter(|c| c.address.geo.elevation.lt(8.0)))
}

pub fn between_five_and_twelve_high() -> TypedCalls {
    ApiCalls::typed().read(|| Customer::filter(|c| c.address.geo.elevation.between(5.0, 12.0)))
}

pub fn from_the_north() -> TypedCalls {
    ApiCalls::typed().read(|| Customer::filter(|c| c.address.geo.point.lat.ge(59.9)))
}

pub fn up_to_the_fiftieth_parallel() -> TypedCalls {
    ApiCalls::typed().read(|| Customer::filter(|c| c.address.geo.point.lat.le(50.0)))
}

pub fn with_a_phone() -> TypedCalls {
    ApiCalls::typed().read(|| Customer::filter(|c| c.address.phones.not_empty()))
}

pub fn without_the_number() -> TypedCalls {
    ApiCalls::typed()
        .read(|| Customer::filter(|c| c.address.phones.none(|p| p.number.eq("555-0000"))))
}

pub fn with_a_number_in_a_range() -> TypedCalls {
    ApiCalls::typed().read(|| {
        Customer::filter(|c| {
            c.address
                .phones
                .any(|p| p.number.between("555-0000", "555-1234"))
        })
    })
}

pub fn without_a_country_or_a_phone() -> TypedCalls {
    ApiCalls::typed().read(|| {
        Customer::filter(|c| {
            c.address
                .geo
                .country
                .is_null()
                .and(c.address.phones.is_empty())
        })
        .order_by(|c| c.id.asc())
    })
}
