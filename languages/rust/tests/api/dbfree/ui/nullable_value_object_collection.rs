use parallax::prelude::*;

#[derive(ValueObject)]
pub struct Note {
    pub text: String,
}

#[derive(ValueObject)]
pub struct Outline {
    pub notes: Option<Vec<Note>>,
}

#[derive(Entity)]
#[parallax(table = "journals")]
pub struct Journal {
    #[parallax(primary_key)]
    pub id: i64,
    pub notes: Option<Vec<Note>>,
}

fn main() {}
