use std::fmt;
use std::io;
use std::path::{Path, PathBuf};
use std::str::FromStr;

use biscuit_auth::{Algorithm, KeyPair, PrivateKey};
use data_encoding::{BASE32_NOPAD, Encoding, HEXLOWER, HEXLOWER_PERMISSIVE};
use ed25519_dalek::{Signer, SigningKey, VerifyingKey};
use omgui_util::error::{Context, Errc, Error, Result, fail};
use zeroize::Zeroizing;

use omgui_util::error::OrCode;

const SEED_LEN: usize = 32;

#[derive(Clone)]
pub struct NodeIdentity(SigningKey);

impl NodeIdentity {
    pub fn generate() -> Result<Self> {
        let mut seed = Zeroizing::new([0u8; SEED_LEN]);
        getrandom::fill(seed.as_mut_slice()).or_code(Errc::Io)?;
        Ok(Self::from_secret_bytes(&seed))
    }

    pub fn from_secret_bytes(seed: &[u8; SEED_LEN]) -> Self { Self(SigningKey::from_bytes(seed)) }
    pub fn secret_bytes(&self) -> &[u8; SEED_LEN] { self.0.as_bytes() }
    pub fn public_key(&self) -> PublicKey { PublicKey(self.0.verifying_key().to_bytes()) }
    pub fn sign(&self, message: &[u8]) -> [u8; 64] { self.0.sign(message).to_bytes() }
    pub(crate) fn biscuit(&self) -> Result<KeyPair> {
        let private = PrivateKey::from_bytes(self.secret_bytes(), Algorithm::Ed25519).or_code(Errc::InvalidArgument)?;
        Ok(KeyPair::from(&private))
    }
}

impl fmt::Debug for NodeIdentity { fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result { write!(f, "NodeIdentity({})", self.public_key()) } }

fn seed_of(secret: &[u8]) -> Result<[u8; SEED_LEN]> {
    secret.try_into().or_else(|_| fail(Errc::Corrupt, format!("stored node key has {} bytes, expected {SEED_LEN}", secret.len())))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KeySource {
    Keychain,
    File { path: PathBuf, keychain_error: String },
    Memory { reason: String },
}

pub fn load_app_identity(data_dir: &Path) -> Result<(NodeIdentity, KeySource)> { load_identity(&Slot::Keychain, &data_dir.join("node.key")) }

pub(crate) fn load_identity(primary: &Slot, file: &Path) -> Result<(NodeIdentity, KeySource)> {
    let fallback = Slot::File(file.to_owned());
    let (active, source) = match primary.load() {
        Ok(Some(secret)) => return Ok((NodeIdentity::from_secret_bytes(&seed_of(&secret)?), KeySource::Keychain)),
        Ok(None) => (primary, KeySource::Keychain),
        Err(e) if e.code == Errc::Unsupported => (&fallback, KeySource::File { path: file.to_owned(), keychain_error: e.msg }),
        Err(e) => return Err(e),
    };
    let Some(secret) = fallback.load()? else {
        let identity = NodeIdentity::generate()?;
        active.store(identity.secret_bytes())?;
        return Ok((identity, source));
    };
    let identity = NodeIdentity::from_secret_bytes(&seed_of(&secret)?);
    if source == KeySource::Keychain {
        primary.store(identity.secret_bytes())?;
        fallback.delete()?;
    }
    Ok((identity, source))
}

pub(crate) enum Slot {
    Keychain,
    File(PathBuf),
}

impl Slot {
    fn load(&self) -> Result<Option<Zeroizing<Vec<u8>>>> {
        match self {
            Slot::Keychain => match keychain()?.get_secret() {
                Ok(secret) => Ok(Some(Zeroizing::new(secret))),
                Err(keyring::Error::NoEntry) => migrate_legacy_keychain(),
                Err(e) => Err(keychain_error(e)),
            },
            Slot::File(path) => Ok(omgui_util::fs::read_optional(path).with_context(|| path.display())?.map(Zeroizing::new)),
        }
    }

    pub(crate) fn store(&self, secret: &[u8]) -> Result<()> {
        match self {
            Slot::Keychain => keychain()?.set_secret(secret).map_err(keychain_error),
            Slot::File(path) => store_private(path, secret).with_context(|| path.display()),
        }
    }

    fn delete(&self) -> Result<()> {
        match self {
            Slot::Keychain => match keychain()?.delete_credential() {
                Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
                Err(e) => Err(keychain_error(e)),
            },
            Slot::File(path) => match std::fs::remove_file(path) {
                Err(e) if e.kind() != io::ErrorKind::NotFound => fail(Errc::Io, format!("{}: {e}", path.display())),
                _ => Ok(()),
            },
        }
    }
}

fn keychain() -> Result<keyring::Entry> { keyring::Entry::new("omgui", "node-key").map_err(keychain_error) }

/// Moves a key stored under the pre-rename service name to the current one, so the node identity survives the rename.
fn migrate_legacy_keychain() -> Result<Option<Zeroizing<Vec<u8>>>> {
    let legacy = keyring::Entry::new("loa", "node-key").map_err(keychain_error)?;
    let secret = match legacy.get_secret() {
        Ok(secret) => Zeroizing::new(secret),
        Err(keyring::Error::NoEntry) => return Ok(None),
        Err(e) => return Err(keychain_error(e)),
    };
    keychain()?.set_secret(&secret).map_err(keychain_error)?;
    match legacy.delete_credential() {
        Ok(()) | Err(keyring::Error::NoEntry) => Ok(Some(secret)),
        Err(e) => Err(keychain_error(e)),
    }
}

fn keychain_error(e: keyring::Error) -> Error {
    match e {
        keyring::Error::NoDefaultStore => Error::new(Errc::Unsupported, "no platform credential store"),
        keyring::Error::NoStorageAccess(_) | keyring::Error::PlatformFailure(_) => Error::new(Errc::Unsupported, e.to_string()),
        e => Error::new(Errc::Io, format!("os keychain: {e}")),
    }
}

#[cfg(windows)]
#[path = "private_file.rs"]
mod private_file;

#[cfg(windows)]
fn store_private(path: &Path, secret: &[u8]) -> io::Result<()> {
    let dir = path.parent().filter(|dir| !dir.as_os_str().is_empty()).unwrap_or(Path::new("."));
    std::fs::create_dir_all(dir)?;
    let mut file = tempfile::Builder::new().prefix(".node-key-").make_in(dir, private_file::create)?;
    io::Write::write_all(file.as_file_mut(), secret)?;
    file.as_file().sync_all()?;
    file.persist(path).map_err(|e| e.error)?;
    Ok(())
}

#[cfg(not(windows))]
fn store_private(path: &Path, secret: &[u8]) -> io::Result<()> { omgui_util::fs::write_atomic(path, secret, Some(0o600)) }

#[derive(Copy, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct PublicKey(pub [u8; 32]);

impl PublicKey {
    pub fn as_bytes(&self) -> &[u8; 32] { &self.0 }
    pub fn from_hex(text: &str) -> Result<Self> { Self::decode(&HEXLOWER_PERMISSIVE, text) }
    fn decode(encoding: &Encoding, text: &str) -> Result<Self> {
        let bytes = encoding.decode(text.as_bytes()).ok().and_then(|b| b.try_into().ok());
        bytes.map(Self).ok_or_else(|| Error::new(Errc::InvalidArgument, format!("not a public key: {text:?}")))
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

impl From<iroh_base::PublicKey> for PublicKey { fn from(key: iroh_base::PublicKey) -> Self { Self(*key.as_bytes()) } }
impl From<omgui_bus::NodeKey> for PublicKey { fn from(key: omgui_bus::NodeKey) -> Self { Self(key.0) } }
impl From<PublicKey> for omgui_bus::NodeKey { fn from(key: PublicKey) -> Self { Self(key.0) } }
impl TryFrom<PublicKey> for iroh_base::PublicKey {
    type Error = Error;
    fn try_from(key: PublicKey) -> Result<Self> { Self::from_bytes(&key.0).or_code(Errc::InvalidArgument) }
}
impl TryFrom<PublicKey> for biscuit_auth::PublicKey {
    type Error = Error;
    fn try_from(key: PublicKey) -> Result<Self> { Self::from_bytes(&key.0, Algorithm::Ed25519).or_code(Errc::InvalidArgument) }
}
impl TryFrom<&biscuit_auth::PublicKey> for PublicKey {
    type Error = Error;
    fn try_from(key: &biscuit_auth::PublicKey) -> Result<Self> {
        key.to_bytes().try_into().map(Self).or_else(|_| fail(Errc::InvalidArgument, "not an ed25519 key"))
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct Challenge(pub [u8; 32]);

impl Challenge {
    pub fn random() -> Result<Self> {
        let mut nonce = [0u8; 32];
        getrandom::fill(&mut nonce).or_code(Errc::Io)?;
        Ok(Self(nonce))
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Proof(pub [u8; 64]);

fn proof_message(challenge: &Challenge, token: &[u8]) -> Vec<u8> { [b"omgui-grant-proof/1\0".as_slice(), &challenge.0, token].concat() }

pub fn prove(holder: &NodeIdentity, challenge: &Challenge, token: &[u8]) -> Proof { Proof(holder.sign(&proof_message(challenge, token))) }

pub(crate) fn proof_valid(holder: &PublicKey, challenge: &Challenge, token: &[u8], proof: &Proof) -> bool {
    holder.verify(&proof_message(challenge, token), &proof.0)
}
