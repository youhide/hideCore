//! Secrets in the login keychain, and which Mac this is. Nothing here lets macOS ask the
//! user: what would need a question is an error.
//!
//! An item that a program adds is for that program alone, by its signature: any other
//! would have macOS ask, which here is refused.

use std::io;
use std::ptr::{self, NonNull};
use std::sync::{Mutex, PoisonError};

use objc2_core_foundation::{CFBoolean, CFData, CFDictionary, CFRetained, CFString, CFType};
#[allow(deprecated)]
use objc2_security::{
    SecItemAdd, SecItemCopyMatching, SecItemUpdate, SecKeychain, kSecAttrAccount, kSecAttrLabel,
    kSecAttrService, kSecClass, kSecClassGenericPassword, kSecReturnData, kSecUseAuthenticationUI,
    kSecUseAuthenticationUIFail, kSecValueData,
};

/// `errSecItemNotFound`.
const NOT_FOUND: i32 = -25300;
/// `errSecInteractionNotAllowed`: locked, or only with a question.
const NOT_ALLOWED: i32 = -25308;
/// `kSecUnlockStateStatus`.
const UNLOCKED: u32 = 1;

/// The setting that keeps macOS from asking is the whole process's.
static QUIET: Mutex<()> = Mutex::new(());

/// The secret of an item. `None` only if there is certainly none.
pub fn read(service: &str, account: &str) -> io::Result<Option<Vec<u8>>> {
    quietly(|| {
        let yes = CFBoolean::new(true);
        let (service, account) = (CFString::from_str(service), CFString::from_str(account));
        // SAFETY: constants of the framework.
        #[allow(deprecated)]
        let query = unsafe {
            dictionary(&[
                (kSecClass, kSecClassGenericPassword.as_ref()),
                (kSecAttrService, (*service).as_ref()),
                (kSecAttrAccount, (*account).as_ref()),
                (kSecReturnData, yes.as_ref()),
                (
                    kSecUseAuthenticationUI,
                    kSecUseAuthenticationUIFail.as_ref(),
                ),
            ])
        };
        let mut found: *const CFType = ptr::null();
        // SAFETY: there is room for the one pointer that it writes.
        let status = unsafe { SecItemCopyMatching(query.as_opaque(), &mut found) };
        match status {
            0 => {
                let found = NonNull::new(found.cast_mut())
                    .ok_or_else(|| io::Error::other("the keychain gave nothing"))?;
                // SAFETY: on success it is an object that is ours to release.
                let found = unsafe { CFRetained::from_raw(found) };
                let data = found
                    .downcast_ref::<CFData>()
                    .ok_or_else(|| io::Error::other("the keychain gave no bytes"))?;
                Ok(Some(data.to_vec()))
            }
            // Only of a keychain that is there and open is that certain.
            NOT_FOUND => open_keychain().map(|()| None),
            status => Err(failed(status)),
        }
    })
}

/// Puts the secret into the item, which is made if it is not there.
pub fn write(service: &str, account: &str, label: &str, secret: &[u8]) -> io::Result<()> {
    quietly(|| {
        let (service, account) = (CFString::from_str(service), CFString::from_str(account));
        let label = CFString::from_str(label);
        let secret = CFData::from_bytes(secret);
        // SAFETY: constants of the framework.
        #[allow(deprecated)]
        let (query, new, whole) = unsafe {
            let what = [
                (kSecClass, kSecClassGenericPassword.as_ref()),
                (kSecAttrService, (*service).as_ref()),
                (kSecAttrAccount, (*account).as_ref()),
            ];
            let value: &CFType = (*secret).as_ref();
            let mut query = what.to_vec();
            query.push((
                kSecUseAuthenticationUI,
                kSecUseAuthenticationUIFail.as_ref(),
            ));
            let mut whole = query.clone();
            whole.push((kSecAttrLabel, (*label).as_ref()));
            whole.push((kSecValueData, value));
            (
                dictionary(&query),
                dictionary(&[(kSecValueData, value)]),
                dictionary(&whole),
            )
        };
        // SAFETY: both live until after the call.
        let status = unsafe { SecItemUpdate(query.as_opaque(), new.as_opaque()) };
        let status = if status == NOT_FOUND {
            // SAFETY: as above, and no result is asked for.
            unsafe { SecItemAdd(whole.as_opaque(), ptr::null_mut()) }
        } else {
            status
        };
        if status == 0 {
            Ok(())
        } else {
            Err(failed(status))
        }
    })
}

/// The hardware's ID, which `IOPlatformUUID` also is.
pub fn computer_id() -> io::Result<String> {
    let mut id = [0u8; 16];
    let patience = libc::timespec {
        tv_sec: 5,
        tv_nsec: 0,
    };
    // SAFETY: there is room for the 16 bytes that it writes.
    if unsafe { libc::gethostuuid(id.as_mut_ptr(), &patience) } != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(id.iter().map(|byte| format!("{byte:02X}")).collect())
}

fn dictionary(entries: &[(&CFString, &CFType)]) -> CFRetained<CFDictionary<CFString, CFType>> {
    let keys: Vec<&CFString> = entries.iter().map(|entry| entry.0).collect();
    let values: Vec<&CFType> = entries.iter().map(|entry| entry.1).collect();
    CFDictionary::from_slices(&keys, &values)
}

/// Does `work` while macOS may not ask anything.
#[allow(deprecated)]
fn quietly<T>(work: impl FnOnce() -> io::Result<T>) -> io::Result<T> {
    let _one = QUIET.lock().unwrap_or_else(PoisonError::into_inner);
    let mut before = 0;
    // SAFETY: there is room for the one value that it writes.
    let status = unsafe { SecKeychain::user_interaction_allowed(NonNull::from(&mut before)) };
    if status != 0 {
        return Err(failed(status));
    }
    // SAFETY: it takes a value.
    let status = unsafe { SecKeychain::set_user_interaction_allowed(false) };
    if status != 0 {
        return Err(failed(status));
    }
    let done = work();
    // SAFETY: as above. If it does not go back, this program asks nothing more.
    unsafe { SecKeychain::set_user_interaction_allowed(before != 0) };
    done
}

/// That the keychain that new items go to is there and unlocked.
#[allow(deprecated)]
fn open_keychain() -> io::Result<()> {
    let mut keychain: *mut SecKeychain = ptr::null_mut();
    // SAFETY: there is room for the one pointer that it writes.
    let status = unsafe { SecKeychain::copy_default(NonNull::from(&mut keychain)) };
    let keychain = NonNull::new(keychain).filter(|_| status == 0);
    let keychain = keychain.ok_or_else(|| failed(status))?;
    // SAFETY: on success it is ours to release.
    let keychain = unsafe { CFRetained::from_raw(keychain) };
    let mut state = 0;
    // SAFETY: the keychain lives until after the call, and there is room for the value.
    let status = unsafe { SecKeychain::status(Some(&keychain), NonNull::from(&mut state)) };
    match status {
        0 if state & UNLOCKED != 0 => Ok(()),
        0 => Err(failed(NOT_ALLOWED)),
        status => Err(failed(status)),
    }
}

fn failed(status: i32) -> io::Error {
    io::Error::other(match status {
        NOT_ALLOWED => "The keychain is locked, or would have to ask.".into(),
        status => format!("macOS does not give what is in the keychain ({status})."),
    })
}
