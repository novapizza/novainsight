//! Certificates to trust besides the ones this computer already does. Cloud
//! databases and companies often have a certificate authority of their own.

use std::io::Read;
use std::path::{Component, Path, Prefix};
use std::sync::{Arc, OnceLock};

use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::{CryptoProvider, verify_tls12_signature, verify_tls13_signature};
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{ClientConfig, DigitallySignedStruct, RootCertStore, SignatureScheme};
use url::Url;

use crate::redis_keys::KeyError;

/// The address parameter with the file's path, as `psql` calls it.
pub(crate) const ROOT: &str = "sslrootcert";
const MAX: u64 = 4 * 1024 * 1024;

pub(crate) fn read(path: &str) -> Result<Vec<u8>, String> {
    if !on_this_computer(Path::new(path)) {
        return Err(format!("The certificate’s path has to be a full one on this computer, not {path}."));
    }
    let failed = |e: std::io::Error| format!("The certificate {path} can’t be read: {e}");
    // Any file could be named here, and none of these is ever big.
    if !std::fs::metadata(path).map_err(failed)?.is_file() {
        return Err(format!("{path} isn’t a file."));
    }
    let mut text = Vec::new();
    std::fs::File::open(path).map_err(failed)?.take(MAX + 1).read_to_end(&mut text).map_err(failed)?;
    if text.len() as u64 > MAX {
        return Err(format!("{path} is too big to be a certificate."));
    }
    Ok(text)
}

/// TLS for a client. With `verify`, the server has to show a certificate for its
/// name, from an authority this computer trusts or from the file `root`.
///
/// This is the check libpq makes, not the operating system's. macOS refuses a
/// server certificate without an extended key usage even from an authority the
/// user named, and Amazon RDS gives out exactly those.
pub(crate) fn client(verify: bool, root: Option<&str>) -> Result<ClientConfig, String> {
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let builder = ClientConfig::builder_with_provider(provider.clone()).with_safe_default_protocol_versions().map_err(|e| e.to_string())?;
    if !verify {
        return Ok(builder.dangerous().with_custom_certificate_verifier(Arc::new(AnyCertificate(provider))).with_no_client_auth());
    }
    let mut roots = RootCertStore::empty();
    roots.add_parsable_certificates(this_computers().iter().cloned());
    if let Some(path) = root {
        let unreadable = |e: &dyn std::fmt::Display| format!("{path} holds no certificate that can be read: {e}");
        let certs = CertificateDer::pem_slice_iter(&read(path)?).collect::<Result<Vec<_>, _>>().map_err(|e| unreadable(&e))?;
        if certs.is_empty() {
            return Err(unreadable(&"there is no BEGIN CERTIFICATE in it"));
        }
        for c in certs {
            roots.add(c).map_err(|e| unreadable(&e))?;
        }
    }
    Ok(builder.with_root_certificates(roots).with_no_client_auth())
}

/// The authorities this computer trusts. Reading them takes a while on some
/// systems, and they don't change while it runs.
fn this_computers() -> &'static [CertificateDer<'static>] {
    static ROOTS: OnceLock<Vec<CertificateDer<'static>>> = OnceLock::new();
    ROOTS.get_or_init(|| rustls_native_certs::load_native_certs().certs)
}

/// Takes any certificate, for `sslmode=require` and the like. The handshake is
/// still checked, so the connection is encrypted to whoever answered.
#[derive(Debug)]
struct AnyCertificate(Arc<CryptoProvider>);

impl ServerCertVerifier for AnyCertificate {
    fn verify_server_cert(&self, _: &CertificateDer<'_>, _: &[CertificateDer<'_>], _: &ServerName<'_>, _: &[u8], _: UnixTime) -> Result<ServerCertVerified, rustls::Error> {
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(&self, message: &[u8], cert: &CertificateDer<'_>, dss: &DigitallySignedStruct) -> Result<HandshakeSignatureValid, rustls::Error> {
        verify_tls12_signature(message, cert, dss, &self.0.signature_verification_algorithms)
    }

    fn verify_tls13_signature(&self, message: &[u8], cert: &CertificateDer<'_>, dss: &DigitallySignedStruct) -> Result<HandshakeSignatureValid, rustls::Error> {
        verify_tls13_signature(message, cert, dss, &self.0.signature_verification_algorithms)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.0.signature_verification_algorithms.supported_schemes()
    }
}

/// Windows signs in to whichever server a path like `\\server\share` names, so a
/// pasted address could give away the user's sign-in.
fn on_this_computer(path: &Path) -> bool {
    path.is_absolute()
        && match path.components().next() {
            Some(Component::Prefix(p)) => matches!(p.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_)),
            _ => true,
        }
}

/// A client for a Redis address. `rediss://` checks the server's certificate,
/// unless the address ends in `#insecure`.
pub(crate) fn redis(address: &str) -> Result<redis::Client, KeyError> {
    let (address, root) = without_root(address)?;
    let Some(root) = root else { return redis::Client::open(address).map_err(|_| KeyError::Address) };
    let root_cert = Some(read(&root).map_err(KeyError::Invalid)?);
    redis::Client::build_with_tls(address, redis::TlsCertificates { client_tls: None, root_cert }).map_err(|e| KeyError::Invalid(format!("{root} can’t be used: {e}")))
}

/// Takes the certificate's path out of a Redis address.
pub(crate) fn without_root(address: &str) -> Result<(String, Option<String>), KeyError> {
    let mut url = Url::parse(address).map_err(|_| KeyError::Address)?;
    let (root, rest): (Vec<_>, Vec<_>) = url.query_pairs().into_owned().partition(|(k, _)| k == ROOT);
    let Some((_, root)) = root.into_iter().next() else { return Ok((address.into(), None)) };
    if url.scheme() != "rediss" || url.fragment() == Some("insecure") {
        return Err(KeyError::Invalid(format!("{ROOT} needs a rediss:// address without #insecure.")));
    }
    url.set_query(None);
    if !rest.is_empty() {
        url.query_pairs_mut().extend_pairs(rest);
    }
    Ok((url.into(), Some(root)))
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    #[test]
    fn certificates_come_from_this_computer() {
        for path in [r"\\evil.example\share\ca.crt", "//evil.example/share/ca.crt", r"\\?\UNC\evil.example\share\ca.crt", r"\\.\pipe\x", "ca.crt", r"\ca.crt", "C:ca.crt"] {
            assert!(!on_this_computer(Path::new(path)), "{path}");
        }
        assert!(on_this_computer(Path::new(r"C:\certs\ca.crt")) && on_this_computer(Path::new(r"\\?\C:\certs\ca.crt")));
        assert!(read(r"C:\Windows").is_err());
    }
}
