//! The server's application login and the roles it may and may not take, which
//! every test database shares.

use parallax_postgres::DIALECT;

use crate::server::PASSWORD;

/// A login that is no superuser, as a deployment's own is.
pub const APPLICATION_LOGIN: &str = "parallax_application";
/// The role the server puts each of [`APPLICATION_LOGIN`]'s sessions under.
pub const DEFAULT_ROLE: &str = "parallax_application_default";
/// A role [`APPLICATION_LOGIN`] may take.
pub const TENANT_ROLE: &str = "parallax_tenant";
/// Another, whose name is one only when quoted.
pub const QUOTED_ROLE: &str = "Parallax \"Quoted\" Tenant";
/// A role [`APPLICATION_LOGIN`] may not take.
pub const REFUSED_ROLE: &str = "parallax_refused";

/// Creates the login and the roles where the server lacks them, in one
/// transaction, so a login that answers has its roles. The login may do what a
/// role may only by taking it.
pub(crate) fn setup() -> String {
    let creations = [
        (DEFAULT_ROLE, String::new()),
        (TENANT_ROLE, String::new()),
        (QUOTED_ROLE, String::new()),
        (REFUSED_ROLE, String::new()),
        (APPLICATION_LOGIN, format!("login password '{PASSWORD}'")),
    ]
    .map(|(role, options)| {
        format!(
            "begin create role {} {options}; exception when duplicate_object then null; end;",
            DIALECT.quote(role)
        )
    })
    .join(" ");
    let granted = [DEFAULT_ROLE, TENANT_ROLE, QUOTED_ROLE]
        .map(|role| DIALECT.quote(role))
        .join(", ");
    format!(
        "do $$ begin {creations} end $$; \
         grant {granted} to {APPLICATION_LOGIN} with inherit false; \
         alter role {APPLICATION_LOGIN} set role to '{DEFAULT_ROLE}'"
    )
}
