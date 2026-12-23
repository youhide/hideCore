//! The certificates that this Mac was told to trust, beyond macOS' own (ADR 0032): by its
//! user, or by an administrator or whoever manages the Mac. Nothing is changed, and
//! reading asks nobody.

use std::io;
use std::ptr::{self, NonNull};

use objc2_core_foundation::{CFArray, CFDictionary, CFNumber, CFRetained, CFString, CFType, Type};
use objc2_security::{
    SecCertificate, SecPolicy, SecTrust, SecTrustSettingsDomain, SecTrustSettingsResult,
    kSecPolicyAppleSSL, kSecPolicyName, kSecPolicyOid,
};

/// `errSecNoTrustSettings`: nothing was ever set there.
const NO_SETTINGS: i32 = -25263;
/// `errSecItemNotFound`: nothing was set there for this certificate.
const NOT_FOUND: i32 = -25300;

/// The user's come before the administrator's, as macOS has it.
const DOMAINS: [SecTrustSettingsDomain; 2] =
    [SecTrustSettingsDomain::User, SecTrustSettingsDomain::Admin];

/// Those that count as a root for TLS and for every host, in DER.
pub fn trusted() -> io::Result<Vec<Vec<u8>>> {
    let mut found = Vec::new();
    for domain in DOMAINS {
        for certificate in certificates(domain)?.iter() {
            let mut verdict = None;
            for domain in DOMAINS {
                if let Some(settings) = settings(&certificate, domain)? {
                    verdict = decide(&settings);
                }
                if verdict.is_some() {
                    break;
                }
            }
            if verdict == Some(true) {
                // SAFETY: the certificate lives until after the call.
                found.push(unsafe { certificate.data() }.to_vec());
            }
        }
    }
    Ok(found)
}

/// One of the entries that say what a certificate is trusted for.
#[derive(Clone, Copy, Debug)]
struct Setting {
    /// It is about TLS, among others or alone.
    tls: bool,
    /// Only for one host, one program or one use of the key.
    limited: bool,
    result: SecTrustSettingsResult,
}

/// Whether the entries of a domain trust a certificate as a root, or refuse it. `None`
/// where they leave it to others.
///
/// The engine cannot keep a limit. One on trust is therefore no trust, and one on a
/// refusal is a refusal.
fn decide(settings: &[Setting]) -> Option<bool> {
    // Without any entry a certificate is trusted for everything, says Apple's header.
    if settings.is_empty() {
        return Some(true);
    }
    let mut tls = settings.iter().filter(|setting| setting.tls);
    if tls
        .clone()
        .any(|setting| setting.result == SecTrustSettingsResult::Deny)
    {
        return Some(false);
    }
    tls.any(|setting| {
        !setting.limited
            && [
                SecTrustSettingsResult::TrustRoot,
                SecTrustSettingsResult::TrustAsRoot,
            ]
            .contains(&setting.result)
    })
    .then_some(true)
}

fn certificates(domain: SecTrustSettingsDomain) -> io::Result<CFRetained<CFArray<SecCertificate>>> {
    let mut found: *const CFArray = ptr::null();
    // SAFETY: there is room for the one pointer that it writes.
    let status = unsafe { SecTrust::settings_copy_certificates(domain, &mut found) };
    // SAFETY: on success it is an array of certificates, which is ours to release.
    match unsafe { copied(status, found) }? {
        Some(array) => Ok(unsafe { CFRetained::cast_unchecked(array) }),
        None => Ok(CFArray::empty().retain()),
    }
}

fn settings(
    certificate: &SecCertificate,
    domain: SecTrustSettingsDomain,
) -> io::Result<Option<Vec<Setting>>> {
    let mut found: *const CFArray = ptr::null();
    // SAFETY: both live until after the call, and there is room for the pointer.
    let status = unsafe {
        SecTrust::settings_copy_trust_settings(certificate, domain, NonNull::from(&mut found))
    };
    // SAFETY: on success it is an array of dictionaries whose keys are strings, which is
    // ours to release.
    let array: CFRetained<CFArray<CFDictionary<CFString, CFType>>> =
        match unsafe { copied(status, found) }? {
            Some(array) => unsafe { CFRetained::cast_unchecked(array) },
            None => return Ok(None),
        };
    Ok(Some(array.iter().map(|entry| read(&entry)).collect()))
}

/// What a call that copies an array gave: `None` where there is nothing.
///
/// # Safety
///
/// `array` is null or an array that the caller owns.
unsafe fn copied(status: i32, array: *const CFArray) -> io::Result<Option<CFRetained<CFArray>>> {
    match status {
        // SAFETY: as the caller says.
        0 => Ok(NonNull::new(array.cast_mut()).map(|array| unsafe { CFRetained::from_raw(array) })),
        NO_SETTINGS | NOT_FOUND => Ok(None),
        status => Err(io::Error::other(format!(
            "macOS does not say which certificates are trusted ({status})"
        ))),
    }
}

/// The keys are Apple's, of `SecTrustSettings.h`, which has them as macros.
fn read(entry: &CFDictionary<CFString, CFType>) -> Setting {
    let get = |key: &'static str| entry.get(&CFString::from_static_str(key));
    let (tls, one_host) = match get("kSecTrustSettingsPolicy") {
        None => (true, false),
        Some(policy) => match policy.downcast_ref::<SecPolicy>() {
            Some(policy) => about(policy),
            // Of a kind that is not known here.
            None => (false, true),
        },
    };
    let limits = [
        "kSecTrustSettingsApplication",
        "kSecTrustSettingsPolicyString",
        "kSecTrustSettingsKeyUsage",
    ];
    let result = get("kSecTrustSettingsResult")
        .and_then(|result| result.downcast_ref::<CFNumber>()?.as_i32())
        .and_then(|result| u32::try_from(result).ok())
        // What the header says for an entry without one.
        .map_or(SecTrustSettingsResult::TrustRoot, SecTrustSettingsResult);
    Setting {
        tls,
        limited: one_host || limits.into_iter().any(|limit| get(limit).is_some()),
        result,
    }
}

/// Whether a policy is the one for TLS, and whether it names a host.
fn about(policy: &SecPolicy) -> (bool, bool) {
    // SAFETY: the policy lives until after the call.
    let Some(properties) = (unsafe { policy.properties() }) else {
        return (false, true);
    };
    // SAFETY: Apple's header says that the keys are strings, and the values objects.
    let properties: CFRetained<CFDictionary<CFString, CFType>> =
        unsafe { CFRetained::cast_unchecked(properties) };
    // SAFETY: constants of the framework.
    let (oid, name, tls) = unsafe { (kSecPolicyOid, kSecPolicyName, kSecPolicyAppleSSL) };
    let is_tls = properties
        .get(oid)
        .is_some_and(|oid| oid.downcast_ref::<CFString>() == Some(tls));
    (is_tls, properties.get(name).is_some())
}

#[cfg(test)]
mod tests {
    use super::*;

    const ROOT: Setting = Setting {
        tls: true,
        limited: false,
        result: SecTrustSettingsResult::TrustRoot,
    };

    #[test]
    fn trusted_for_every_host_or_not_at_all() {
        let limited = Setting {
            limited: true,
            ..ROOT
        };
        let mail = Setting { tls: false, ..ROOT };
        let result = |result| Setting { result, ..ROOT };
        let deny = result(SecTrustSettingsResult::Deny);
        let unsaid = result(SecTrustSettingsResult::Unspecified);
        for (settings, expected) in [
            (&[][..], Some(true)),
            (&[ROOT], Some(true)),
            (&[mail, ROOT], Some(true)),
            (&[limited, ROOT], Some(true)),
            (&[mail], None),
            (&[limited], None),
            (&[unsaid], None),
            (&[ROOT, deny], Some(false)),
            (
                &[
                    ROOT,
                    Setting {
                        limited: true,
                        ..deny
                    },
                ],
                Some(false),
            ),
            (&[ROOT, Setting { tls: false, ..deny }], Some(true)),
        ] {
            assert_eq!(decide(settings), expected, "{settings:?}");
        }
    }

    /// Whatever this Mac has: that reading it works, and gives certificates.
    #[test]
    fn this_macs() {
        for der in trusted().unwrap() {
            // A certificate is a sequence.
            assert_eq!(der.first(), Some(&0x30));
        }
    }
}
