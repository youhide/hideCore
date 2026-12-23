//! The certificates that this computer was told to trust, beyond those that Microsoft's own
//! program brings (ADR 0032): by its user, by an administrator, or by a company's policy.
//! Nothing is changed, and reading asks nobody.

use std::io;
use std::ptr::{null, null_mut};

use windows_sys::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS};
use windows_sys::Win32::Security::Cryptography::{
    CERT_CHAIN_CACHE_ONLY_URL_RETRIEVAL, CERT_CHAIN_DISABLE_AUTH_ROOT_AUTO_UPDATE, CERT_CHAIN_PARA,
    CERT_CONTEXT, CERT_HASH_PROP_ID, CERT_STORE_OPEN_EXISTING_FLAG,
    CERT_STORE_PROV_SYSTEM_REGISTRY_W, CERT_STORE_READONLY_FLAG,
    CERT_SYSTEM_STORE_CURRENT_USER_GROUP_POLICY_ID, CERT_SYSTEM_STORE_CURRENT_USER_ID,
    CERT_SYSTEM_STORE_LOCAL_MACHINE_ENTERPRISE_ID, CERT_SYSTEM_STORE_LOCAL_MACHINE_GROUP_POLICY_ID,
    CERT_SYSTEM_STORE_LOCAL_MACHINE_ID, CERT_SYSTEM_STORE_LOCATION_SHIFT, CERT_TRUST_NO_ERROR,
    CTL_CERT_SUBJECT_TYPE, CTL_CONTEXT, CertCloseStore, CertCreateCTLContext,
    CertEnumCertificatesInStore, CertFindSubjectInCTL, CertFreeCTLContext,
    CertFreeCertificateChain, CertGetCertificateChain, CertGetCertificateContextProperty,
    CertOpenStore, HCERTCHAINENGINE, HCERTSTORE, PKCS_7_ASN_ENCODING, USAGE_MATCH_TYPE_AND,
    X509_ASN_ENCODING, szOID_PKIX_KP_SERVER_AUTH,
};
use windows_sys::Win32::System::Registry::{HKEY_LOCAL_MACHINE, RRF_RT_REG_BINARY, RegGetValueW};

use super::handle::wide;

/// Where somebody puts roots. Each is read by itself: together, as programs see them, those
/// of Microsoft's program are among them.
const PLACES: [u32; 5] = [
    CERT_SYSTEM_STORE_CURRENT_USER_ID,
    CERT_SYSTEM_STORE_CURRENT_USER_GROUP_POLICY_ID,
    CERT_SYSTEM_STORE_LOCAL_MACHINE_GROUP_POLICY_ID,
    CERT_SYSTEM_STORE_LOCAL_MACHINE_ENTERPRISE_ID,
    SHARED,
];
/// The computer's own, where Windows comes with some of Microsoft's.
const SHARED: u32 = CERT_SYSTEM_STORE_LOCAL_MACHINE_ID;

/// Those, by their SHA-1, that are still good: for a computer that has no list of
/// Microsoft's program, as one that never was on the internet.
const OF_WINDOWS: [&str; 6] = [
    // Microsoft Time Stamp Root Certificate Authority 2014
    "0119E81BE9A14CD8E22F40AC118C687ECBA3F4D8",
    // Microsoft ECC Product Root Certificate Authority 2018
    "06F1AA330B927B753A40E68CDF22E34BCBEF3352",
    // Microsoft ECC TS Root Certificate Authority 2018
    "31F9FC8BA3805986B721EA7295C65B3A44534274",
    // Microsoft Root Certificate Authority 2010
    "3B1EFD3A66EA28B16697394703A72CA340A05BD5",
    // Microsoft Root Certificate Authority 2011
    "8F43288AD272F3103B6FB1428485EA3014C0BCFE",
    // Symantec Enterprise Mobile Root for Microsoft
    "92B46C76E13054E104F230517E6E504D43AB10B5",
];

const ENCODING: u32 = X509_ASN_ENCODING | PKCS_7_ASN_ENCODING;

/// Those that Windows takes for a root of TLS now, in DER.
pub fn trusted() -> io::Result<Vec<Vec<u8>>> {
    let program = Program::of_this_computer();
    let mut found = Vec::new();
    for place in PLACES {
        let Some(store) = Store::roots(place)? else {
            continue;
        };
        store.each(|certificate| {
            let is_microsofts = place == SHARED && program.has(certificate);
            if !is_microsofts && is_root_of_tls(certificate, null_mut()) {
                found.push(der(certificate));
            }
        });
    }
    Ok(found)
}

struct Store(HCERTSTORE);

impl Store {
    /// `None` where nothing was ever put.
    fn roots(place: u32) -> io::Result<Option<Self>> {
        let name = wide("Root");
        let flags = place << CERT_SYSTEM_STORE_LOCATION_SHIFT
            | CERT_STORE_READONLY_FLAG
            | CERT_STORE_OPEN_EXISTING_FLAG;
        // SAFETY: the name ends in zero and is there until the call is over.
        let store = unsafe {
            CertOpenStore(
                CERT_STORE_PROV_SYSTEM_REGISTRY_W,
                0,
                0,
                flags,
                name.as_ptr().cast(),
            )
        };
        if !store.is_null() {
            return Ok(Some(Self(store)));
        }
        let error = io::Error::last_os_error();
        if error.raw_os_error() == Some(ERROR_FILE_NOT_FOUND.cast_signed()) {
            return Ok(None);
        }
        Err(error)
    }

    fn each(&self, mut look: impl FnMut(&CERT_CONTEXT)) {
        let mut last = null();
        loop {
            // SAFETY: the store is open, and `last` is what the call before gave, which this
            // one frees.
            last = unsafe { CertEnumCertificatesInStore(self.0, last) };
            // SAFETY: it is null or a certificate, which lives until the next call.
            let Some(certificate) = (unsafe { last.as_ref() }) else {
                return;
            };
            look(certificate);
        }
    }
}

impl Drop for Store {
    fn drop(&mut self) {
        // SAFETY: it was opened, and nothing of it is used after this.
        unsafe { CertCloseStore(self.0, 0) };
    }
}

fn der(certificate: &CERT_CONTEXT) -> Vec<u8> {
    let length = certificate.cbCertEncoded as usize;
    // SAFETY: so many bytes are there as long as the certificate is.
    unsafe { std::slice::from_raw_parts(certificate.pbCertEncoded, length) }.to_vec()
}

/// Whether Windows trusts it as a root, for TLS, now. This takes in the uses that it was
/// limited to, its dates, and those that Windows was told never to trust. Nothing is asked
/// of the network. `engine` says whose roots count: null is the user's, with all of the
/// computer's.
fn is_root_of_tls(certificate: &CERT_CONTEXT, engine: HCERTCHAINENGINE) -> bool {
    let mut uses = [szOID_PKIX_KP_SERVER_AUTH.cast_mut()];
    let mut ask = CERT_CHAIN_PARA {
        cbSize: size_of::<CERT_CHAIN_PARA>() as u32,
        ..CERT_CHAIN_PARA::default()
    };
    ask.RequestedUsage.dwType = USAGE_MATCH_TYPE_AND;
    ask.RequestedUsage.Usage.cUsageIdentifier = 1;
    ask.RequestedUsage.Usage.rgpszUsageIdentifier = uses.as_mut_ptr();
    let mut chain = null_mut();
    // SAFETY: everything that is pointed to lives until the call is over, and the size and
    // the number are right.
    let known = unsafe {
        CertGetCertificateChain(
            engine,
            certificate,
            null(),
            null_mut(),
            &raw const ask,
            CERT_CHAIN_CACHE_ONLY_URL_RETRIEVAL | CERT_CHAIN_DISABLE_AUTH_ROOT_AUTO_UPDATE,
            null(),
            &raw mut chain,
        )
    };
    if known == 0 {
        return false;
    }
    // SAFETY: the call worked, so there is a chain, with a first one in it if it has any.
    // It is freed once, after the last look.
    unsafe {
        let whole = &*chain;
        // Itself, and not only somebody whom a root speaks for.
        let alone = whole.cChain == 1 && (**whole.rgpChain).cElement == 1;
        let trusted = alone && whole.TrustStatus.dwErrorStatus == CERT_TRUST_NO_ERROR;
        CertFreeCertificateChain(chain);
        trusted
    }
}

/// Microsoft's list of the roots in its program.
struct Program(*mut CTL_CONTEXT);

impl Program {
    fn of_this_computer() -> Self {
        let list = value(
            r"SOFTWARE\Microsoft\SystemCertificates\AuthRoot\AutoUpdate",
            "EncodedCtl",
        );
        // SAFETY: so many bytes are there, and the call makes a copy of them. It gives null
        // for what is no list.
        Self(unsafe { CertCreateCTLContext(ENCODING, list.as_ptr(), list.len() as u32) })
    }

    fn has(&self, certificate: &CERT_CONTEXT) -> bool {
        if OF_WINDOWS.contains(&sha1(certificate).as_str()) {
            return true;
        }
        // SAFETY: the list is there, and so is the certificate, which is what this type of
        // subject is.
        !self.0.is_null()
            && !unsafe {
                let certificate: *const CERT_CONTEXT = certificate;
                CertFindSubjectInCTL(
                    ENCODING,
                    CTL_CERT_SUBJECT_TYPE,
                    certificate.cast(),
                    self.0,
                    0,
                )
            }
            .is_null()
    }
}

impl Drop for Program {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: it was made, and nothing of it is used after this.
            unsafe { CertFreeCTLContext(self.0) };
        }
    }
}

/// As Windows writes it.
fn sha1(certificate: &CERT_CONTEXT) -> String {
    let mut hash = [0u8; 20];
    let mut size = hash.len() as u32;
    // SAFETY: the call writes no more than `size` bytes, which there are.
    let known = unsafe {
        CertGetCertificateContextProperty(
            certificate,
            CERT_HASH_PROP_ID,
            hash.as_mut_ptr().cast(),
            &raw mut size,
        )
    };
    if known == 0 {
        return String::new();
    }
    hash.iter().map(|byte| format!("{byte:02X}")).collect()
}

/// Bytes in the computer's part of the registry. None where there is nothing.
fn value(key: &str, name: &str) -> Vec<u8> {
    let (key, name) = (wide(key), wide(name));
    let mut bytes = Vec::new();
    // Once for the size, and once for them.
    for _ in 0..2 {
        let mut size = bytes.len() as u32;
        let into: *mut u8 = if bytes.is_empty() {
            null_mut()
        } else {
            bytes.as_mut_ptr()
        };
        // SAFETY: both texts end in zero, and the call writes no more than `size` bytes,
        // which there are, or none at all.
        let result = unsafe {
            RegGetValueW(
                HKEY_LOCAL_MACHINE,
                key.as_ptr(),
                name.as_ptr(),
                RRF_RT_REG_BINARY,
                null_mut(),
                into.cast(),
                &raw mut size,
            )
        };
        if result != ERROR_SUCCESS {
            return Vec::new();
        }
        bytes.resize(size as usize, 0);
    }
    bytes
}

#[cfg(test)]
mod tests {
    use rcgen::{
        BasicConstraints, CertificateParams, DnType, ExtendedKeyUsagePurpose, IsCa, Issuer,
        KeyPair, date_time_ymd,
    };
    use windows_sys::Win32::Security::Cryptography::{
        CERT_CHAIN_ENGINE_CONFIG, CERT_STORE_ADD_ALWAYS, CERT_STORE_PROV_MEMORY,
        CertAddEncodedCertificateToStore, CertCreateCertificateChainEngine,
        CertFreeCertificateChainEngine,
    };

    use super::*;

    /// A store in memory, which nobody else sees.
    fn store(certificates: &[&[u8]]) -> Store {
        // SAFETY: such a store needs nothing else.
        let store = Store(unsafe { CertOpenStore(CERT_STORE_PROV_MEMORY, 0, 0, 0, null()) });
        for der in certificates {
            // SAFETY: the store is open, and so many bytes are there.
            let added = unsafe {
                CertAddEncodedCertificateToStore(
                    store.0,
                    X509_ASN_ENCODING,
                    der.as_ptr(),
                    der.len() as u32,
                    CERT_STORE_ADD_ALWAYS,
                    null_mut(),
                )
            };
            assert_ne!(added, 0, "{}", io::Error::last_os_error());
        }
        store
    }

    /// The places of those in `certificates` that count where only `roots` are trusted.
    fn count(certificates: &[&[u8]], roots: &[&[u8]]) -> Vec<usize> {
        let (all, roots) = (store(certificates), store(roots));
        let config = CERT_CHAIN_ENGINE_CONFIG {
            cbSize: size_of::<CERT_CHAIN_ENGINE_CONFIG>() as u32,
            hExclusiveRoot: roots.0,
            ..CERT_CHAIN_ENGINE_CONFIG::default()
        };
        let mut engine = null_mut();
        // SAFETY: the size is right, and the store outlives the engine.
        let made = unsafe { CertCreateCertificateChainEngine(&raw const config, &raw mut engine) };
        assert_ne!(made, 0, "{}", io::Error::last_os_error());
        let mut found = Vec::new();
        all.each(|one| {
            if is_root_of_tls(one, engine) {
                found.push(der(one));
            }
        });
        // SAFETY: it was made, and is not used after this.
        unsafe { CertFreeCertificateChainEngine(engine) };
        // The store has an order of its own.
        let places = certificates.iter().enumerate();
        places
            .filter(|(_, one)| found.iter().any(|it| it == *one))
            .map(|(place, _)| place)
            .collect()
    }

    fn params(name: &str) -> CertificateParams {
        let mut params = CertificateParams::default();
        params.distinguished_name.push(DnType::CommonName, name);
        params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
        params
    }

    fn signed(params: &CertificateParams) -> Vec<u8> {
        let key = KeyPair::generate().unwrap();
        params.self_signed(&key).unwrap().der().to_vec()
    }

    #[test]
    fn only_roots_that_are_good_for_tls() {
        let company = signed(&params("A company"));
        let mut one = params("A registry that speaks for itself");
        one.is_ca = IsCa::NoCa;
        let one = signed(&one);
        let mut tls = params("Only for TLS");
        tls.extended_key_usages = vec![ExtendedKeyUsagePurpose::ServerAuth];
        let tls = signed(&tls);
        let mut code = params("Only for programs");
        code.extended_key_usages = vec![ExtendedKeyUsagePurpose::CodeSigning];
        let code = signed(&code);
        let mut past = params("Of another time");
        past.not_before = date_time_ymd(2001, 1, 1);
        past.not_after = date_time_ymd(2002, 1, 1);
        let past = signed(&past);

        let all: Vec<&[u8]> = [&company, &one, &tls, &code, &past]
            .map(Vec::as_slice)
            .into();
        assert_eq!(count(&all, &all), [0, 1, 2]);
        assert_eq!(count(&all, &[&tls]), [2]);
    }

    #[test]
    fn who_a_root_speaks_for_is_no_root() {
        let key = KeyPair::generate().unwrap();
        let root = params("The root");
        let der = root.self_signed(&key).unwrap().der().to_vec();
        let below = params("Below it")
            .signed_by(&KeyPair::generate().unwrap(), &Issuer::new(root, key))
            .unwrap();
        let all = [&*der, below.der().as_ref()];
        assert_eq!(count(&all, &all), [0]);
    }

    /// Of the computer that this runs on, whatever was added there.
    #[test]
    fn those_of_microsoft_are_left_out() {
        let shared = Store::roots(SHARED).unwrap().expect("every Windows has it");
        let (program, none) = (Program::of_this_computer(), Program(null_mut()));
        let (mut listed, mut known) = (0, Vec::new());
        shared.each(|one| {
            listed += u32::from(program.has(one));
            if none.has(one) {
                known.push(der(one));
            }
        });
        assert!(!known.is_empty() && listed as usize >= known.len());
        let found = trusted().unwrap();
        assert!(known.iter().all(|one| !found.contains(one)));
    }
}
