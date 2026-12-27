# Execution authority

So far all work ran as the login of the connection string, through
`using_database_login()`. That suits a job or a migration of data. A request made for a
user should be able to do only what that user may do. PostgreSQL can enforce that, if it
knows for whom it works.

## Prepare the roles

Make a database role for a group of users, and let the login take it. Here the shop has a
team in London that may see only customers there:

```sql
create role london_team;
grant london_team to shop_login;

grant usage on schema shop to london_team;
grant select, insert, update, delete on all tables in schema shop to london_team;

alter table shop.customer enable row level security;
create policy london on shop.customer to london_team
    using (address ->> 'city' = 'London');
```

Replace `shop_login` with the login your application connects with. If that is `postgres`,
as in the first chapter, leave the second line out: a superuser may take any role. In
production, use a login that is no superuser.

**The grant can change what the login itself sees.** By default a PostgreSQL login inherits
the roles it is granted. Its own work then falls under the policy, and sees the customers
in London and no others. A superuser, a login with `BYPASSRLS` and the owner of the table
normally see every row all the same.

To keep the login's own rights apart from the role's, grant the role with
`grant london_team to shop_login with inherit false`, from PostgreSQL 16 on. The login can
still take the role, but gets none of its rights by itself. If the login runs jobs that
need all customers, give it grants and a policy of its own.

## Run as a principal

A **principal** is a user of the application together with the role to work under:

<!-- example: authority-principal -->
```rust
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
```
<!-- /example -->

Make one scope for each request, with the user you have authenticated:
`scope_of(&database, "ada", "london_team")`. It is cheap. It takes no connection, and all
scopes share the pool of the `Database`. Hand the scope to the code that does the work.

With it `visible_customers` answers only `Ada Lovelace`. The query is the same as before. The
database left out the other rows.

Parallax switches each connection to the role before the work starts, and back before
other work gets it. The options of the last chapter are set on this scope in the same
way, and its transactions and their retries run as the same principal.

The user name stays in the application. It is not sent to the database, so a policy cannot
use it. If a policy has to tell two users apart, give them two roles.

## Know what is refused

- An empty user name, or one that starts with `db-login:`, is refused with the code
  `principal-invalid` as the scope is made. So is a role name that PostgreSQL cannot use.
- A role that was not granted to the login is found out later, by the first work that
  needs a connection. It fails with the kind `Unavailable` and the code
  `authorization-failed`.
- What the role may not do fails as any refused statement does, with the kind `Database`.
  Rows that a policy hides are not an error. They are just not there.

One thing always runs as the login: taking keys from a sequence. The login needs `usage`
on the sequence, and the role does not.

[Identity and options](../../spec/execution.md#identity-and-options) has the details.

Next: [Errors](07-errors.md).
