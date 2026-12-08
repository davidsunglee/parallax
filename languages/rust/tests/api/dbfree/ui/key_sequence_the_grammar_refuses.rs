use parallax::prelude::*;

#[derive(Entity)]
#[parallax(table = "a")]
pub struct EmptySequenceName {
    #[parallax(primary_key, key_sequence(""))]
    pub id: i64,
}

#[derive(Entity)]
#[parallax(table = "b")]
pub struct ZeroBatchSize {
    #[parallax(primary_key, key_sequence("s", batch_size = 0))]
    pub id: i64,
}

#[derive(Entity)]
#[parallax(table = "c")]
pub struct NegativeIncrementSize {
    #[parallax(primary_key, key_sequence("s", increment_size = -1))]
    pub id: i64,
}

#[derive(Entity)]
#[parallax(table = "d")]
pub struct InitialValueBeyondI64 {
    #[parallax(primary_key, key_sequence("s", initial_value = 9223372036854775808))]
    pub id: i64,
}

#[derive(Entity)]
#[parallax(table = "h")]
pub struct InitialValueBelowI64 {
    #[parallax(primary_key, key_sequence("s", initial_value = -9223372036854775809))]
    pub id: i64,
}

#[derive(Entity)]
#[parallax(table = "i")]
pub struct BatchSizeBeyondI64 {
    #[parallax(primary_key, key_sequence("s", batch_size = 9223372036854775808))]
    pub id: i64,
}

#[derive(Entity)]
#[parallax(table = "e")]
pub struct RepeatedSequenceKey {
    #[parallax(primary_key, key_sequence("s", batch_size = 1, batch_size = 2))]
    pub id: i64,
}

#[derive(Entity)]
#[parallax(table = "f")]
pub struct UnknownSequenceKey {
    #[parallax(primary_key, key_sequence("s", pool = 2))]
    pub id: i64,
}

#[derive(Entity)]
#[parallax(table = "g")]
pub struct RepeatedKeySequence {
    #[parallax(primary_key, key_sequence("a"), key_sequence("b"))]
    pub id: i64,
}

fn main() {}
