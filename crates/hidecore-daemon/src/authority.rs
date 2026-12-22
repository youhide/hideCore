//! The certificate authority of this computer (ADR 0027): a root that is to be trusted,
//! and one below it that signs a certificate for each name.
//!
//! Both can only speak for `hidecore.localhost` and what is below it. The root's key is
//! gone once it has signed the other: what is trusted can sign nothing more, and whoever
//! gets the key that is kept is held by limits that every program honors.

use std::collections::HashMap;
use std::io;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use hidecore_core::domains::{SUFFIX, name_in};
use rcgen::{
    BasicConstraints, CertificateParams, CidrSubnet, DistinguishedName, DnType,
    ExtendedKeyUsagePurpose, GeneralSubtree, IsCa, Issuer, KeyPair, KeyUsagePurpose,
    NameConstraints,
};
use rustls::ServerConfig;
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use rustls::server::{ClientHello, ResolvesServerCert};
use rustls::sign::CertifiedKey;

use crate::https;

const DAY: Duration = Duration::from_secs(24 * 60 * 60);
/// What is trusted, and what signs. After that the user is asked again.
const AUTHORITY: Duration = DAY.saturating_mul(3650);
/// The certificate of a name.
const NAME: Duration = DAY.saturating_mul(90);
/// Until a name gets a new one, in a daemon that runs for long.
const FRESH: Duration = DAY.saturating_mul(30);
/// Clocks differ, also the VM's and this one.
const SLACK: Duration = DAY;

/// The most names with a certificate at hand: any page can ask for any name.
const MOST: usize = 500;

/// What is kept of an authority.
#[derive(Clone)]
pub struct Kept {
    /// The root's certificate, to be trusted. No secret.
    pub root: String,
    /// The certificate of the one that signs. No secret either.
    pub signer: String,
    /// Its key, in PEM.
    pub key: String,
}

fn name(text: &str) -> DistinguishedName {
    let mut name = DistinguishedName::new();
    name.push(DnType::CommonName, text);
    name
}

/// An authority for our names alone, above `below` others.
fn limited(common_name: &str, below: u8, since: SystemTime) -> CertificateParams {
    let mut params = CertificateParams::default();
    params.distinguished_name = name(common_name);
    params.not_before = (since - SLACK).into();
    params.not_after = (since + AUTHORITY).into();
    params.is_ca = IsCa::Ca(BasicConstraints::Constrained(below));
    params.key_usages = vec![KeyUsagePurpose::KeyCertSign];
    params.extended_key_usages = vec![ExtendedKeyUsagePurpose::ServerAuth];
    params.name_constraints = Some(NameConstraints {
        permitted_subtrees: vec![GeneralSubtree::DnsName(SUFFIX.to_owned())],
        // A list of names alone says nothing of addresses.
        excluded_subtrees: vec![
            GeneralSubtree::IpAddress(CidrSubnet::V4([0; 4], [0; 4])),
            GeneralSubtree::IpAddress(CidrSubnet::V6([0; 16], [0; 16])),
        ],
    });
    params
}

const ROOT: &str = "hideCore local names";
const SIGNER: &str = "hideCore local names, signer";

/// Makes a new authority. The key of its root ends here.
pub fn make() -> io::Result<Kept> {
    make_at(SystemTime::now()).map_err(io::Error::other)
}

fn make_at(now: SystemTime) -> Result<Kept, rcgen::Error> {
    let root_key = KeyPair::generate()?;
    let root = limited(ROOT, 1, now);
    let certificate = root.self_signed(&root_key)?;
    let key = KeyPair::generate()?;
    let mut signer = limited(SIGNER, 0, now);
    signer.use_authority_key_identifier_extension = true;
    let signer = signer.signed_by(&key, &Issuer::new(root, root_key))?;
    Ok(Kept {
        root: certificate.pem(),
        signer: signer.pem(),
        key: key.serialize_pem(),
    })
}

/// Gives each of our names a certificate when it is first asked for.
pub struct Names {
    signer: CertificateDer<'static>,
    issuer: Issuer<'static, KeyPair>,
    made: Mutex<HashMap<String, (SystemTime, Arc<CertifiedKey>)>>,
}

impl std::fmt::Debug for Names {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Names").finish_non_exhaustive()
    }
}

impl Names {
    pub fn new(kept: &Kept) -> io::Result<Self> {
        let key = KeyPair::from_pem(&kept.key).map_err(io::Error::other)?;
        let signer = CertificateDer::from_pem_slice(kept.signer.as_bytes());
        // Only its name and its key go into what it signs.
        let params = limited(SIGNER, 0, SystemTime::now());
        Ok(Self {
            signer: signer.map_err(io::Error::other)?,
            issuer: Issuer::new(params, key),
            made: Mutex::default(),
        })
    }

    /// To answer with them.
    pub fn config(self) -> io::Result<ServerConfig> {
        let mut config = https::builder()?.with_cert_resolver(Arc::new(self));
        config.alpn_protocols = https::protocols();
        Ok(config)
    }

    fn certificate(&self, host: &str, now: SystemTime) -> io::Result<Arc<CertifiedKey>> {
        let host = host.trim_end_matches('.').to_ascii_lowercase();
        if name_in(&host).is_none() {
            return Err(io::Error::other(format!("{host} is no name of ours")));
        }
        let mut made = self.made.lock().expect("never poisoned");
        if let Some((since, certificate)) = made.get(&host)
            && now.duration_since(*since).is_ok_and(|age| age < FRESH)
        {
            return Ok(certificate.clone());
        }
        let certificate = Arc::new(self.sign(&host, now)?);
        if made.len() >= MOST {
            made.clear();
        }
        made.insert(host, (now, certificate.clone()));
        Ok(certificate)
    }

    fn sign(&self, host: &str, now: SystemTime) -> io::Result<CertifiedKey> {
        let key = KeyPair::generate().map_err(io::Error::other)?;
        let mut params = CertificateParams::new(vec![host.to_owned()]).map_err(io::Error::other)?;
        // Only the list of names counts, and this field takes 64 letters.
        params.distinguished_name = name("hideCore");
        params.not_before = (now - SLACK).into();
        params.not_after = (now + NAME).into();
        params.key_usages = vec![KeyUsagePurpose::DigitalSignature];
        params.extended_key_usages = vec![ExtendedKeyUsagePurpose::ServerAuth];
        params.use_authority_key_identifier_extension = true;
        let certificate = params.signed_by(&key, &self.issuer);
        let chain = vec![
            certificate.map_err(io::Error::other)?.der().clone(),
            self.signer.clone(),
        ];
        let secret = PrivateKeyDer::from_pem_slice(key.serialize_pem().as_bytes());
        CertifiedKey::from_der(chain, secret.map_err(io::Error::other)?, &https::provider())
            .map_err(io::Error::other)
    }
}

impl ResolvesServerCert for Names {
    fn resolve(&self, hello: ClientHello<'_>) -> Option<Arc<CertifiedKey>> {
        self.certificate(hello.server_name()?, SystemTime::now())
            .inspect_err(|error| log!("a certificate: {error}"))
            .ok()
    }
}

#[cfg(test)]
mod tests {
    use rustls::RootCertStore;
    use rustls::client::WebPkiServerVerifier;
    use rustls::client::danger::ServerCertVerifier;
    use rustls::pki_types::{ServerName, UnixTime};

    use super::*;

    /// Whether who trusts the root takes `chain` for `host`.
    fn takes(kept: &Kept, chain: &[CertificateDer<'_>], host: &str, at: SystemTime) -> bool {
        let mut roots = RootCertStore::empty();
        let root = CertificateDer::from_pem_slice(kept.root.as_bytes()).unwrap();
        roots.add(root).unwrap();
        let provider = https::provider();
        let verifier = WebPkiServerVerifier::builder_with_provider(Arc::new(roots), provider);
        let since = at.duration_since(SystemTime::UNIX_EPOCH).unwrap();
        let host = ServerName::try_from(host).unwrap();
        let at = UnixTime::since_unix_epoch(since);
        let verifier = verifier.build().unwrap();
        let (first, rest) = chain.split_first().unwrap();
        verifier
            .verify_server_cert(first, rest, &host, &[], at)
            .is_ok()
    }

    #[test]
    fn a_certificate_for_each_of_our_names() {
        let now = SystemTime::now();
        let kept = make().unwrap();
        let names = Names::new(&kept).unwrap();
        for host in [
            "hidecore.localhost",
            "shop.hidecore.localhost",
            "3000.web.shop.hidecore.localhost",
        ] {
            let made = names.certificate(host, now).unwrap();
            assert!(takes(&kept, &made.cert, host, now), "{host}");
            assert!(
                !takes(&kept, &made.cert, "x.hidecore.localhost", now),
                "{host}"
            );
            assert!(!takes(&kept, &made.cert, host, now + 91 * DAY), "{host}");
        }
        let one = names.certificate("shop.hidecore.localhost", now).unwrap();
        let same = names.certificate("Shop.hidecore.localhost.", now).unwrap();
        assert!(Arc::ptr_eq(&one, &same));
        let later = names
            .certificate("shop.hidecore.localhost", now + 31 * DAY)
            .unwrap();
        assert!(!Arc::ptr_eq(&one, &later));
        assert!(takes(
            &kept,
            &later.cert,
            "shop.hidecore.localhost",
            now + 100 * DAY
        ));
        for host in [
            "localhost",
            "app.localhost",
            "example.com",
            "evilhidecore.localhost",
            "127.0.0.1",
        ] {
            assert!(names.certificate(host, now).is_err(), "{host}");
        }
        // Another computer's trusts none of it.
        assert!(!takes(
            &make().unwrap(),
            &one.cert,
            "shop.hidecore.localhost",
            now
        ));
    }

    #[test]
    fn who_gets_the_key_can_sign_nothing_else() {
        let now = SystemTime::now();
        let kept = make().unwrap();
        let names = Names::new(&kept).unwrap();
        for host in ["app.localhost", "example.com", "127.0.0.1", "::1"] {
            // Without asking what the name is, as a thief would.
            let made = names.sign(host, now).unwrap();
            assert!(!takes(&kept, &made.cert, host, now), "{host}");
        }
        assert_eq!(
            kept.key.matches("PRIVATE KEY").count(),
            2,
            "one key, and not the root's"
        );
        assert!(!kept.root.contains("PRIVATE") && !kept.signer.contains("PRIVATE"));
    }

    #[test]
    fn any_page_may_ask_for_any_name() {
        let names = Names::new(&make().unwrap()).unwrap();
        for number in 0..=MOST {
            let host = format!("n{number}.hidecore.localhost");
            names.certificate(&host, SystemTime::now()).unwrap();
        }
        assert!(names.made.lock().unwrap().len() <= MOST);
    }

    /// Writes one, with certificates that it must not be able to give, for the programs
    /// in ADR 0027 to look at: `AUTHORITY=folder cargo test … -- --ignored for_others`.
    #[test]
    #[ignore = "writes files for other programs"]
    fn for_others() {
        let folder = std::path::PathBuf::from(std::env::var_os("AUTHORITY").unwrap());
        let kept = make().unwrap();
        std::fs::write(folder.join("root.pem"), &kept.root).unwrap();
        let names = Names::new(&kept).unwrap();
        for (file, host) in [
            ("good", "api.shop.hidecore.localhost"),
            ("other", "app.localhost"),
            ("public", "example.com"),
            ("ip", "127.0.0.1"),
        ] {
            let key = KeyPair::generate().unwrap();
            let mut params = CertificateParams::new(vec![host.to_owned()]).unwrap();
            params.extended_key_usages = vec![ExtendedKeyUsagePurpose::ServerAuth];
            params.use_authority_key_identifier_extension = true;
            params.not_after = (SystemTime::now() + NAME).into();
            params.not_before = (SystemTime::now() - SLACK).into();
            let signed = params.signed_by(&key, &names.issuer).unwrap();
            let chain = signed.pem() + &kept.signer;
            std::fs::write(folder.join(format!("{file}.pem")), chain).unwrap();
            std::fs::write(folder.join(format!("{file}.key")), key.serialize_pem()).unwrap();
        }
    }
}
