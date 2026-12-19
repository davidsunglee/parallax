use parallax::{Database, DomainModel, ServingModel};
use parallax_postgres::{PostgresAdapter, PostgresBinding};

fn connect(adapter: PostgresAdapter, serving: &ServingModel<DomainModel>) {
    let _ = Database::connect_serving_model(adapter, serving, PostgresBinding::default());
}

fn main() {}
