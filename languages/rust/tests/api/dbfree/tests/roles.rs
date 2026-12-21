//! The role names a [`PostgresRole`] refuses before any database is reached.

use parallax::ErrorKind;
use parallax_postgres::PostgresRole;

#[test]
fn a_name_the_server_would_read_as_another_role_is_refused() {
    let cut_to_another = "r".repeat(64);
    for name in ["", "none", "tenant\0", &cut_to_another] {
        let refused = PostgresRole::new(name).unwrap_err();
        assert_eq!(
            (refused.kind(), refused.code()),
            (ErrorKind::Usage, "principal-invalid"),
            "{name:?}"
        );
    }
}

#[test]
fn a_role_the_server_can_hold_is_accepted_and_never_printed() {
    let longest = "r".repeat(63);
    for name in ["None", "Tenant \"A\"", "default", &longest] {
        let role = PostgresRole::new(name).unwrap();
        assert_eq!(format!("{role:?}"), "PostgresRole(..)");
    }
}
