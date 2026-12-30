//! TLS 1.3 with both keys, as they are (RFC 7250): no certificate, no authority, no
//! name, no older version, and nothing of an earlier connection taken up again. A
//! resumed one would not ask for the key, and so let in who was removed since.

use std::sync::Arc;

use tokio::io::{AsyncRead, AsyncWrite};
use tokio_rustls::rustls::client::danger::{
    HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier,
};
use tokio_rustls::rustls::client::{AlwaysResolvesClientRawPublicKeys, Resumption};
use tokio_rustls::rustls::crypto::{
    CryptoProvider, WebPkiSupportedAlgorithms, ring, verify_tls13_signature_with_raw_key,
};
use tokio_rustls::rustls::pki_types::{
    CertificateDer, ServerName, SubjectPublicKeyInfoDer, UnixTime,
};
use tokio_rustls::rustls::server::danger::{ClientCertVerified, ClientCertVerifier};
use tokio_rustls::rustls::server::{AlwaysResolvesServerRawPublicKeys, NoServerSessionStorage};
use tokio_rustls::rustls::sign::{CertifiedKey, Signer, SigningKey};
use tokio_rustls::rustls::version::TLS13;
use tokio_rustls::rustls::{
    CertificateError, ClientConfig, CommonState, DigitallySignedStruct, DistinguishedName, Error,
    PeerIncompatible, ServerConfig, SignatureAlgorithm, SignatureScheme,
};
use tokio_rustls::{TlsConnector, client, server};

use crate::door::HANDSHAKE;
use crate::key::{Key, PublicKey};

/// What the connection is for. Each side says it, and both have to say the same.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum For {
    /// Two that are paired.
    Work,
    /// Two that want to be.
    Pairing,
}

impl For {
    pub fn name(self) -> &'static [u8] {
        match self {
            Self::Work => b"hidecore/1",
            Self::Pairing => b"hidecore-pairing/1",
        }
    }
}

/// Which keys may be at the other end.
pub trait Whom: std::fmt::Debug + Send + Sync {
    fn may(&self, key: &PublicKey) -> bool;
}

/// Only this one.
impl Whom for PublicKey {
    fn may(&self, key: &PublicKey) -> bool {
        self == key
    }
}

/// Whoever it is, for pairing. The digits say who.
#[derive(Debug)]
pub struct Anybody;

impl Whom for Anybody {
    fn may(&self, _: &PublicKey) -> bool {
        true
    }
}

const SCHEME: SignatureScheme = SignatureScheme::ECDSA_NISTP256_SHA256;

#[derive(Debug)]
struct Look {
    whom: Arc<dyn Whom>,
    algorithms: WebPkiSupportedAlgorithms,
}

impl Look {
    fn look(&self, key: &CertificateDer, more: &[CertificateDer]) -> Result<(), Error> {
        let key = PublicKey::from_der(key).filter(|_| more.is_empty());
        let key = key.ok_or(Error::InvalidCertificate(CertificateError::BadEncoding))?;
        if self.whom.may(&key) {
            Ok(())
        } else {
            Err(CertificateError::ApplicationVerificationFailure.into())
        }
    }

    fn signed(
        &self,
        message: &[u8],
        key: &CertificateDer,
        signature: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        if signature.scheme != SCHEME {
            return Err(PeerIncompatible::NoSignatureSchemesInCommon.into());
        }
        let key = SubjectPublicKeyInfoDer::from(key.as_ref());
        verify_tls13_signature_with_raw_key(message, &key, signature, &self.algorithms)
    }
}

/// There is no such version here. rustls asks for an answer all the same.
fn older() -> Error {
    PeerIncompatible::Tls13RequiredForQuic.into()
}

impl ServerCertVerifier for Look {
    fn verify_server_cert(
        &self,
        key: &CertificateDer,
        more: &[CertificateDer],
        _: &ServerName,
        _: &[u8],
        _: UnixTime,
    ) -> Result<ServerCertVerified, Error> {
        self.look(key, more)
            .map(|()| ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        _: &[u8],
        _: &CertificateDer,
        _: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        Err(older())
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        key: &CertificateDer,
        signature: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        self.signed(message, key, signature)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        vec![SCHEME]
    }

    fn requires_raw_public_keys(&self) -> bool {
        true
    }
}

impl ClientCertVerifier for Look {
    fn root_hint_subjects(&self) -> &[DistinguishedName] {
        &[]
    }

    fn verify_client_cert(
        &self,
        key: &CertificateDer,
        more: &[CertificateDer],
        _: UnixTime,
    ) -> Result<ClientCertVerified, Error> {
        self.look(key, more)
            .map(|()| ClientCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        _: &[u8],
        _: &CertificateDer,
        _: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        Err(older())
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        key: &CertificateDer,
        signature: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        self.signed(message, key, signature)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        vec![SCHEME]
    }

    fn requires_raw_public_keys(&self) -> bool {
        true
    }
}

/// This computer's key, as rustls asks for signatures.
#[derive(Debug, Clone)]
struct Signs(Arc<dyn Key>);

impl SigningKey for Signs {
    fn choose_scheme(&self, offered: &[SignatureScheme]) -> Option<Box<dyn Signer>> {
        offered
            .contains(&SCHEME)
            .then(|| Box::new(self.clone()) as Box<dyn Signer>)
    }

    fn algorithm(&self) -> SignatureAlgorithm {
        SignatureAlgorithm::ECDSA
    }
}

impl Signer for Signs {
    fn sign(&self, message: &[u8]) -> Result<Vec<u8>, Error> {
        self.0
            .sign(message)
            .map_err(|error| Error::General(error.to_string()))
    }

    fn scheme(&self) -> SignatureScheme {
        SCHEME
    }
}

/// ring lacks post-quantum key exchange. Who records a build today, with its secrets, could read it
/// with a quantum computer that nobody has yet (ADR 0045, 4). What has it needs a C compiler
/// on every system.
#[allow(deprecated)]
fn provider() -> Arc<CryptoProvider> {
    Arc::new(ring::default_provider())
}

fn look(whom: Arc<dyn Whom>, provider: &CryptoProvider) -> Arc<Look> {
    Arc::new(Look {
        whom,
        algorithms: provider.signature_verification_algorithms,
    })
}

fn own(key: Arc<dyn Key>) -> Arc<CertifiedKey> {
    let public = CertificateDer::from(key.public().to_der().to_vec());
    Arc::new(CertifiedKey::new(vec![public], Arc::new(Signs(key))))
}

/// For the one that is called.
pub fn builder(key: Arc<dyn Key>, whom: Arc<dyn Whom>, what: For) -> Arc<ServerConfig> {
    let provider = provider();
    let look = look(whom, &provider);
    let mut config = ServerConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&TLS13])
        .expect("ring has TLS 1.3")
        .with_client_cert_verifier(look)
        .with_cert_resolver(Arc::new(AlwaysResolvesServerRawPublicKeys::new(own(key))));
    config.alpn_protocols = vec![what.name().to_vec()];
    config.session_storage = Arc::new(NoServerSessionStorage {});
    config.send_tls13_tickets = 0;
    config.max_early_data_size = 0;
    Arc::new(config)
}

/// For the one that calls.
pub fn sender(key: Arc<dyn Key>, whom: Arc<dyn Whom>, what: For) -> Arc<ClientConfig> {
    let provider = provider();
    let look = look(whom, &provider);
    let mut config = ClientConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&TLS13])
        .expect("ring has TLS 1.3")
        .dangerous()
        .with_custom_certificate_verifier(look)
        .with_client_cert_resolver(Arc::new(AlwaysResolvesClientRawPublicKeys::new(own(key))));
    config.alpn_protocols = vec![what.name().to_vec()];
    config.resumption = Resumption::disabled();
    config.enable_early_data = false;
    // It would tell whoever listens that this is hideCore.
    config.enable_sni = false;
    Arc::new(config)
}

/// Calls the other computer, which has [`HANDSHAKE`] to answer.
pub async fn call<Io: AsyncRead + AsyncWrite + Unpin>(
    config: Arc<ClientConfig>,
    io: Io,
) -> std::io::Result<client::TlsStream<Io>> {
    let nobody = ServerName::try_from("hidecore").expect("it is a name");
    tokio::time::timeout(HANDSHAKE, TlsConnector::from(config).connect(nobody, io)).await?
}

/// A connection of TLS, of either side.
pub trait Secured {
    fn tls(&self) -> &CommonState;
    fn exported(&self, label: &[u8]) -> Result<[u8; 32], Error>;

    /// Who is at the other end.
    fn other(&self) -> Option<PublicKey> {
        match self.tls().peer_certificates()? {
            [key] => PublicKey::from_der(key),
            _ => None,
        }
    }

    /// Whether both said that it is for this.
    fn is_for(&self, what: For) -> bool {
        self.tls().alpn_protocol() == Some(what.name())
    }
}

impl<Io> Secured for client::TlsStream<Io> {
    fn tls(&self) -> &CommonState {
        self.get_ref().1
    }

    fn exported(&self, label: &[u8]) -> Result<[u8; 32], Error> {
        self.get_ref()
            .1
            .export_keying_material([0; 32], label, None)
    }
}

impl<Io> Secured for server::TlsStream<Io> {
    fn tls(&self) -> &CommonState {
        self.get_ref().1
    }

    fn exported(&self, label: &[u8]) -> Result<[u8; 32], Error> {
        self.get_ref()
            .1
            .export_keying_material([0; 32], label, None)
    }
}
