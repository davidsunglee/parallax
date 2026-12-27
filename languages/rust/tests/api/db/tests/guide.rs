//! The programs the usage guide shows, each run as an application's own
//! process.

mod shop;

use std::env;
use std::error::Error;
use std::process::Command;

use parallax_fixture_db::{PINNED_POSTGRES, provisioner};

/// Set in the process a test runs its program in, which prints it before and
/// after what the program prints.
const RUNS_PROGRAM: &str = "PARALLAX_GUIDE_RUNS_PROGRAM";

/// Holds `program` to what it prints for each of `cases`: a script that makes a
/// database, and all the program writes to its standard output there. Each case
/// runs the program once, in a process of its own whose environment locates the
/// database. `test` names the calling test, which that process runs again to
/// reach `program`.
fn assert_prints(test: &str, program: fn() -> Result<(), Box<dyn Error>>, cases: &[(&str, &str)]) {
    if env::var_os(RUNS_PROGRAM).is_some() {
        print!("{RUNS_PROGRAM}");
        program().unwrap();
        print!("{RUNS_PROGRAM}");
        return;
    }
    let runtime = tokio::runtime::Runtime::new().unwrap();
    for (script, expected) in cases {
        let database = runtime.block_on(async {
            let database = provisioner().provision(&PINNED_POSTGRES).await;
            database.query(script).await;
            database
        });
        let run = Command::new(env::current_exe().unwrap())
            .args([test, "--exact", "--nocapture"])
            .env(RUNS_PROGRAM, "1")
            .env("SHOP_DATABASE", database.connection_string())
            .env("SHOP_PASSWORD", database.password().expose())
            .output()
            .unwrap();
        let output = String::from_utf8_lossy(&run.stdout);
        let errors = String::from_utf8_lossy(&run.stderr);
        assert!(run.status.success(), "{output}\n{errors}");
        let parts: Vec<_> = output.split(RUNS_PROGRAM).collect();
        let [_, printed, _] = parts[..] else {
            panic!("the program runs once:\n{output}\n{errors}");
        };
        assert_eq!(printed, *expected, "{errors}");
    }
}

#[test]
fn the_first_application_reads_a_customer() {
    // example: first-read
    use std::env;
    use std::error::Error;

    use parallax::prelude::*;
    use parallax::{Database, Password};
    use parallax_postgres::{PostgresAdapter, PostgresBinding, PostgresEndpoint};

    #[derive(Entity)]
    #[parallax(table = "customer")]
    struct Customer {
        #[parallax(primary_key)]
        id: i64,
        #[parallax(max_length = 100)]
        name: String,
        email: Option<String>,
    }

    #[tokio::main]
    async fn main() -> Result<(), Box<dyn Error>> {
        let model = TypedModel::builder().entity::<Customer>().build()?;
        let binding = PostgresBinding::default().default_schema("shop");
        let password = Password::new(env::var("SHOP_PASSWORD")?);
        let writer = PostgresEndpoint::new(env::var("SHOP_DATABASE")?, password);
        let adapter = PostgresAdapter::builder(writer).build();

        let database = Database::connect(adapter, model, binding).await?;
        let db = database.using_database_login();

        let customer = db.find(Customer::filter(|c| c.id.eq(1))).one().await?;
        println!(
            "{}: {}",
            customer.name,
            customer.email.as_deref().unwrap_or("no email")
        );
        Ok(())
    }
    // /example

    assert_prints(
        "the_first_application_reads_a_customer",
        main,
        &[
            (
                include_str!("guide/shop.sql"),
                "Ada Lovelace: ada@example.com\n",
            ),
            (
                concat!(
                    include_str!("guide/shop.sql"),
                    "update shop.customer set email = null;"
                ),
                "Ada Lovelace: no email\n",
            ),
        ],
    );
}

#[test]
fn an_application_connects_with_the_shop_s_model() {
    // example: modeling-program
    use std::env;
    use std::error::Error;

    use parallax::prelude::*;
    use parallax::{Database, Password, ScopedDatabase};
    use parallax_postgres::{PostgresAdapter, PostgresBinding, PostgresEndpoint};

    use crate::shop::Customer;

    async fn print_customers(db: &ScopedDatabase) -> Result<(), parallax::Error> {
        let query = Customer::all().order_by(|c| c.name.asc());
        for customer in &db.find(query).await? {
            let city = customer.address.as_ref().map(|address| &*address.city);
            println!("{} of {}", customer.name, city.unwrap_or("no known city"));
        }
        Ok(())
    }

    #[tokio::main]
    async fn main() -> Result<(), Box<dyn Error>> {
        let binding = PostgresBinding::default().default_schema("shop");
        let password = Password::new(env::var("SHOP_PASSWORD")?);
        let writer = PostgresEndpoint::new(env::var("SHOP_DATABASE")?, password);
        let adapter = PostgresAdapter::builder(writer).build();

        let database = Database::connect(adapter, crate::shop::model()?, binding).await?;
        let db = database.using_database_login();
        print_customers(&db).await?;
        Ok(())
    }
    // /example

    assert_prints(
        "an_application_connects_with_the_shop_s_model",
        main,
        &[(
            include_str!("shop/tables.sql"),
            "Ada Lovelace of London\n\
             Alan Turing of no known city\n\
             Grace Hopper of New York\n",
        )],
    );
}
