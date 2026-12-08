use parallax::prelude::*;

#[derive(Entity)]
#[parallax(table = "a", temporality = bitemporal, temporality = bitemporal)]
pub struct RepeatedTemporality {
    #[parallax(primary_key)]
    pub id: i64,
}

#[derive(Entity)]
#[parallax(table = "b", optimistic_locking(version: i64), optimistic_locking(v: i32))]
pub struct RepeatedVersion {
    #[parallax(primary_key)]
    pub id: i64,
}

#[derive(Entity)]
#[parallax(table = "c", optimistic_locking(version: i64, width = "8"))]
pub struct UnknownVersionKey {
    #[parallax(primary_key)]
    pub id: i64,
}

#[derive(Entity)]
#[parallax(table = "d", optimistic_locking(version: i64, column = "a", column = "b"))]
pub struct RepeatedVersionColumn {
    #[parallax(primary_key)]
    pub id: i64,
}

#[derive(Entity)]
#[parallax(table = "e", optimistic_locking(version: i64, column = ""))]
pub struct EmptyVersionColumn {
    #[parallax(primary_key)]
    pub id: i64,
}

#[derive(Entity)]
#[parallax(table = "f", optimistic_locking(version: i64, name = "Version"))]
pub struct InvalidVersionName {
    #[parallax(primary_key)]
    pub id: i64,
}

#[derive(Entity)]
#[parallax(table = "g", optimistic_locking(id: i64))]
pub struct VersionNamedLikeAField {
    #[parallax(primary_key)]
    pub id: i64,
}

fn main() {}
