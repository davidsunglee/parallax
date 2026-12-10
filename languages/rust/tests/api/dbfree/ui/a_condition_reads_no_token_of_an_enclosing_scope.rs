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
    let _ = Employee::filter(|e| e.reports().any(|_| e.id.eq(1_i64)));
    let _ = Employee::filter(|e| e.manager().exists_where(|_| e.manager().exists()));
}
