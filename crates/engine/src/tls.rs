//! Certificates to trust besides the ones this computer already does. Cloud
//! databases and companies often have a certificate authority of their own.

use url::Url;

use crate::redis_keys::KeyError;

/// The address parameter with the file's path, as `psql` calls it.
pub(crate) const ROOT: &str = "sslrootcert";

pub(crate) fn read(path: &str) -> Result<Vec<u8>, String> {
    if !std::path::Path::new(path).is_absolute() {
        return Err(format!("The certificate’s path has to be a full one, not {path}."));
    }
    // Any file could be named here, and none of these is ever big.
    let size = std::fs::metadata(path).map_err(|e| format!("The certificate {path} can’t be read: {e}"))?.len();
    if size > 4 * 1024 * 1024 {
        return Err(format!("{path} is too big to be a certificate."));
    }
    std::fs::read(path).map_err(|e| format!("The certificate {path} can’t be read: {e}"))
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
