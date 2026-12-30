//! Keys in the security chip, and what Windows encrypts for the user. Nothing here lets
//! Windows ask the user: what would need a question is an error.

use std::io;
use std::ptr::{null, null_mut};

use windows_sys::Win32::Foundation::NTE_BAD_KEYSET;
use windows_sys::Win32::Security::Cryptography::{
    BCRYPT_ECCPUBLIC_BLOB, CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData,
    CryptUnprotectData, MS_PLATFORM_CRYPTO_PROVIDER, NCRYPT_ECDSA_P256_ALGORITHM,
    NCRYPT_EXPORT_POLICY_PROPERTY, NCRYPT_HANDLE, NCRYPT_KEY_HANDLE, NCRYPT_OVERWRITE_KEY_FLAG,
    NCRYPT_PROV_HANDLE, NCRYPT_SILENT_FLAG, NCryptCreatePersistedKey, NCryptExportKey,
    NCryptFinalizeKey, NCryptFreeObject, NCryptOpenKey, NCryptOpenStorageProvider,
    NCryptSetProperty, NCryptSignHash,
};

use super::handle::{Local, wide};

/// A provider or a key, freed with it.
struct Object(NCRYPT_HANDLE);

impl Drop for Object {
    fn drop(&mut self) {
        // SAFETY: it was opened, and nothing uses it after this.
        unsafe { NCryptFreeObject(self.0) };
    }
}

fn done(status: i32) -> io::Result<()> {
    if status == 0 {
        Ok(())
    } else {
        Err(io::Error::other(format!(
            "The security chip refused ({status:#010x})."
        )))
    }
}

fn provider() -> io::Result<Object> {
    let mut provider: NCRYPT_PROV_HANDLE = 0;
    // SAFETY: there is room for the handle, and the name is a constant of the system's.
    done(unsafe { NCryptOpenStorageProvider(&mut provider, MS_PLATFORM_CRYPTO_PROVIDER, 0) })?;
    Ok(Object(provider))
}

/// A key of P-256 that signs and never leaves the chip.
pub struct ChipKey {
    key: Object,
    _provider: Object,
}

/// Makes a key that is kept under `name`, over any other, or one that is kept nowhere.
fn create(name: Option<&str>) -> io::Result<ChipKey> {
    let provider = provider()?;
    let name = name.map(wide);
    let (name, flags) = match &name {
        Some(name) => (name.as_ptr(), NCRYPT_OVERWRITE_KEY_FLAG),
        None => (null(), 0),
    };
    let mut key: NCRYPT_KEY_HANDLE = 0;
    // SAFETY: the name is null or ends in zero, and there is room for the handle. It takes
    // no silent flag: nothing is asked before it is finished.
    done(unsafe {
        NCryptCreatePersistedKey(
            provider.0,
            &mut key,
            NCRYPT_ECDSA_P256_ALGORITHM,
            name,
            0,
            flags,
        )
    })?;
    let key = Object(key);
    // Not to be taken out.
    let policy = 0u32.to_le_bytes();
    // SAFETY: the value is there, with its size, until the call is over.
    done(unsafe {
        NCryptSetProperty(
            key.0,
            NCRYPT_EXPORT_POLICY_PROPERTY,
            policy.as_ptr(),
            policy.len() as u32,
            NCRYPT_SILENT_FLAG,
        )
    })?;
    // SAFETY: the key was made just before.
    done(unsafe { NCryptFinalizeKey(key.0, NCRYPT_SILENT_FLAG) })?;
    Ok(ChipKey {
        key,
        _provider: provider,
    })
}

/// Whether there is a chip that makes keys of P-256: one is made, and kept nowhere.
pub fn chip_makes_keys() -> bool {
    create(None).is_ok()
}

pub fn make_chip_key(name: &str) -> io::Result<ChipKey> {
    create(Some(name))
}

/// `None` only if the chip has no key of that name.
pub fn open_chip_key(name: &str) -> io::Result<Option<ChipKey>> {
    let provider = provider()?;
    let name = wide(name);
    let mut key: NCRYPT_KEY_HANDLE = 0;
    // SAFETY: the name ends in zero, and there is room for the handle.
    let status =
        unsafe { NCryptOpenKey(provider.0, &mut key, name.as_ptr(), 0, NCRYPT_SILENT_FLAG) };
    if status == NTE_BAD_KEYSET {
        return Ok(None);
    }
    done(status)?;
    Ok(Some(ChipKey {
        key: Object(key),
        _provider: provider,
    }))
}

impl ChipKey {
    /// The two numbers of the public point, one after the other.
    pub fn public_point(&self) -> io::Result<[u8; 64]> {
        // Its kind, the length of each number, and the two.
        let mut blob = [0u8; 72];
        let mut length = 0;
        // SAFETY: the call writes no more than the size that is given.
        done(unsafe {
            NCryptExportKey(
                self.key.0,
                0,
                BCRYPT_ECCPUBLIC_BLOB,
                null(),
                blob.as_mut_ptr(),
                blob.len() as u32,
                &mut length,
                NCRYPT_SILENT_FLAG,
            )
        })?;
        if length != 72 || blob[..4] != *b"ECS1" || blob[4..8] != 32u32.to_le_bytes() {
            return Err(io::Error::other("The security chip gave no key of P-256."));
        }
        let mut point = [0; 64];
        point.copy_from_slice(&blob[8..]);
        Ok(point)
    }

    /// Signs a SHA-256: r and then s.
    pub fn sign(&self, hash: &[u8; 32]) -> io::Result<[u8; 64]> {
        let mut signature = [0u8; 64];
        let mut length = 0;
        // SAFETY: both are there with their sizes, and ECDSA has no padding.
        done(unsafe {
            NCryptSignHash(
                self.key.0,
                null(),
                hash.as_ptr(),
                hash.len() as u32,
                signature.as_mut_ptr(),
                signature.len() as u32,
                &mut length,
                NCRYPT_SILENT_FLAG,
            )
        })?;
        if length != 64 {
            return Err(io::Error::other("The security chip signed oddly."));
        }
        Ok(signature)
    }
}

fn blob(bytes: &[u8]) -> io::Result<CRYPT_INTEGER_BLOB> {
    Ok(CRYPT_INTEGER_BLOB {
        cbData: u32::try_from(bytes.len()).map_err(io::Error::other)?,
        pbData: bytes.as_ptr().cast_mut(),
    })
}

/// What the call gave, which is then freed.
fn taken(worked: i32, out: CRYPT_INTEGER_BLOB) -> io::Result<Vec<u8>> {
    if worked == 0 {
        return Err(io::Error::last_os_error());
    }
    let _freed = Local(out.pbData.cast());
    // SAFETY: on success so many bytes are there.
    Ok(unsafe { std::slice::from_raw_parts(out.pbData, out.cbData as usize) }.to_vec())
}

/// Encrypts for this user, by Windows' data protection.
pub fn protect(plain: &[u8]) -> io::Result<Vec<u8>> {
    let into = blob(plain)?;
    let mut out = CRYPT_INTEGER_BLOB::default();
    // SAFETY: the input is read only, and lives until the call is over.
    let worked = unsafe {
        CryptProtectData(
            &into,
            null(),
            null(),
            null(),
            null(),
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut out,
        )
    };
    taken(worked, out)
}

pub fn unprotect(sealed: &[u8]) -> io::Result<Vec<u8>> {
    let into = blob(sealed)?;
    let mut out = CRYPT_INTEGER_BLOB::default();
    // SAFETY: as in `protect`.
    let worked = unsafe {
        CryptUnprotectData(
            &into,
            null_mut(),
            null(),
            null(),
            null(),
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut out,
        )
    };
    taken(worked, out)
}
