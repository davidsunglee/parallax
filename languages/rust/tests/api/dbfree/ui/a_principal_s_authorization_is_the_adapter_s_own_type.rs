use parallax::{Database, ScopedDatabase};
use parallax_postgres::PostgresRole;

fn as_a_role(database: &Database) -> Result<ScopedDatabase, parallax::Error> {
    database.using_principal("ada", PostgresRole::new("reporting")?)
}

fn as_text(database: &Database) -> Result<ScopedDatabase, parallax::Error> {
    database.using_principal("ada", "reporting")
}

fn main() {}
