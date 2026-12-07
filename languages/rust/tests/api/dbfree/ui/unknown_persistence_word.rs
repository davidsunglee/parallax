use parallax::prelude::*;

#[derive(Entity)]
#[parallax(table = "events", persistence = append_only)]
pub struct Event {
    #[parallax(primary_key)]
    pub id: i64,
}

fn main() {}
