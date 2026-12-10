use parallax::prelude::*;

#[derive(Entity)]
#[parallax(table = "tagged")]
pub struct Tagged {
    #[parallax(primary_key)]
    pub id: i64,
    pub tags: Vec<String>,
}

fn main() {
    let _ = Tagged::all().order_by(|t| t.tags.asc());
    let _ = Tagged::filter(|t| t.tags.gt("urgent"));
}
