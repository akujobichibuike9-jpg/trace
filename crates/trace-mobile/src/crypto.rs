//! AES key unwrap (RFC 3394) and AES-CBC, as used by iOS backups.

use aes::cipher::{generic_array::GenericArray, BlockDecrypt, BlockEncrypt, KeyInit};
use aes::{Aes128, Aes256};

enum Cipher {
    A128(Box<Aes128>),
    A256(Box<Aes256>),
}

impl Cipher {
    fn new(key: &[u8]) -> Option<Cipher> {
        match key.len() {
            16 => Some(Cipher::A128(Box::new(Aes128::new(
                GenericArray::from_slice(key),
            )))),
            32 => Some(Cipher::A256(Box::new(Aes256::new(
                GenericArray::from_slice(key),
            )))),
            _ => None,
        }
    }
    fn decrypt(&self, b: &mut [u8; 16]) {
        let g = GenericArray::from_mut_slice(b);
        match self {
            Cipher::A128(c) => c.decrypt_block(g),
            Cipher::A256(c) => c.decrypt_block(g),
        }
    }
    #[allow(dead_code)]
    fn encrypt(&self, b: &mut [u8; 16]) {
        let g = GenericArray::from_mut_slice(b);
        match self {
            Cipher::A128(c) => c.encrypt_block(g),
            Cipher::A256(c) => c.encrypt_block(g),
        }
    }
}

/// RFC 3394 key unwrap. `None` when the integrity check fails (wrong key).
pub fn aes_unwrap(kek: &[u8], wrapped: &[u8]) -> Option<Vec<u8>> {
    if wrapped.len() < 24 || wrapped.len() % 8 != 0 {
        return None;
    }
    let c = Cipher::new(kek)?;
    let n = wrapped.len() / 8 - 1;
    let mut a = u64::from_be_bytes(wrapped[..8].try_into().unwrap());
    let mut r: Vec<[u8; 8]> = (0..n)
        .map(|i| wrapped[8 + i * 8..16 + i * 8].try_into().unwrap())
        .collect();
    for j in (0..6).rev() {
        for i in (1..=n).rev() {
            let t = (n * j + i) as u64;
            let mut b = [0u8; 16];
            b[..8].copy_from_slice(&(a ^ t).to_be_bytes());
            b[8..].copy_from_slice(&r[i - 1]);
            c.decrypt(&mut b);
            a = u64::from_be_bytes(b[..8].try_into().unwrap());
            r[i - 1].copy_from_slice(&b[8..]);
        }
    }
    (a == 0xA6A6_A6A6_A6A6_A6A6).then(|| r.concat())
}

#[cfg(test)]
pub fn aes_wrap(kek: &[u8], key: &[u8]) -> Vec<u8> {
    let c = Cipher::new(kek).unwrap();
    let n = key.len() / 8;
    let mut a = 0xA6A6_A6A6_A6A6_A6A6u64;
    let mut r: Vec<[u8; 8]> = key.chunks(8).map(|c| c.try_into().unwrap()).collect();
    for j in 0..6 {
        for i in 1..=n {
            let mut b = [0u8; 16];
            b[..8].copy_from_slice(&a.to_be_bytes());
            b[8..].copy_from_slice(&r[i - 1]);
            c.encrypt(&mut b);
            a = u64::from_be_bytes(b[..8].try_into().unwrap()) ^ (n * j + i) as u64;
            r[i - 1].copy_from_slice(&b[8..]);
        }
    }
    let mut out = a.to_be_bytes().to_vec();
    out.extend(r.concat());
    out
}

/// AES-CBC decryption with a zero IV (iOS backup files). Removes PKCS#7
/// padding when `unpad` is set and the padding is valid.
pub fn cbc_decrypt(key: &[u8], data: &[u8], unpad: bool) -> Option<Vec<u8>> {
    if data.len() % 16 != 0 {
        return None;
    }
    let c = Cipher::new(key)?;
    let mut out = Vec::with_capacity(data.len());
    let mut prev = [0u8; 16];
    for chunk in data.chunks_exact(16) {
        let mut b: [u8; 16] = chunk.try_into().unwrap();
        c.decrypt(&mut b);
        for k in 0..16 {
            b[k] ^= prev[k];
        }
        prev.copy_from_slice(chunk);
        out.extend_from_slice(&b);
    }
    if unpad {
        if let Some(&p) = out.last() {
            let p = p as usize;
            if (1..=16).contains(&p)
                && out.len() >= p
                && out[out.len() - p..].iter().all(|&x| x as usize == p)
            {
                out.truncate(out.len() - p);
            }
        }
    }
    Some(out)
}

#[cfg(test)]
pub fn cbc_encrypt(key: &[u8], data: &[u8]) -> Vec<u8> {
    let c = Cipher::new(key).unwrap();
    let p = 16 - data.len() % 16;
    let mut d = data.to_vec();
    d.extend(std::iter::repeat_n(p as u8, p));
    let mut prev = [0u8; 16];
    let mut out = vec![];
    for chunk in d.chunks_exact(16) {
        let mut b: [u8; 16] = chunk.try_into().unwrap();
        for k in 0..16 {
            b[k] ^= prev[k];
        }
        c.encrypt(&mut b);
        prev = b;
        out.extend_from_slice(&b);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rfc3394_vector() {
        // RFC 3394 §4.1: 128-bit key data with a 128-bit KEK.
        let kek = hex::decode("000102030405060708090A0B0C0D0E0F").unwrap();
        let wrapped = hex::decode("1FA68B0A8112B447AEF34BD8FB5A7B829D3E862371D2CFE5").unwrap();
        assert_eq!(
            hex::encode_upper(aes_unwrap(&kek, &wrapped).unwrap()),
            "00112233445566778899AABBCCDDEEFF"
        );
        // §4.6: 256-bit key data with a 256-bit KEK.
        let kek = hex::decode("000102030405060708090A0B0C0D0E0F101112131415161718191A1B1C1D1E1F")
            .unwrap();
        let wrapped = hex::decode(
            "28C9F404C4B810F4CBCCB35CFB87F8263F5786E2D80ED326CBC7F0E71A99F43BFB988B9B7A02DD21",
        )
        .unwrap();
        assert_eq!(
            hex::encode_upper(aes_unwrap(&kek, &wrapped).unwrap()),
            "00112233445566778899AABBCCDDEEFF000102030405060708090A0B0C0D0E0F"
        );
        assert!(aes_unwrap(&[0u8; 32], &wrapped).is_none());
    }

    #[test]
    fn cbc_round_trip() {
        let key = [7u8; 32];
        let enc = cbc_encrypt(&key, b"hello backup file");
        assert_eq!(cbc_decrypt(&key, &enc, true).unwrap(), b"hello backup file");
    }
}
