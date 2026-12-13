//! R.3: security modes and policies, from the numbers and URIs a client
//! sends.

pub const URI_NONE: &str = "http://opcfoundation.org/UA/SecurityPolicy#None";
pub const URI_BASIC256SHA256: &str = "http://opcfoundation.org/UA/SecurityPolicy#Basic256Sha256";
pub const URI_AES128_SHA256_RSAOAEP: &str = "http://opcfoundation.org/UA/SecurityPolicy#Aes128_Sha256_RsaOaep";
pub const URI_AES256_SHA256_RSAPSS: &str = "http://opcfoundation.org/UA/SecurityPolicy#Aes256_Sha256_RsaPss";
pub const URI_ECC_NISTP256: &str = "http://opcfoundation.org/UA/SecurityPolicy#ECC_nistP256";
pub const URI_ECC_NISTP384: &str = "http://opcfoundation.org/UA/SecurityPolicy#ECC_nistP384";

/// The MessageSecurityMode of a channel.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Mode {
    None,
    Sign,
    SignAndEncrypt,
}

/// Given: the elliptic curve policies.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Curve {
    NistP256,
    NistP384,
}

impl Curve {
    pub fn from_uri(uri: &str) -> Option<Curve> {
        match uri {
            URI_ECC_NISTP256 => Some(Curve::NistP256),
            URI_ECC_NISTP384 => Some(Curve::NistP384),
            _ => None,
        }
    }

    pub fn uri(self) -> &'static str {
        match self {
            Curve::NistP256 => URI_ECC_NISTP256,
            Curve::NistP384 => URI_ECC_NISTP384,
        }
    }
}

/// A SecurityPolicy.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Policy {
    None,
    Basic256Sha256,
    Aes128Sha256RsaOaep,
    Aes256Sha256RsaPss,
    Ecc(Curve),
}

impl Mode {
    // R.3
    pub fn from_u32(v: u32) -> Option<Mode> {
        match v {
            1 => Some(Mode::None),
            2 => Some(Mode::Sign),
            3 => Some(Mode::SignAndEncrypt),
            _ => None,
        }
    }
}

impl Policy {
    // R.3
    pub fn from_uri(uri: &str) -> Option<Policy> {
        match uri {
            URI_NONE => Some(Policy::None),
            URI_BASIC256SHA256 => Some(Policy::Basic256Sha256),
            URI_AES128_SHA256_RSAOAEP => Some(Policy::Aes128Sha256RsaOaep),
            URI_AES256_SHA256_RSAPSS => Some(Policy::Aes256Sha256RsaPss),
            _ => Curve::from_uri(uri).map(Policy::Ecc),
        }
    }

    // R.3
    pub fn uri(self) -> &'static str {
        match self {
            Policy::None => URI_NONE,
            Policy::Basic256Sha256 => URI_BASIC256SHA256,
            Policy::Aes128Sha256RsaOaep => URI_AES128_SHA256_RSAOAEP,
            Policy::Aes256Sha256RsaPss => URI_AES256_SHA256_RSAPSS,
            Policy::Ecc(c) => c.uri(),
        }
    }
}
