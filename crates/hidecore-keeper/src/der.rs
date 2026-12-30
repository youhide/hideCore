//! A signature as Windows gives it, the two numbers one after the other, written as
//! ASN.1 DER, which is what [`hidecore_peers::key::Key::sign`] returns.

/// `two` is r and then s, each of 32 bytes.
pub(crate) fn signature(two: &[u8; 64]) -> Vec<u8> {
    let (r, s) = two.split_at(32);
    let numbers = [number(r), number(s)].concat();
    // At most 70 bytes, so one byte says how long.
    [&[0x30, numbers.len() as u8][..], &numbers].concat()
}

/// An `INTEGER`: without leading zeros, and with one where it would read as negative.
fn number(bytes: &[u8]) -> Vec<u8> {
    let first = bytes.iter().position(|&byte| byte != 0);
    let bytes = &bytes[first.unwrap_or(bytes.len() - 1)..];
    let zero: &[u8] = if bytes[0] & 0x80 == 0 { &[] } else { &[0] };
    let length = (zero.len() + bytes.len()) as u8;
    [&[0x02, length][..], zero, bytes].concat()
}

#[cfg(test)]
mod tests {
    use hidecore_peers::key::PublicKey;
    use ring::rand::SystemRandom;
    use ring::signature::{ECDSA_P256_SHA256_FIXED_SIGNING, EcdsaKeyPair, KeyPair};

    use super::*;

    /// ring signs in the same form as the chip, and checks the other.
    #[test]
    fn what_ring_signs_as_two_numbers_checks_as_der() {
        let random = SystemRandom::new();
        let kind = &ECDSA_P256_SHA256_FIXED_SIGNING;
        let kept = EcdsaKeyPair::generate_pkcs8(kind, &random).unwrap();
        let pair = EcdsaKeyPair::from_pkcs8(kind, kept.as_ref(), &random).unwrap();
        let point = &pair.public_key().as_ref()[1..];
        let public = PublicKey::from_point(point).unwrap();
        // Often enough for both a number with a high bit and one with a leading zero.
        for round in 0..2000u32 {
            let message = round.to_le_bytes();
            let fixed = pair.sign(&random, &message).unwrap();
            let der = signature(fixed.as_ref().try_into().unwrap());
            assert!(public.signed(&message, &der), "{der:02x?}");
        }
    }

    #[test]
    fn zeros_and_high_bits() {
        assert_eq!(number(&[0, 0, 1]), [2, 1, 1]);
        assert_eq!(number(&[0, 0x80]), [2, 2, 0, 0x80]);
        assert_eq!(number(&[0, 0]), [2, 1, 0]);
    }
}
