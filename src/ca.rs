use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use anyhow::{Context, Result, anyhow};
use rcgen::{
    BasicConstraints, Certificate, CertificateParams, DistinguishedName, DnType,
    ExtendedKeyUsagePurpose, IsCa, KeyPair, KeyUsagePurpose,
};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
use rustls::server::{ClientHello, ResolvesServerCert};
use rustls::sign::CertifiedKey;

const CA_COMMON_NAME: &str = "router67 local root CA";
const CA_CERT_FILE: &str = "root.crt";
const CA_KEY_FILE: &str = "root.key";

pub struct Ca {
    pub cert_pem: String,
    pub cert_der: Vec<u8>,
    pub key_pem: String,
    pub cert_path: PathBuf,
}

impl Ca {
    pub fn load_or_generate(ca_dir: &Path) -> Result<Self> {
        let cert_path = ca_dir.join(CA_CERT_FILE);
        let key_path = ca_dir.join(CA_KEY_FILE);
        if cert_path.exists() && key_path.exists() {
            return Self::load(&cert_path, &key_path);
        }
        std::fs::create_dir_all(ca_dir)
            .with_context(|| format!("creating ca dir {}", ca_dir.display()))?;
        let ca = Self::generate(&cert_path)?;
        std::fs::write(&cert_path, &ca.cert_pem)?;
        std::fs::write(&key_path, &ca.key_pem)?;
        set_key_mode(&key_path)?;
        Ok(ca)
    }

    fn load(cert_path: &Path, key_path: &Path) -> Result<Self> {
        let cert_pem = std::fs::read_to_string(cert_path)?;
        let key_pem = std::fs::read_to_string(key_path)?;
        let cert_der = parse_cert_pem(&cert_pem)?;
        Ok(Self {
            cert_pem,
            cert_der,
            key_pem,
            cert_path: cert_path.to_path_buf(),
        })
    }

    fn generate(cert_path: &Path) -> Result<Self> {
        let key = KeyPair::generate().context("generating CA key")?;
        let mut params = CertificateParams::new(Vec::<String>::new())?;
        params.distinguished_name = {
            let mut dn = DistinguishedName::new();
            dn.push(DnType::CommonName, CA_COMMON_NAME);
            dn
        };
        params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
        params.key_usages = vec![
            KeyUsagePurpose::KeyCertSign,
            KeyUsagePurpose::CrlSign,
            KeyUsagePurpose::DigitalSignature,
        ];
        let cert = params.self_signed(&key).context("self-signing CA")?;
        let cert_pem = cert.pem();
        let key_pem = key.serialize_pem();
        let cert_der = cert.der().to_vec();
        Ok(Self {
            cert_pem,
            cert_der,
            key_pem,
            cert_path: cert_path.to_path_buf(),
        })
    }
}

fn parse_cert_pem(pem: &str) -> Result<Vec<u8>> {
    let mut reader = std::io::BufReader::new(pem.as_bytes());
    let cert = rustls_pemfile::certs(&mut reader)
        .next()
        .ok_or_else(|| anyhow!("no certificate in PEM"))??;
    Ok(cert.to_vec())
}

#[cfg(unix)]
fn set_key_mode(path: &Path) -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let mut perms = std::fs::metadata(path)?.permissions();
    perms.set_mode(0o600);
    std::fs::set_permissions(path, perms)?;
    Ok(())
}

#[cfg(not(unix))]
fn set_key_mode(_path: &Path) -> Result<()> {
    Ok(())
}

pub struct CertResolver {
    issuer_cert: Certificate,
    issuer_key: KeyPair,
    issuer_cert_der: Vec<u8>,
    cache: Mutex<HashMap<String, Arc<CertifiedKey>>>,
}

impl std::fmt::Debug for CertResolver {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CertResolver")
            .field("issuer_cert_der_len", &self.issuer_cert_der.len())
            .finish()
    }
}

impl CertResolver {
    pub fn new(ca: &Ca) -> Result<Self> {
        let issuer_key = KeyPair::from_pem(&ca.key_pem)?;
        let params = CertificateParams::from_ca_cert_pem(&ca.cert_pem)?;
        let issuer_cert = params.self_signed(&issuer_key)?;
        Ok(Self {
            issuer_cert,
            issuer_key,
            issuer_cert_der: ca.cert_der.clone(),
            cache: Mutex::new(HashMap::new()),
        })
    }

    fn sign_leaf(&self, sni: &str) -> Result<Arc<CertifiedKey>> {
        let leaf_key = KeyPair::generate()?;
        let mut params = CertificateParams::new(vec![sni.to_string()])?;
        params.distinguished_name.push(DnType::CommonName, sni);
        params.extended_key_usages = vec![
            ExtendedKeyUsagePurpose::ServerAuth,
            ExtendedKeyUsagePurpose::ClientAuth,
        ];
        params.key_usages = vec![
            KeyUsagePurpose::DigitalSignature,
            KeyUsagePurpose::KeyEncipherment,
        ];
        let leaf = params.signed_by(&leaf_key, &self.issuer_cert, &self.issuer_key)?;

        let leaf_der = CertificateDer::from(leaf.der().to_vec());
        let issuer_der = CertificateDer::from(self.issuer_cert_der.clone());
        let leaf_key_der = leaf_key.serialize_der();
        let pkcs8 = PrivatePkcs8KeyDer::from(leaf_key_der);
        let pk = PrivateKeyDer::Pkcs8(pkcs8);
        let signing_key = rustls::crypto::ring::sign::any_supported_type(&pk)?;

        Ok(Arc::new(CertifiedKey::new(
            vec![leaf_der, issuer_der],
            signing_key,
        )))
    }
}

impl ResolvesServerCert for CertResolver {
    fn resolve(&self, hello: ClientHello<'_>) -> Option<Arc<CertifiedKey>> {
        let sni = hello.server_name()?.to_string();
        if let Some(ck) = self.cache.lock().ok()?.get(&sni) {
            return Some(ck.clone());
        }
        let ck = match self.sign_leaf(&sni) {
            Ok(ck) => ck,
            Err(err) => {
                tracing::error!(%sni, error = %err, "failed to sign leaf cert");
                return None;
            }
        };
        if let Ok(mut cache) = self.cache.lock() {
            cache.insert(sni, ck.clone());
        }
        Some(ck)
    }
}
