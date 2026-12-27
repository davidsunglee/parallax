//! The examples of the usage guide's chapter on execution authority.

mod shop;

use parallax::ErrorKind;
use parallax_fixture_db::{REFUSED_ROLE, TENANT_ROLE};
use parallax_postgres::PostgresAdapter;

#[tokio::test]
async fn a_principal_s_work_sees_what_its_role_may_see() {
    // example: authority-principal
    use parallax::prelude::*;
    use parallax::{Database, ScopedDatabase};
    use parallax_postgres::PostgresRole;

    use crate::shop::Customer;

    fn scope_of(
        database: &Database,
        user: &str,
        role: &str,
    ) -> Result<ScopedDatabase, parallax::Error> {
        database.using_principal(user, PostgresRole::new(role)?)
    }

    async fn visible_customers(db: &ScopedDatabase) -> Result<Vec<String>, parallax::Error> {
        let customers = db.find(Customer::all().order_by(|c| c.id.asc())).await?;
        Ok(customers.iter().map(|c| c.name.clone()).collect())
    }
    // /example

    let server = shop::database().await;
    server.grant_tables("shop", TENANT_ROLE).await;
    server
        .query(&format!(
            "alter table shop.customer enable row level security; \
             create policy london on shop.customer to {TENANT_ROLE} \
             using (address ->> 'city' = 'London')"
        ))
        .await;
    let owner = shop::connect(&server).await.using_database_login();
    assert_eq!(
        visible_customers(&owner).await.unwrap(),
        ["Ada Lovelace", "Grace Hopper", "Alan Turing"]
    );
    let adapter = PostgresAdapter::builder(server.application_endpoint()).build();
    let database = Database::connect(adapter, shop::model().unwrap(), shop::binding())
        .await
        .unwrap();

    let london = scope_of(&database, "ada", TENANT_ROLE).unwrap();
    assert_eq!(visible_customers(&london).await.unwrap(), ["Ada Lovelace"]);
    let login = visible_customers(&database.using_database_login()).await;
    assert_eq!(login.unwrap_err().kind(), ErrorKind::Database);

    server
        .query(&format!(
            "revoke select on shop.customer from {TENANT_ROLE}"
        ))
        .await;
    let denied = visible_customers(&london).await.unwrap_err();
    assert_eq!(denied.kind(), ErrorKind::Database);

    let refused = scope_of(&database, "ada", REFUSED_ROLE).unwrap();
    let refused = visible_customers(&refused).await.unwrap_err();
    assert_eq!(
        (refused.kind(), refused.code()),
        (ErrorKind::Unavailable, "authorization-failed")
    );
    let nobody = scope_of(&database, "", TENANT_ROLE).unwrap_err();
    assert_eq!(nobody.code(), "principal-invalid");
}
