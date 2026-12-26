use parallax::__private::authored_query;
use parallax::prelude::*;
use parallax::{
    AsOf, History, Latest, ModelSelection, Numeric, Query, Timestamp, TypedQuery, prepare_model,
};
use parallax_postgres::PostgresBinding;
use parallax_yaml_json::{JsonValue, parse_yaml, to_value};

use super::document;
use crate::grade::canonical;
use crate::perform::object_query;

#[derive(Entity)]
#[parallax(namespace = "kennel", table = "owner")]
#[parallax(one_to_many(animals: Animal, join(id = owner_id), order_by(id)))]
#[parallax(many_to_one(favorite: Animal, join(favorite_id = id)))]
struct Owner {
    #[parallax(primary_key)]
    id: i64,
    name: String,
    favorite_id: Option<i64>,
    nicknames: Vec<String>,
    address: Address,
    phones: Vec<Phone>,
}

#[derive(ValueObject)]
struct Address {
    city: String,
    geo: Option<Geo>,
}

#[derive(ValueObject)]
struct Geo {
    elevation: Option<f64>,
}

#[derive(ValueObject)]
struct Phone {
    number: String,
    #[parallax(numeric(6, 2))]
    fee: Numeric,
}

#[derive(Entity)]
#[parallax(namespace = "kennel", table = "animal")]
#[parallax(strategy = table_per_hierarchy, tag(column = "kind"))]
#[parallax(variants(Cat, Dog))]
#[parallax(reverse_of(owner: Owner.animals))]
struct Animal {
    #[parallax(primary_key)]
    id: i64,
    owner_id: Option<i64>,
    name: String,
}

#[derive(Entity)]
#[parallax(namespace = "kennel", tag_value = "dog")]
struct Dog {
    #[parallax(parent)]
    animal: Animal,
    bark: Option<i32>,
}

#[derive(Entity)]
#[parallax(namespace = "kennel", tag_value = "cat")]
struct Cat {
    #[parallax(parent)]
    animal: Animal,
    indoor: Option<bool>,
}

#[derive(Entity)]
#[parallax(namespace = "kennel", table = "price", temporality = bitemporal)]
struct Price {
    #[parallax(primary_key)]
    id: i64,
    #[parallax(numeric(12, 4))]
    amount: Numeric,
    ratio: f32,
}

/// The model of every entity here, and its one selection.
struct Kennel {
    model: TypedModel,
    selection: ModelSelection<TypedModel>,
}

impl Kennel {
    fn new() -> Self {
        let model = TypedModel::builder()
            .entity::<Owner>()
            .entity::<Animal>()
            .entity::<Dog>()
            .entity::<Cat>()
            .entity::<Price>()
            .build()
            .unwrap();
        let binding = PostgresBinding::default().default_schema("px");
        let selection = prepare_model(model.clone(), binding, "a").unwrap();
        Self { model, selection }
    }

    fn spelled(&self, query: impl Query) -> Result<JsonValue, String> {
        let (entity, query) = authored_query(&self.selection, query).unwrap();
        document(self.model.domain_model(), entity.identity(), query)
    }

    /// Whether the runner spells the query `author` answers as the public export
    /// writes it.
    fn assert_agrees<Q: Query>(&self, author: impl Fn() -> Q) {
        let exported = self.selection.wire_query(author()).unwrap();
        assert_eq!(
            canonical(&self.spelled(author()).unwrap()),
            canonical(&to_value(&exported).unwrap())
        );
    }
}

#[test]
fn each_typed_predicate_is_spelled_as_the_public_export_writes_it() {
    let kennel = Kennel::new();
    let authors: [fn() -> TypedQuery<Owner>; 15] = [
        Owner::all,
        || Owner::filter(|o| o.favorite_id.is_null().and(o.favorite_id.is_not_null())),
        || Owner::filter(|o| o.name.ignoring_case().like("a%")),
        || Owner::filter(|o| o.id.between(1, 9).not()),
        || Owner::filter(|o| o.id.gt(1).or(o.id.lt(0)).and(o.name.ne("Ada"))),
        || Owner::filter(|o| o.id.is_in([3_i64, 1, 3]).or(o.id.not_in([2_i64]))),
        || Owner::filter(|o| o.address.city.starts_with("O")),
        || {
            Owner::filter(|o| {
                o.address
                    .geo
                    .elevation
                    .ge(-0.0)
                    .or(o.address.geo.not_exists())
            })
        },
        || Owner::filter(|o| o.nicknames.any(|name| name.eq("Lovelace"))),
        || {
            Owner::filter(|o| {
                o.phones
                    .none(|phone| phone.fee.eq("1.5".parse::<Numeric>().unwrap()))
            })
        },
        || Owner::filter(|o| o.animals().all(|animal| animal.name.eq("Rex"))),
        || Owner::filter(|o| o.animals().any(|a| a.owner().exists_where(|o| o.id.eq(1)))),
        || Owner::filter(|o| o.favorite().not_exists().or(o.favorite().name.eq("Rex"))),
        || Owner::filter(|o| o.favorite().is_a::<Cat>()),
        || {
            Owner::filter(|o| {
                o.favorite()
                    .is_a_where::<Dog>(|dog| dog.bark.gt(3).and(dog.id.gt(1)))
            })
        },
    ];
    for author in authors {
        kennel.assert_agrees(author);
    }
    kennel.assert_agrees(|| {
        Animal::filter(|a| a.is_a_where::<Dog>(|d| d.bark.gt(3).and(d.name.eq("Rex"))))
    });
}

#[test]
fn a_literal_an_order_and_an_include_set_are_spelled_as_the_public_export_writes_them() {
    let kennel = Kennel::new();
    let animals = || {
        Animal::all()
            .order_by(|a| {
                (
                    a.name.desc(),
                    a.owner_id.asc().nulls_first(),
                    a.id.asc().nulls_last(),
                )
            })
            .limit(3)
    };
    kennel.assert_agrees(animals);
    kennel.assert_agrees(|| {
        animals()
            .include_for::<Dog>(|d| d.owner().favorite().narrow::<Cat>())
            .include_for::<Dog>(|d| d.owner())
            .include(|a| a.owner().favorite())
            .include(|a| a.owner().animals())
            .include(AnimalFields::owner)
            .include(|a| a.owner().animals())
    });
    let amount = || "12.5".parse::<Numeric>().unwrap();
    kennel.assert_agrees(|| Price::filter(|p| p.amount.eq(amount())).valid_time(Latest));
    kennel.assert_agrees(|| Price::filter(|p| p.ratio.eq(0.1_f32)).valid_time(Latest));
    let june: Timestamp = "2024-06-01T00:00:00Z".parse().unwrap();
    let july: Timestamp = "2024-07-01T00:00:00.500Z".parse().unwrap();
    kennel.assert_agrees(|| Price::all().valid_time(AsOf(june)));
    kennel.assert_agrees(|| Price::all().valid_time(june..july).tx_time(History));
}

/// A document states forms no Typed builder does.
#[test]
fn a_form_no_typed_query_states_is_an_error_and_never_a_document() {
    let kennel = Kennel::new();
    for (document, refused) in [
        (
            "{target: kennel.Animal, narrowTo: [kennel.Dog], predicate: {'true': {}}}",
            "narrowing of the result",
        ),
        (
            "{target: kennel.Animal, predicate: {narrow: {to: [kennel.Cat, kennel.Dog], operand: {'true': {}}}}}",
            "kennel.Cat, kennel.Dog",
        ),
        (
            "{target: kennel.Owner, predicate: {isNull: {path: kennel.Owner.favoriteId}}}",
            "kennel.Owner.favoriteId",
        ),
    ] {
        let query = object_query(&parse_yaml(document).unwrap()).unwrap();
        assert_eq!(
            kennel.spelled(query),
            Err(format!("the runner spells no {refused} in a typed query"))
        );
    }
}
