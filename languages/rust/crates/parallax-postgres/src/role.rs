use std::fmt;

use parallax_core::{AuthorizationError, DatabaseAuthorization, Error, PortError};

use crate::DIALECT;

/// The Postgres role a principal's work runs as: the login takes it for each
/// connection the work leases, and gives it up as that connection is released.
/// It never prints its name.
#[derive(Clone, PartialEq, Eq)]
pub struct PostgresRole(String);

impl PostgresRole {
    /// The role `name` spells exactly, case included. Whether it exists, and
    /// whether the login may take it, is the server's to answer when work
    /// first runs under it.
    ///
    /// # Errors
    ///
    /// A [`Usage`](parallax_core::ErrorKind::Usage) error coded
    /// `principal-invalid` for a name no role has, which the server would
    /// read as the login itself or as another role: an empty one, `none`, and
    /// one Postgres cannot keep whole.
    pub fn new(name: &str) -> Result<Self, Error> {
        let refused =
            |reason| Err(PortError::Authorization(AuthorizationError::new(reason)).into());
        if name.is_empty() {
            refused("a role name must not be empty")
        } else if name == "none" {
            refused("`none` names no role")
        } else if !DIALECT.keeps_whole(name) {
            refused("a role name must be one Postgres keeps whole: 63 bytes at most, and no NUL")
        } else {
            Ok(Self(name.to_owned()))
        }
    }

    /// The statement that puts a session under the role, whose name is always
    /// quoted: the dialect's keywords are not all the words Postgres reserves.
    pub(crate) fn set_role(&self) -> String {
        format!("set role \"{}\"", self.0.replace('"', "\"\""))
    }
}

impl fmt::Debug for PostgresRole {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("PostgresRole(..)")
    }
}

impl From<PostgresRole> for DatabaseAuthorization {
    fn from(role: PostgresRole) -> Self {
        Self::new(role)
    }
}
