use parallax_core::ErrorKind;

use super::RootCertificates;

/// A root certificate, whose key was never kept.
pub(crate) const ROOT: &str = "\
-----BEGIN CERTIFICATE-----
MIIBjjCCATWgAwIBAgIUG87XG9FDG8iNLhzfiDPo7GtgJRwwCgYIKoZIzj0EAwIw
HTEbMBkGA1UEAwwSUGFyYWxsYXggdGVzdCByb290MB4XDTI2MTIyMTA3NTY0MVoX
DTM2MTIxODA3NTY0MVowHTEbMBkGA1UEAwwSUGFyYWxsYXggdGVzdCByb290MFkw
EwYHKoZIzj0CAQYIKoZIzj0DAQcDQgAEA7mFQ1R+iB3m6lRsy0FhgMvMjRNaNioQ
tAG6RBiU4M84w/jhcH13tBxjKY0TsG7ZkqQM1cfDr+IK8Dj+sHKDg6NTMFEwHQYD
VR0OBBYEFOByakvZd+SA4BfK4LBUH3NCDI+hMB8GA1UdIwQYMBaAFOByakvZd+SA
4BfK4LBUH3NCDI+hMA8GA1UdEwEB/wQFMAMBAf8wCgYIKoZIzj0EAwIDRwAwRAIg
Yx40T9bia5JBvYv5+WIGaayCM3w/SsGxdt7bR3nFg6MCIE2Ami6FYpm4XhkKCqmi
VzcApG6X8HCGE4w3sICOAYo3
-----END CERTIFICATE-----
";

const KEY: &str = "\
-----BEGIN PRIVATE KEY-----
AAAA
-----END PRIVATE KEY-----
";

/// How `pem` is refused: as an error of a kind, by its code, in a text.
fn refusal(pem: &str) -> (ErrorKind, &'static str, String) {
    let refused = RootCertificates::from_pem(pem.as_bytes()).unwrap_err();
    (refused.kind(), refused.code(), refused.to_string())
}

#[test]
fn a_bundle_is_read_past_what_is_no_certificate() {
    let bundle = format!("The roots of two regions\n{ROOT}{KEY}\nand another\n{ROOT}");
    let read = RootCertificates::from_pem(bundle.as_bytes()).unwrap();
    assert_eq!(format!("{read:?}"), "RootCertificates(..)");
}

#[test]
fn a_bundle_without_a_certificate_is_refused() {
    for pem in ["", "roots.pem", KEY] {
        let (kind, code, text) = refusal(pem);
        assert_eq!(
            (kind, code),
            (ErrorKind::Usage, "database-configuration-invalid")
        );
        assert!(text.contains("hold no certificate"), "{text}");
    }
}

#[test]
fn a_bundle_with_one_certificate_that_cannot_be_read_is_refused_whole() {
    let cut_short = ROOT
        .trim_end()
        .trim_end_matches("-----END CERTIFICATE-----");
    let no_certificate = KEY.replace("PRIVATE KEY", "CERTIFICATE");
    let not_base64 = no_certificate.replace("AAAA", "****");
    for malformed in [cut_short, &no_certificate, &not_base64] {
        let (kind, code, text) = refusal(&format!("{ROOT}{malformed}"));
        assert_eq!(
            (kind, code),
            (ErrorKind::Usage, "database-configuration-invalid")
        );
        assert!(text.contains("cannot be read"), "{text}");
    }
}
