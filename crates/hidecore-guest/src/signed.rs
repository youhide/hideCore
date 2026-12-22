//! Checks a file against a detached OpenPGP signature and a key that is known
//! beforehand (ADR 0023, 2): just enough of RFC 9580 for what Arch Linux ARM
//! signs with, an RSA key of version 4 over SHA-512. Everything else is refused.

use std::io;

use rsa::pkcs1v15::{Signature, VerifyingKey};
use rsa::signature::hazmat::PrehashVerifier;
use rsa::{BoxedUint, PublicKey};
use sha2::{Digest, Sha512};

/// The public key of the "Arch Linux ARM Build System", as in an OpenPGP packet.
/// <https://archlinuxarm.org/about/package-signing> has its fingerprint,
/// `68B3537F39A313B3E574D06777193F152BDBE6A6`: the SHA-1 of `99 02 0d` and these
/// bytes.
pub const ARCH_LINUX_ARM: &[u8] = include_bytes!("signed/archlinuxarm.key");

const RSA: u8 = 1;
const SHA512: u8 = 10;

/// What a signature was found to be.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Signed {
    /// When it was made, in seconds since the Unix epoch.
    pub at: u32,
}

fn wrong(what: &str) -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        format!("its signature is not good: {what}"),
    )
}

/// Reads one field after the other.
struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn take(&mut self, len: usize) -> io::Result<&'a [u8]> {
        let (taken, rest) = self.0.split_at_checked(len).ok_or_else(|| wrong("cut"))?;
        self.0 = rest;
        Ok(taken)
    }

    fn byte(&mut self) -> io::Result<u8> {
        Ok(self.take(1)?[0])
    }

    fn short(&mut self) -> io::Result<usize> {
        let bytes = self.take(2)?;
        Ok(usize::from(u16::from_be_bytes([bytes[0], bytes[1]])))
    }

    fn long(&mut self) -> io::Result<u32> {
        let bytes = self.take(4)?;
        Ok(u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
    }

    /// A number: how many bits it has, and its bytes.
    fn number(&mut self) -> io::Result<&'a [u8]> {
        let bits = self.short()?;
        let bytes = self.take(bits.div_ceil(8))?;
        let first = bytes.first().ok_or_else(|| wrong("a number of nothing"))?;
        if bytes.len() * 8 - first.leading_zeros() as usize != bits {
            return Err(wrong("a number of another length"));
        }
        Ok(bytes)
    }
}

/// Checks `signature`, a file with one signature, for a file whose bytes went
/// into `hash`, with the public key in `key`.
pub fn check(mut hash: Sha512, signature: &[u8], key: &[u8]) -> io::Result<Signed> {
    let mut file = Reader(signature);
    // The signature's packet, with its length in the old form or the new one.
    let len = match file.byte()? {
        0x88 => usize::from(file.byte()?),
        0x89 => file.short()?,
        0xc2 => match file.byte()? {
            len @ 0..192 => usize::from(len),
            len @ 192..224 => (usize::from(len - 192) << 8) + usize::from(file.byte()?) + 192,
            _ => return Err(wrong("too long")),
        },
        _ => return Err(wrong("not a signature")),
    };
    let packet = file.take(len)?;
    if !file.0.is_empty() {
        return Err(wrong("more than one"));
    }
    let mut fields = Reader(packet);
    // Version 4, of a file as it is, as this key makes them.
    if fields.take(4)? != [4, 0, RSA, SHA512] {
        return Err(wrong("of another kind"));
    }
    let len = fields.short()?;
    let at = made_at(fields.take(len)?)?;
    let signed = &packet[..packet.len() - fields.0.len()];
    // What is not signed itself, such as which key it was.
    let len = fields.short()?;
    fields.take(len)?;
    let begins = fields.take(2)?;
    let number = fields.number()?;
    if !fields.0.is_empty() {
        return Err(wrong("more than one number"));
    }

    hash.update(signed);
    hash.update([4, 0xff]);
    hash.update((signed.len() as u32).to_be_bytes());
    let hash = hash.finalize();
    if hash[..2] != *begins {
        return Err(wrong("made for another file"));
    }
    let key = public_key(key)?;
    let size = rsa::traits::PublicKeyParts::size(key.as_ref());
    // Numbers have no zeros in front; signatures are as long as the key.
    let mut whole = vec![0; size.saturating_sub(number.len())];
    whole.extend(number);
    let signature = Signature::try_from(&*whole).map_err(|_| wrong("not a number of its key's"))?;
    key.verify_prehash(&hash, &signature)
        .map_err(|_| wrong("made with another key"))?;
    Ok(Signed { at })
}

/// The time among a signature's signed fields. It must be there.
fn made_at(fields: &[u8]) -> io::Result<u32> {
    let mut fields = Reader(fields);
    let mut at = None;
    while !fields.0.is_empty() {
        let len = match fields.byte()? {
            len @ 0..192 => usize::from(len),
            _ => return Err(wrong("a field too long")),
        };
        let mut field = Reader(fields.take(len)?);
        const CRITICAL: u8 = 0x80;
        match field.byte()? {
            2 | 0x82 => at = Some(field.long()?),
            // One that whoever does not know it must not pass over.
            kind if kind & CRITICAL != 0 => return Err(wrong("a field nobody knows")),
            _ => {}
        }
    }
    at.ok_or_else(|| wrong("without a time"))
}

fn public_key(packet: &[u8]) -> io::Result<VerifyingKey<Sha512>> {
    let mut fields = Reader(packet);
    let version = fields.byte()?;
    let _made = fields.long()?;
    if (version, fields.byte()?) != (4, RSA) {
        return Err(io::Error::other("not a key of the kind that is known"));
    }
    let (modulus, exponent) = (fields.number()?, fields.number()?);
    let number = |bytes: &[u8]| BoxedUint::from_be_slice_vartime(bytes);
    let key = PublicKey::new(number(modulus), number(exponent)).map_err(io::Error::other)?;
    Ok(VerifyingKey::new(key))
}

#[cfg(test)]
mod tests {
    use super::*;

    // Made with `gpg --digest-algo SHA512 --detach-sign` and a key for this.
    const KEY: &[u8] = include_bytes!("signed/test.key");
    const SIGNATURE: &[u8] = include_bytes!("signed/test.sig");
    const FILE: &[u8] = b"what was signed\n";

    fn checked(file: &[u8], signature: &[u8], key: &[u8]) -> Result<Signed, String> {
        let hash = Sha512::new_with_prefix(file);
        check(hash, signature, key).map_err(|error| error.to_string())
    }

    #[test]
    fn a_good_signature() {
        assert_eq!(
            checked(FILE, SIGNATURE, KEY),
            Ok(Signed { at: 1_797_920_758 })
        );
    }

    #[test]
    fn nothing_else() {
        assert!(checked(b"what was not", SIGNATURE, KEY).is_err());
        let other = checked(FILE, SIGNATURE, ARCH_LINUX_ARM).unwrap_err();
        assert!(other.contains("key"), "{other}");
        // No bit of what counts may change, and no byte may be missing.
        for at in 0..SIGNATURE.len() {
            assert!(checked(FILE, &SIGNATURE[..at], KEY).is_err(), "cut at {at}");
            let mut changed = SIGNATURE.to_vec();
            changed[at] ^= 1;
            // But for the field that says which key made it, which nobody signed.
            let hint = 40..50;
            assert_eq!(
                checked(FILE, &changed, KEY).is_ok(),
                hint.contains(&at),
                "changed at {at}"
            );
        }
        let twice = [SIGNATURE, SIGNATURE].concat();
        assert!(checked(FILE, &twice, KEY).is_err());
    }

    #[test]
    fn the_key_of_arch_linux_arm() {
        assert!(public_key(ARCH_LINUX_ARM).is_ok());
        assert_eq!(ARCH_LINUX_ARM.len(), 0x20d);
    }
}
