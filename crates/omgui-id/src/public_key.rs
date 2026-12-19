use data_encoding::{BASE32_NOPAD, Encoding, HEXLOWER, HEXLOWER_PERMISSIVE};
use ed25519_dalek::VerifyingKey;
use omgui_util_api::error::{Errc, Error, OrCode, Result};
use std::fmt;
use std::str::FromStr;

#[derive(Copy, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct PublicKey(pub [u8; 32]);

impl PublicKey {
    pub fn as_bytes(&self) -> &[u8; 32] { &self.0 }
    pub fn from_hex(text: &str) -> Result<Self> { Self::decode(&HEXLOWER_PERMISSIVE, text) }
    pub fn fmt_short(&self) -> String { HEXLOWER.encode(&self.0[..5]) }
    fn decode(encoding: &Encoding, text: &str) -> Result<Self> {
        let bytes = encoding.decode(text.as_bytes()).ok().and_then(|b| b.try_into().ok());
        bytes.map(Self).ok_or_else(|| omgui_util_api::error::err(Errc::InvalidArgument, format!("not a public key: {text:?}")))
    }

    pub fn verify(&self, message: &[u8], signature: &[u8; 64]) -> bool {
        let signature = ed25519_dalek::Signature::from_bytes(signature);
        VerifyingKey::from_bytes(&self.0).is_ok_and(|key| key.verify_strict(message, &signature).is_ok())
    }
}

impl fmt::Display for PublicKey { fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result { f.write_str(&HEXLOWER.encode(&self.0)) } }

impl fmt::Debug for PublicKey { fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result { write!(f, "PublicKey({self})") } }

impl FromStr for PublicKey {
    type Err = Error;

    fn from_str(text: &str) -> Result<Self> {
        let key = if text.len() == 64 { Self::from_hex(text)? } else { Self::decode(&BASE32_NOPAD, &text.to_ascii_uppercase())? };
        VerifyingKey::from_bytes(&key.0).map(|_| key).or_code(Errc::InvalidArgument)
    }
}

impl From<omgui_bus_api::NodeKey> for PublicKey { fn from(key: omgui_bus_api::NodeKey) -> Self { Self(key.0) } }
impl From<PublicKey> for omgui_bus_api::NodeKey { fn from(key: PublicKey) -> Self { Self(key.0) } }
