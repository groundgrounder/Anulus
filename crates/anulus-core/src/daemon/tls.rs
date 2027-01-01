//! Self-signed ECDSA P-256 TLS 1.3 identity persistence and SHA-256 fingerprint pinning.

use super::protocol::{sha256_digest, sha256_hex};
use crate::paths::OPEN_NOFOLLOW_NONBLOCK;
use rcgen::{CertificateParams, DnType, KeyPair, PKCS_ECDSA_P256_SHA256, SanType};
#[allow(deprecated)]
// ring backend is intentionally used to avoid CMake/aws-lc-rs/OpenSSL dependencies.
use rustls::crypto::ring::default_provider;
use rustls::{
    ClientConfig, DigitallySignedStruct, Error as RustlsError, ServerConfig, SignatureScheme,
    client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier},
    crypto::{CryptoProvider, verify_tls13_signature},
    pki_types::{CertificateDer, PrivateKeyDer, ServerName, UnixTime},
};
use std::{
    fs::{self, OpenOptions},
    io::{self, BufReader, Read, Write},
    net::{IpAddr, SocketAddr},
    os::unix::fs::{OpenOptionsExt, PermissionsExt},
    path::Path,
    sync::Arc,
};
use subtle::ConstantTimeEq;

const MAX_PEM_BYTES: u64 = 128 * 1024;
const TLS_CERT_FILE: &str = "tls-cert.pem";
const TLS_KEY_FILE: &str = "tls-key.pem";

pub(crate) struct ServerTlsIdentity {
    pub cert_der: CertificateDer<'static>,
    pub key_der: PrivateKeyDer<'static>,
    pub cert_sha256: String,
}

/// Decode a 64-character ASCII hex SHA-256 fingerprint into raw bytes.
pub(crate) fn parse_hex_fingerprint(raw: &str) -> io::Result<[u8; 32]> {
    let trimmed = raw.trim();
    if trimmed.len() != 64 || !trimmed.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "cert_sha256 must be a 64-character hex SHA-256 fingerprint",
        ));
    }
    let mut out = [0u8; 32];
    for (slot, pair) in out.iter_mut().zip(trimmed.as_bytes().as_chunks::<2>().0) {
        let hi = hex_nibble(pair[0]).ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid hex digit in cert_sha256",
            )
        })?;
        let lo = hex_nibble(pair[1]).ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid hex digit in cert_sha256",
            )
        })?;
        *slot = (hi << 4) | lo;
    }
    Ok(out)
}

fn hex_nibble(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

/// Load the persistent ECDSA P-256 server identity from `daemon_dir`, or generate and save it
/// with mode `0600` if neither file exists yet.
pub(crate) fn load_or_create_server_identity(
    daemon_dir: &Path,
    host_id: &str,
    listen_addr: Option<&SocketAddr>,
) -> io::Result<ServerTlsIdentity> {
    let cert_path = daemon_dir.join(TLS_CERT_FILE);
    let key_path = daemon_dir.join(TLS_KEY_FILE);
    let cert_exists = path_exists_nofollow(&cert_path)?;
    let key_exists = path_exists_nofollow(&key_path)?;
    if cert_exists != key_exists {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "incomplete TLS identity on disk; refusing to rotate certificate automatically",
        ));
    }
    if cert_exists && key_exists {
        let cert_pem = read_private_file(&cert_path)?;
        let key_pem = read_private_file(&key_path)?;
        let cert_der = parse_first_cert(&cert_pem)?;
        let key_der = parse_private_key(&key_pem)?;
        let cert_sha256 = sha256_hex(cert_der.as_ref());
        return Ok(ServerTlsIdentity {
            cert_der,
            key_der,
            cert_sha256,
        });
    }

    let key_pair = KeyPair::generate_for(&PKCS_ECDSA_P256_SHA256)
        .map_err(|error| io::Error::other(format!("TLS key generation failed: {error}")))?;
    let mut params = CertificateParams::default();
    params
        .distinguished_name
        .push(DnType::CommonName, format!("anulus-{host_id}"));
    params.not_before = rcgen::date_time_ymd(2020, 1, 1);
    params.not_after = rcgen::date_time_ymd(2050, 12, 31);
    let mut sans = Vec::new();
    if let Ok(dns) = "localhost".to_owned().try_into() {
        sans.push(SanType::DnsName(dns));
    }
    if let Ok(dns) = host_id.to_owned().try_into() {
        sans.push(SanType::DnsName(dns));
    }
    sans.push(SanType::IpAddress(IpAddr::from([127, 0, 0, 1])));
    if let Some(addr) = listen_addr
        && !addr.ip().is_unspecified()
        && addr.ip() != IpAddr::from([127, 0, 0, 1])
    {
        sans.push(SanType::IpAddress(addr.ip()));
    }
    params.subject_alt_names = sans;
    let cert = params
        .self_signed(&key_pair)
        .map_err(|error| io::Error::other(format!("TLS certificate signing failed: {error}")))?;
    let cert_pem = cert.pem();
    let key_pem = key_pair.serialize_pem();
    let cert_der = CertificateDer::from(cert.der().to_vec());
    let cert_sha256 = sha256_hex(cert_der.as_ref());
    let key_der = parse_private_key(key_pem.as_bytes())?;

    write_private_file(&cert_path, cert_pem.as_bytes())?;
    write_private_file(&key_path, key_pem.as_bytes())?;

    Ok(ServerTlsIdentity {
        cert_der,
        key_der,
        cert_sha256,
    })
}

#[allow(deprecated)] // Matches the pinned ring crypto provider constraint.
pub(crate) fn build_server_config(identity: ServerTlsIdentity) -> io::Result<Arc<ServerConfig>> {
    let provider = Arc::new(default_provider());
    let config = ServerConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&rustls::version::TLS13])
        .map_err(|error| io::Error::other(format!("TLS 1.3 configuration error: {error}")))?
        .with_no_client_auth()
        .with_single_cert(vec![identity.cert_der], identity.key_der)
        .map_err(|error| io::Error::other(format!("TLS server certificate error: {error}")))?;
    Ok(Arc::new(config))
}

#[allow(deprecated)] // Matches the pinned ring crypto provider constraint.
pub(crate) fn build_pinned_client_config(
    expected_sha256: [u8; 32],
) -> io::Result<Arc<ClientConfig>> {
    let provider = Arc::new(default_provider());
    let verifier = Arc::new(PinnedServerCertVerifier {
        expected_sha256,
        provider: provider.clone(),
    });
    let config = ClientConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&rustls::version::TLS13])
        .map_err(|error| io::Error::other(format!("TLS 1.3 configuration error: {error}")))?
        .dangerous()
        .with_custom_certificate_verifier(verifier)
        .with_no_client_auth();
    Ok(Arc::new(config))
}

pub(crate) fn server_name_for_address(address: &str) -> io::Result<ServerName<'static>> {
    let host = if let Ok(sock) = address.parse::<SocketAddr>() {
        return Ok(ServerName::IpAddress(sock.ip().into()));
    } else if let Some((host, _)) = address.rsplit_once(':') {
        host.trim_matches(['[', ']'])
    } else {
        address.trim_matches(['[', ']'])
    };
    if let Ok(ip) = host.parse::<IpAddr>() {
        return Ok(ServerName::IpAddress(ip.into()));
    }
    ServerName::try_from(host.to_owned()).map_err(|_| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("invalid TLS server host name: {host}"),
        )
    })
}

#[derive(Debug)]
struct PinnedServerCertVerifier {
    expected_sha256: [u8; 32],
    provider: Arc<CryptoProvider>,
}

impl ServerCertVerifier for PinnedServerCertVerifier {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, RustlsError> {
        let actual = sha256_digest(end_entity.as_ref());
        if bool::from(actual.ct_eq(&self.expected_sha256)) {
            Ok(ServerCertVerified::assertion())
        } else {
            Err(RustlsError::InvalidCertificate(
                rustls::CertificateError::Other(rustls::OtherError(Arc::new(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "server TLS certificate SHA-256 fingerprint mismatch",
                )))),
            ))
        }
    }

    fn verify_tls12_signature(
        &self,
        _message: &[u8],
        _cert: &CertificateDer<'_>,
        _dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, RustlsError> {
        Err(RustlsError::PeerIncompatible(
            rustls::PeerIncompatible::Tls12NotOffered,
        ))
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, RustlsError> {
        verify_tls13_signature(
            message,
            cert,
            dss,
            &self.provider.signature_verification_algorithms,
        )
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.provider
            .signature_verification_algorithms
            .supported_schemes()
    }
}

fn path_exists_nofollow(path: &Path) -> io::Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            if meta.file_type().is_symlink() || !meta.is_file() {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "TLS credential path must be a regular file",
                ));
            }
            Ok(true)
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error),
    }
}

fn read_private_file(path: &Path) -> io::Result<Vec<u8>> {
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(OPEN_NOFOLLOW_NONBLOCK)
        .open(path)?;
    let meta = file.metadata()?;
    if !meta.is_file() || meta.len() > MAX_PEM_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "invalid TLS credential file",
        ));
    }
    let mut bytes = Vec::new();
    file.take(MAX_PEM_BYTES + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_PEM_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "TLS credential file exceeds size limit",
        ));
    }
    Ok(bytes)
}

fn write_private_file(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let dir = path
        .parent()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "TLS file needs a parent"))?;
    let mut staged = tempfile::NamedTempFile::new_in(dir)?;
    staged
        .as_file()
        .set_permissions(fs::Permissions::from_mode(0o600))?;
    staged.write_all(bytes)?;
    staged.as_file().sync_all()?;
    staged.persist(path).map_err(|error| error.error)?;
    Ok(())
}

fn parse_first_cert(pem: &[u8]) -> io::Result<CertificateDer<'static>> {
    let mut reader = BufReader::new(pem);
    let mut certs = rustls_pemfile::certs(&mut reader);
    let first = certs.next().ok_or_else(|| {
        io::Error::new(io::ErrorKind::InvalidData, "TLS certificate PEM is empty")
    })??;
    Ok(first)
}

fn parse_private_key(pem: &[u8]) -> io::Result<PrivateKeyDer<'static>> {
    let mut reader = BufReader::new(pem);
    rustls_pemfile::private_key(&mut reader)?.ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            "TLS private key PEM contains no supported key",
        )
    })
}
