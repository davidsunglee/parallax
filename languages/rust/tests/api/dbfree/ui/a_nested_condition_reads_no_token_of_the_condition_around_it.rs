use parallax::prelude::*;

#[derive(Entity)]
#[parallax(table = "employees")]
#[parallax(many_to_one(manager: Self, join(manager_id = id)))]
#[parallax(reverse_of(reports: Self.manager))]
pub struct Employee {
    #[parallax(primary_key)]
    pub id: i64,
    pub manager_id: i64,
}

fn main() {
    let _ = Employee::filter(|e| e.reports().any(|r| r.reports().any(|_| r.id.eq(1_i64))));
}
