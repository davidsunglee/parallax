//! The authority that signed the shared server's certificate, and one that
//! signed nothing. Both are made where the server keeps its data, so they last
//! as long as it does.

use crate::TestServer;
use crate::server::{docker_or_fail, shared_container_name};

/// The only name the shared server's certificate is for. No resolver knows it,
/// so an endpoint that states it states the server's address beside it.
pub const SERVER_NAME: &str = "database.parallax.test";

/// The certificates, in PEM, of the two authorities a test chooses its trust
/// between.
#[derive(Debug, Clone)]
pub struct CertificateAuthorities {
    /// The one that signed the shared server's certificate.
    pub server: String,
    /// One that signed no server's.
    pub unrelated: String,
}

impl CertificateAuthorities {
    /// The authorities beside `server`, which is running.
    pub(crate) async fn read(server: &TestServer) -> Self {
        let container = shared_container_name(&(server.image)());
        let certificate = async |authority: &str| {
            let read = format!("cat \"$PGDATA/{DIRECTORY}/{authority}.crt\"");
            docker_or_fail(&["exec", &container, "sh", "-c", &read]).await
        };
        Self {
            server: certificate("authority").await,
            unrelated: certificate("unrelated").await,
        }
    }
}

/// Where the certificates are, under the server's data.
const DIRECTORY: &str = "certificates";

/// The settings that have the server offer TLS under its certificate.
pub(crate) fn settings() -> [String; 3] {
    [
        format!("ssl_cert_file = '{DIRECTORY}/server.crt'"),
        format!("ssl_key_file = '{DIRECTORY}/server.key'"),
        "ssl = on".to_owned(),
    ]
}

/// The script that makes the authorities and a certificate for
/// [`SERVER_NAME`], unless they are there. They appear together, so one cut
/// short leaves none and two at once agree. The server's image has no `openssl` command,
/// and installing one there would replace the TLS library the server runs on.
pub(crate) fn script() -> String {
    format!(
        r#"set -e
cd "$PGDATA"
if [ -e {DIRECTORY} ]; then exit; fi
apk add --quiet --no-cache openssl
made=$(mktemp -d -p "$PGDATA")
cd "$made"
certify() {{
    name=$1
    shift
    openssl req -x509 -newkey ec -pkeyopt ec_paramgen_curve:prime256v1 -nodes -days 3650 \
        -keyout "$name.key" -out "$name.crt" "$@"
}}
certify authority -subj '/CN=Parallax test authority'
certify unrelated -subj '/CN=Unrelated test authority'
certify server -subj '/CN={SERVER_NAME}' -CA authority.crt -CAkey authority.key \
    -addext 'basicConstraints=critical,CA:FALSE' -addext 'subjectAltName=DNS:{SERVER_NAME}'
chown -R postgres "$made"
cd "$PGDATA"
mv -T "$made" {DIRECTORY} || rm -r "$made"
"#
    )
}

/// Gives the server in `container`, of `image`, its certificate, from another
/// container of the image that shares its data.
pub(crate) async fn install(image: &str, container: &str) {
    docker_or_fail(&[
        "run",
        "--rm",
        "--volumes-from",
        container,
        "--entrypoint",
        "sh",
        image,
        "-c",
        &script(),
    ])
    .await;
}
