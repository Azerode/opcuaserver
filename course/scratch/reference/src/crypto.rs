//! Step 11: the cryptography of SecurityPolicy Basic256Sha256 (Part 7,
//! "SecurityPolicy - Basic256Sha256"; Part 6 §6.7).
//!
//! - asymmetric (OpenSecureChannel, session signatures): RSA PKCS#1 v1.5
//!   signatures with SHA-256, RSA-OAEP encryption with SHA-1;
//! - symmetric (every other message): HMAC-SHA256 signatures, AES-256-CBC
//!   encryption, keys derived from the two nonces with P_SHA256.

use aws_lc_rs::cipher::{
    DecryptingKey, DecryptionContext, EncryptingKey, EncryptionContext, UnboundCipherKey, AES_256,
};
use aws_lc_rs::iv::FixedLength;
use aws_lc_rs::rsa::{
    KeyPair, OaepPrivateDecryptingKey, OaepPublicEncryptingKey, PrivateDecryptingKey, PublicEncryptingKey,
    OAEP_SHA1_MGF1SHA1,
};
use aws_lc_rs::signature::{UnparsedPublicKey, RSA_PKCS1_2048_8192_SHA256, RSA_PKCS1_SHA256};
use aws_lc_rs::{digest, hmac};
use x509_parser::prelude::{FromDer, X509Certificate};

pub const POLICY_NONE: &str = "http://opcfoundation.org/UA/SecurityPolicy#None";
pub const POLICY_BASIC256SHA256: &str = "http://opcfoundation.org/UA/SecurityPolicy#Basic256Sha256";
/// Algorithm URI of the session signatures.
pub const RSA_SHA256: &str = "http://www.w3.org/2001/04/xmldsig-more#rsa-sha256";
/// Algorithm URI of an encrypted user password.
pub const RSA_OAEP: &str = "http://www.w3.org/2001/04/xmlenc#rsa-oaep";

/// Bytes of an HMAC-SHA256 signature.
pub const SIGNATURE_LEN: usize = 32;
/// Bytes of an AES block.
pub const AES_BLOCK: usize = 16;
/// Bytes of the nonces exchanged by OpenSecureChannel and CreateSession.
pub const NONCE_LEN: usize = 32;
/// Bytes RSA-OAEP with SHA-1 adds to each block: 2 * 20 + 2.
pub const OAEP_OVERHEAD: usize = 42;

/// A crypto operation failed: a bad signature, a bad key, bad padding...
#[derive(Debug)]
pub struct CryptoError;

impl From<aws_lc_rs::error::Unspecified> for CryptoError {
    fn from(_: aws_lc_rs::error::Unspecified) -> Self {
        CryptoError
    }
}

impl From<aws_lc_rs::error::KeyRejected> for CryptoError {
    fn from(_: aws_lc_rs::error::KeyRejected) -> Self {
        CryptoError
    }
}

impl std::fmt::Display for CryptoError {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str("cryptographic operation failed")
    }
}

/// Fills `buf` with random bytes from the operating system.
pub fn random_bytes(buf: &mut [u8]) {
    aws_lc_rs::rand::fill(buf).expect("random generator");
}

/// SHA-1 of a DER certificate: how a message names a certificate.
pub fn thumbprint(der: &[u8]) -> Vec<u8> {
    digest::digest(&digest::SHA1_FOR_LEGACY_USE_ONLY, der).as_ref().to_vec()
}

/// The server's certificate and RSA private key.
pub struct ServerKey {
    pub cert: Vec<u8>,
    pub thumbprint: Vec<u8>,
    sign: KeyPair,
    decrypt: PrivateDecryptingKey,
}

impl ServerKey {
    /// From a DER certificate and a PKCS#8 DER private key.
    pub fn new(cert: &[u8], pkcs8: &[u8]) -> Result<ServerKey, CryptoError> {
        Ok(ServerKey {
            cert: cert.to_vec(),
            thumbprint: thumbprint(cert),
            sign: KeyPair::from_pkcs8(pkcs8)?,
            decrypt: PrivateDecryptingKey::from_pkcs8(pkcs8)?,
        })
    }

    /// Key size in bytes (256 for a 2048-bit key): the size of a signature
    /// and of an encrypted block.
    pub fn size(&self) -> usize {
        self.sign.public_modulus_len()
    }

    /// RSA PKCS#1 v1.5 SHA-256 signature of `data`.
    pub fn sign(&self, data: &[u8]) -> Vec<u8> {
        let mut sig = vec![0u8; self.size()];
        let rng = aws_lc_rs::rand::SystemRandom::new();
        self.sign.sign(&RSA_PKCS1_SHA256, &rng, data, &mut sig).expect("RSA signature");
        sig
    }

    /// RSA-OAEP (SHA-1) decryption of whole blocks.
    pub fn decrypt(&self, cipher: &[u8]) -> Result<Vec<u8>, CryptoError> {
        let key = OaepPrivateDecryptingKey::new(self.decrypt.clone())?;
        let block = key.key_size_bytes();
        if cipher.is_empty() || cipher.len() % block != 0 {
            return Err(CryptoError);
        }
        let mut out = Vec::with_capacity(cipher.len());
        let mut buf = vec![0u8; block];
        for c in cipher.chunks(block) {
            out.extend_from_slice(key.decrypt(&OAEP_SHA1_MGF1SHA1, c, &mut buf, None)?);
        }
        Ok(out)
    }
}

/// The public half of a client certificate.
pub struct PeerCert {
    pub der: Vec<u8>,
    /// SubjectPublicKeyInfo, for encryption.
    spki: Vec<u8>,
    /// RSAPublicKey (PKCS#1), for signature checks.
    rsa_public_key: Vec<u8>,
    /// Key size in bytes.
    pub size: usize,
}

impl PeerCert {
    /// Decodes a DER certificate with an RSA key.
    pub fn new(der: &[u8]) -> Result<PeerCert, CryptoError> {
        let (_, cert) = X509Certificate::from_der(der).map_err(|_| CryptoError)?;
        let pk = cert.public_key();
        let spki = pk.raw.to_vec();
        let size = PublicEncryptingKey::from_der(&spki)?.key_size_bytes();
        Ok(PeerCert { der: der.to_vec(), spki, rsa_public_key: pk.subject_public_key.data.to_vec(), size })
    }

    /// Checks an RSA PKCS#1 v1.5 SHA-256 signature made by this key.
    pub fn verify(&self, data: &[u8], sig: &[u8]) -> Result<(), CryptoError> {
        UnparsedPublicKey::new(&RSA_PKCS1_2048_8192_SHA256, &self.rsa_public_key).verify(data, sig)?;
        Ok(())
    }

    /// RSA-OAEP (SHA-1) encryption of `plain`, cut into blocks of
    /// `size - 42` bytes, each becoming `size` bytes.
    pub fn encrypt(&self, plain: &[u8], out: &mut Vec<u8>) -> Result<(), CryptoError> {
        let key = OaepPublicEncryptingKey::new(PublicEncryptingKey::from_der(&self.spki)?)?;
        for chunk in plain.chunks(self.size - OAEP_OVERHEAD) {
            let at = out.len();
            out.resize(at + self.size, 0);
            key.encrypt(&OAEP_SHA1_MGF1SHA1, chunk, &mut out[at..], None)?;
        }
        Ok(())
    }
}

/// P_SHA256 (RFC 5246 §5): expands `secret` and `seed` into `len` bytes.
pub fn p_sha256(secret: &[u8], seed: &[u8], len: usize) -> Vec<u8> {
    let key = hmac::Key::new(hmac::HMAC_SHA256, secret);
    let mut out = Vec::with_capacity(len + 32);
    let mut a = hmac::sign(&key, seed); // A(1)
    while out.len() < len {
        let mut ctx = hmac::Context::with_key(&key);
        ctx.update(a.as_ref());
        ctx.update(seed);
        out.extend_from_slice(ctx.sign().as_ref());
        a = hmac::sign(&key, a.as_ref()); // A(i + 1)
    }
    out.truncate(len);
    out
}

/// The keys protecting one direction of a channel.
pub struct SymKeys {
    signing: hmac::Key,
    encrypt: EncryptingKey,
    decrypt: DecryptingKey,
    iv: [u8; AES_BLOCK],
}

impl SymKeys {
    /// Part 6 §6.7.5: 32 bytes of signing key, 32 of encryption key and 16
    /// of IV, in that order, from P_SHA256(secret, seed).
    pub fn derive(secret: &[u8], seed: &[u8]) -> Result<SymKeys, CryptoError> {
        let m = p_sha256(secret, seed, 32 + 32 + AES_BLOCK);
        Ok(SymKeys {
            signing: hmac::Key::new(hmac::HMAC_SHA256, &m[..32]),
            encrypt: EncryptingKey::cbc(UnboundCipherKey::new(&AES_256, &m[32..64])?)?,
            decrypt: DecryptingKey::cbc(UnboundCipherKey::new(&AES_256, &m[32..64])?)?,
            iv: m[64..].try_into().unwrap(),
        })
    }

    /// HMAC-SHA256 of `data`.
    pub fn sign(&self, data: &[u8]) -> Vec<u8> {
        hmac::sign(&self.signing, data).as_ref().to_vec()
    }

    /// Checks an HMAC-SHA256 in constant time.
    pub fn verify(&self, data: &[u8], sig: &[u8]) -> bool {
        hmac::verify(&self.signing, data, sig).is_ok()
    }

    /// AES-256-CBC in place, without padding: `data` is whole blocks.
    pub fn encrypt(&self, data: &mut [u8]) -> Result<(), CryptoError> {
        let iv = EncryptionContext::Iv128(FixedLength::from(self.iv));
        self.encrypt.less_safe_encrypt(data, iv)?;
        Ok(())
    }

    /// AES-256-CBC decryption in place.
    pub fn decrypt(&self, data: &mut [u8]) -> Result<(), CryptoError> {
        if data.len() % AES_BLOCK != 0 {
            return Err(CryptoError);
        }
        self.decrypt.decrypt(data, DecryptionContext::Iv128(FixedLength::from(self.iv)))?;
        Ok(())
    }
}

/// Both directions of a channel, seen from the server.
pub struct ChannelKeys {
    /// What the client signs and encrypts with: we verify and decrypt.
    pub client: SymKeys,
    /// What we sign and encrypt with.
    pub server: SymKeys,
}

impl ChannelKeys {
    /// The client's keys come from (server nonce, client nonce), ours from
    /// (client nonce, server nonce): each side's keys are seeded by its own
    /// nonce.
    pub fn derive(client_nonce: &[u8], server_nonce: &[u8]) -> Result<ChannelKeys, CryptoError> {
        Ok(ChannelKeys {
            client: SymKeys::derive(server_nonce, client_nonce)?,
            server: SymKeys::derive(client_nonce, server_nonce)?,
        })
    }
}

/// Padding of an encrypted message (Part 6 §6.7.2.5): returns the padding
/// byte count `pad` such that `plain + pad + 1 (+1) + signature` is a whole
/// number of blocks. With `extra` (an RSA key above 2048 bits), the size
/// takes two bytes.
pub fn padding(plain: usize, signature: usize, block: usize, extra: bool) -> usize {
    let size_bytes = if extra { 2 } else { 1 };
    let rem = (plain + size_bytes + signature) % block;
    if rem == 0 {
        0
    } else {
        block - rem
    }
}

/// Appends the padding of [`padding`]: `pad + 1` bytes of value `pad` (low
/// byte), then the high byte with `extra`.
pub fn push_padding(buf: &mut Vec<u8>, pad: usize, extra: bool) {
    buf.extend(std::iter::repeat_n((pad & 0xFF) as u8, pad + 1));
    if extra {
        buf.push((pad >> 8) as u8);
    }
}

/// Length of `data` once its padding is removed; `None` if the padding is
/// malformed.
pub fn strip_padding(data: &[u8], extra: bool) -> Option<usize> {
    let (pad, size_bytes) = if extra {
        let hi = *data.last()? as usize;
        let lo = *data.get(data.len().checked_sub(2)?)? as usize;
        (hi << 8 | lo, 2)
    } else {
        (*data.last()? as usize, 1)
    };
    let end = data.len().checked_sub(pad + size_bytes)?;
    let low = (pad & 0xFF) as u8;
    data[end..end + pad].iter().all(|&b| b == low).then_some(end)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn p_sha256_matches_the_tls_vector() {
        // TLS 1.2 PRF test vector: P_SHA256 with the label folded into the seed.
        let secret = [0x9b, 0xbe, 0x43, 0x6b, 0xa9, 0x40, 0xf0, 0x17, 0xb1, 0x76, 0x52, 0x84, 0x9a, 0x71, 0xdb, 0x35];
        let mut seed = b"test label".to_vec();
        seed.extend_from_slice(&[
            0xa0, 0xba, 0x9f, 0x93, 0x6c, 0xda, 0x31, 0x18, 0x27, 0xa6, 0xf7, 0x96, 0xff, 0xd5, 0x19, 0x8c,
        ]);
        assert_eq!(
            p_sha256(&secret, &seed, 16),
            [0xe3, 0xf2, 0x29, 0xba, 0x72, 0x7b, 0xe1, 0x7b, 0x8d, 0x12, 0x26, 0x20, 0x55, 0x7c, 0xd4, 0x53]
        );
    }

    #[test]
    fn padding_round_trip() {
        for len in 0..64 {
            for extra in [false, true] {
                let pad = padding(len, 32, 16, extra);
                let mut buf = vec![7u8; len];
                push_padding(&mut buf, pad, extra);
                assert_eq!((buf.len() + 32) % 16, 0);
                assert_eq!(strip_padding(&buf, extra), Some(len));
            }
        }
    }
}
