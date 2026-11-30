//! The node keypair, where its seed lives between runs, its public key and the holder proof.

use std::fmt;
use std::io;
use std::path::{Path, PathBuf};
use std::str::FromStr;

use biscuit_auth::{Algorithm, KeyPair, PrivateKey};
use data_encoding::{BASE32_NOPAD, Encoding, HEXLOWER, HEXLOWER_PERMISSIVE};
use ed25519_dalek::{Signer, SigningKey, VerifyingKey};
use loa_util::error::{Context, Errc, Error, Result, fail};
use zeroize::Zeroizing;

use crate::OrCode;

/// Length of the secret seed, which is all that is stored.
const SEED_LEN: usize = 32;

/// This node's ed25519 keypair: its network address and signing key. Wiped on drop, never printed.
#[derive(Clone)]
pub struct NodeIdentity(SigningKey);

impl NodeIdentity {
    /// A fresh key from the OS random source, stored nowhere.
    pub fn generate() -> Result<Self> {
        let mut seed = Zeroizing::new([0u8; SEED_LEN]);
        getrandom::fill(seed.as_mut_slice()).or_code(Errc::Io)?;
        Ok(Self::from_secret_bytes(&seed))
    }

    pub fn from_secret_bytes(seed: &[u8; SEED_LEN]) -> Self { Self(SigningKey::from_bytes(seed)) }
    /// The seed; the network layer builds its iroh secret key from it.
    pub fn secret_bytes(&self) -> &[u8; SEED_LEN] { self.0.as_bytes() }
    pub fn public_key(&self) -> PublicKey { PublicKey(self.0.verifying_key().to_bytes()) }
    /// Signs `message` (pure Ed25519, RFC 8032).
    pub fn sign(&self, message: &[u8]) -> [u8; 64] { self.0.sign(message).to_bytes() }
    pub(crate) fn biscuit(&self) -> Result<KeyPair> {
        let private = PrivateKey::from_bytes(self.secret_bytes(), Algorithm::Ed25519).or_code(Errc::InvalidArgument)?;
        Ok(KeyPair::from(&private))
    }
}

impl fmt::Debug for NodeIdentity { fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result { write!(f, "NodeIdentity({})", self.public_key()) } }

/// A stored value that is not a 32 byte seed is an error and is never replaced: a new key would change the address.
fn seed_of(secret: &[u8]) -> Result<[u8; SEED_LEN]> {
    secret.try_into().or_else(|_| fail(Errc::Corrupt, format!("stored node key has {} bytes, expected {SEED_LEN}", secret.len())))
}

/// Where the loaded node key lives.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KeySource {
    Keychain,
    /// The key file, because the keychain could not be used.
    File { path: PathBuf, keychain_error: String },
    /// Memory only: neither store works, or the key was handed in.
    Memory { reason: String },
}

/// The app's node key: the OS keychain, else `<data_dir>/node.key`.
pub fn load_app_identity(data_dir: &Path) -> Result<(NodeIdentity, KeySource)> { load_identity(&Slot::Keychain, &data_dir.join("node.key")) }

/// Loads the seed from `primary`, or from `file` when `primary` is `Unsupported`, creating one on first run.
/// A key left in `file` moves into a working `primary`, so the address stays; other primary errors never switch.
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

/// Storage for the seed: the OS credential store's `loa`/`node-key` entry, or a file readable only by the user
/// (0600 on Unix, a protected owner-only DACL on Windows).
pub(crate) enum Slot {
    Keychain,
    File(PathBuf),
}

impl Slot {
    fn load(&self) -> Result<Option<Zeroizing<Vec<u8>>>> {
        match self {
            Slot::Keychain => match keychain()?.get_secret() {
                Ok(secret) => Ok(Some(Zeroizing::new(secret))),
                Err(keyring::Error::NoEntry) => Ok(None),
                Err(e) => Err(keychain_error(e)),
            },
            Slot::File(path) => Ok(loa_util::fs::read_optional(path).with_context(|| path.display())?.map(Zeroizing::new)),
        }
    }

    pub(crate) fn store(&self, secret: &[u8]) -> Result<()> {
        match self {
            Slot::Keychain => keychain()?.set_secret(secret).map_err(keychain_error),
            Slot::File(path) => store_private(path, secret).with_context(|| path.display()),
        }
    }

    /// Removing nothing succeeds.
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

fn keychain() -> Result<keyring::Entry> { keyring::Entry::new("loa", "node-key").map_err(keychain_error) }

/// Keeps only the error's text (some variants carry the stored bytes); `Unsupported` when no keychain can be used.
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

/// Publishes only a fully written, synced key. The Windows file gets its private DACL before another process can open it.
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
fn store_private(path: &Path, secret: &[u8]) -> io::Result<()> { loa_util::fs::write_atomic(path, secret, Some(0o600)) }

/// A node's ed25519 public key: its endpoint id and grant identity. Prints as iroh's endpoint id (64 lowercase hex).
#[derive(Copy, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct PublicKey(pub [u8; 32]);

impl PublicKey {
    pub fn as_bytes(&self) -> &[u8; 32] { &self.0 }
    /// The key from 64 hex characters, as stored; no curve check.
    pub fn from_hex(text: &str) -> Result<Self> { Self::decode(&HEXLOWER_PERMISSIVE, text) }
    fn decode(encoding: &Encoding, text: &str) -> Result<Self> {
        let bytes = encoding.decode(text.as_bytes()).ok().and_then(|b| b.try_into().ok());
        bytes.map(Self).ok_or_else(|| Error::new(Errc::InvalidArgument, format!("not a public key: {text:?}")))
    }

    /// True when `signature` is this key's over `message`. Strict, as in Biscuit: weak keys and malleable signatures fail.
    pub fn verify(&self, message: &[u8], signature: &[u8; 64]) -> bool {
        let signature = ed25519_dalek::Signature::from_bytes(signature);
        VerifyingKey::from_bytes(&self.0).is_ok_and(|key| key.verify_strict(message, &signature).is_ok())
    }
}

impl fmt::Display for PublicKey { fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result { f.write_str(&HEXLOWER.encode(&self.0)) } }

impl fmt::Debug for PublicKey { fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result { write!(f, "PublicKey({self})") } }

impl FromStr for PublicKey {
    type Err = Error;

    /// An endpoint id in hex or iroh's base32; fails unless the bytes are a curve point.
    fn from_str(text: &str) -> Result<Self> {
        let key = if text.len() == 64 { Self::from_hex(text)? } else { Self::decode(&BASE32_NOPAD, &text.to_ascii_uppercase())? };
        VerifyingKey::from_bytes(&key.0).map(|_| key).or_code(Errc::InvalidArgument)
    }
}

// One key, four views: iroh's endpoint id, the session bus key and Biscuit's key.
impl From<iroh_base::PublicKey> for PublicKey { fn from(key: iroh_base::PublicKey) -> Self { Self(*key.as_bytes()) } }
impl From<loa_bus::NodeKey> for PublicKey { fn from(key: loa_bus::NodeKey) -> Self { Self(key.0) } }
impl From<PublicKey> for loa_bus::NodeKey { fn from(key: PublicKey) -> Self { Self(key.0) } }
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

/// A fresh nonce per connection the holder signs, so proofs can't be replayed.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct Challenge(pub [u8; 32]);

impl Challenge {
    pub fn random() -> Result<Self> {
        let mut nonce = [0u8; 32];
        getrandom::fill(&mut nonce).or_code(Errc::Io)?;
        Ok(Self(nonce))
    }
}

/// The holder's signature over a challenge and the token it presents.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Proof(pub [u8; 64]);

fn proof_message(challenge: &Challenge, token: &[u8]) -> Vec<u8> { [b"loa-grant-proof/1\0".as_slice(), &challenge.0, token].concat() }

/// Signs `challenge` and `token`, binding both so the proof can't be reused.
pub fn prove(holder: &NodeIdentity, challenge: &Challenge, token: &[u8]) -> Proof { Proof(holder.sign(&proof_message(challenge, token))) }

pub(crate) fn proof_valid(holder: &PublicKey, challenge: &Challenge, token: &[u8], proof: &Proof) -> bool {
    holder.verify(&proof_message(challenge, token), &proof.0)
}
