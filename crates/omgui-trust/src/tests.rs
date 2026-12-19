use super::*;
use crate::key::{Slot, load_file_identity, load_identity};
use crate::scope::KINDS;
use omgui_bus_api::trust::folder_ancestors;
use proptest::prelude::*;
use crate::token::token_scopes;
use Action::*;
use futures::executor::block_on;
use data_encoding::BASE32_NOPAD;
use omgui_core_api::NodeId;
use omgui_util_api::error::{Errc, Error, Result};

const NOW: i64 = 1_800_000_000_000;
const TTL: i64 = 60_000;

fn key(byte: u8) -> NodeIdentity { NodeIdentity::from_secret_bytes(&[byte; 32]) }
fn scope(resource: Resource, action: Action) -> Scope { Scope::new(resource, [action]).unwrap() }
fn store() -> GrantStore { GrantStore::open(std::path::Path::new(":memory:")).unwrap() }
fn session(id: &str, project: Option<&str>, created_ms: i64) -> SessionFacts { SessionFacts { id: id.into(), project: project.map(str::to_owned), created_ms } }
fn abs(path: &str) -> String { if cfg!(windows) && path.starts_with('/') { format!("C:{}", path.replace('/', "\\")) } else { path.to_owned() } }
fn folder(path: &str) -> Resource { Resource::Folder { path: abs(path) } }
fn verify(root: &NodeIdentity, store: &GrantStore, holder: &NodeIdentity, token: &[u8], now: i64) -> Result<VerifiedGrant> {
    let challenge = Challenge([19; 32]);
    store.verify(&root.public_key(), token, &prove(holder, &challenge, token), &holder.public_key(), &challenge, now)
}
fn issue(root: &NodeIdentity, store: &GrantStore, holder: &NodeIdentity, scopes: Vec<Scope>, reshare: bool) -> IssuedGrant {
    store.issue(root, holder.public_key(), GrantSpec { scopes, ttl_ms: TTL, reshare, until_ms: None }, NOW).unwrap()
}
fn fails<T: std::fmt::Debug>(result: Result<T>, code: Errc, text: &str) -> bool { matches!(result, Err(Error { code: c, message }) if c == code && message.contains(text)) }

proptest! {
    #![proptest_config(ProptestConfig { failure_persistence: None, ..ProptestConfig::default() })]

    #[test]
    fn folder_ancestors_are_exact_absolute_prefixes(
        mut parts in prop::collection::vec("[a-zA-Z0-9_-][a-zA-Z0-9_.-]{0,12}", 0..12),
        position in 0usize..12,
        dot in prop_oneof![Just("."), Just("..")],
    ) {
        let path = |parts: &[String]| abs(&format!("/{}", parts.join("/")));
        let expected = (0..=parts.len()).map(|end| path(&parts[..end])).collect::<Vec<_>>();
        prop_assert_eq!(folder_ancestors(&path(&parts)), Some(expected));
        parts.insert(position % (parts.len() + 1), dot.into());
        prop_assert_eq!(folder_ancestors(&path(&parts)), None);
    }

    #[test]
    fn reshared_expiry_is_bounded_by_parent(elapsed in 0..TTL, ttl_ms in 1..=2 * TTL) {
        let (root, alice, bob) = (key(1), key(2), key(3));
        let alice_store = store();
        let parent = issue(&root, &store(), &alice, vec![scope(folder("/srv"), Read)], true);
        alice_store.receive(&alice.public_key(), &root.public_key(), &parent.token).unwrap();
        let narrowing = Narrowing { scopes: None, ttl_ms, reshare: false };
        let child = alice_store.reshare(&alice, &parent.id, bob.public_key(), narrowing, NOW + elapsed).unwrap();
        prop_assert_eq!(child.expires_ms, parent.expires_ms.min(NOW + elapsed + ttl_ms));
    }
}

#[test]
fn authorize_matrix_covers_every_kind_and_prefix_traps() {
    let (root, alice, store) = (key(1), key(2), store());
    let given = vec![
        scope(Resource::Session { id: "one".into() }, Suggest),
        scope(Resource::Prompt { session: "two".into(), turn: NodeId(3) }, View),
        scope(Resource::Project { id: "work".into() }, Fork),
        scope(Resource::FutureSessions { after_ms: NOW }, Drive),
        scope(Resource::Ssh { host: "box".into() }, Read),
        scope(Resource::Surface { uri: "surface://browser/tab".into() }, View),
        scope(Resource::Sandbox, Exec),
        scope(folder("/srv/share"), Write),
    ];
    let issued = issue(&root, &store, &alice, given.clone(), false);
    let grant = verify(&root, &store, &alice, &issued.token, NOW).unwrap();
    let (one, two, onex) = (session("one", None, 0), session("two", None, 0), session("one-more", None, 0));
    let (work, new, old) = (session("w", Some("work"), 0), session("n", None, NOW), session("o", Some("workshop"), NOW - 1));
    let paths = ["/srv/share/docs/deep", "/srv/share", "/srv/shared", "/srv", "srv/share", "/srv/share/../etc"].map(abs);
    let rows = [
        (Request::session(Suggest, &one), true), (Request::session(View, &one), true), (Request::session(Drive, &one), false),
        (Request::session(View, &onex), false), (Request::turn(View, &two, NodeId(3)), true), (Request::turn(View, &two, NodeId(4)), false),
        (Request::session(View, &two), false), (Request::session(Fork, &work), true), (Request::session(Drive, &work), false),
        (Request::session(Drive, &new), true), (Request::session(View, &old), false), (Request::ssh(Read, "box"), true),
        (Request::ssh(Exec, "box"), false), (Request::ssh(Read, "box2"), false), (Request::surface(View, "surface://browser/tab"), true),
        (Request::surface(Drive, "surface://browser/tab"), false), (Request::surface(View, "surface://browser/tab2"), false),
        (Request::sandbox(Exec), true), (Request::folder(Write, &paths[0]), true), (Request::folder(Read, &paths[1]), true),
        (Request::folder(Read, &paths[2]), false), (Request::folder(Read, &paths[3]), false), (Request::folder(Read, &paths[4]), false),
        (Request::folder(Read, &paths[5]), false), (Request::ssh(Read, "/srv/share"), false),
    ];
    for (request, allowed) in rows {
        let result = grant.authorize(&request, NOW);
        assert!(if allowed { result.is_ok() } else { fails(result.clone(), Errc::PermissionDenied, "right on this") }, "{request:?}: {result:?}");
    }
    assert!(fails(grant.authorize(&Request::sandbox(Exec), NOW + TTL), Errc::PermissionDenied, "expired"));
    let sorted = |mut s: Vec<Scope>| { s.sort_by_key(|s| format!("{:?}", s.resource)); s };
    assert_eq!(sorted(token_scopes(&issued.token, &root.public_key()).unwrap()), sorted(given));
    assert!(fails(Scope::new(Resource::Ssh { host: "b".into() }, [View]), Errc::InvalidArgument, "`view`"));
    assert!(fails(Scope::new(Resource::Project { id: "p".into() }, []), Errc::InvalidArgument, "at least one action"));
    assert_eq!(Scope::new(Resource::Surface { uri: "s".into() }, [Drive]).unwrap().actions, [View, Drive].into());
    for bad in ["relative", "/a/../b", "/a/", "/a//b", ""] {
        assert!(fails(Scope::new(folder(bad), [Read]), Errc::InvalidArgument, "normalized absolute path"), "{bad:?}");
    }
}

#[test]
fn reshare_chain_narrows_needs_the_holder_key_and_stops_at_revocation() {
    let (root, alice, bob, carol) = (key(6), key(7), key(8), key(9));
    let (issuer, alice_store, bob_store, carol_store) = (store(), store(), store(), store());
    let one = Resource::Session { id: "one".into() };
    let parent = issue(&root, &issuer, &alice, vec![scope(one.clone(), Drive), scope(folder("/srv"), Write)], true);
    alice_store.receive(&alice.public_key(), &root.public_key(), &parent.token).unwrap();
    let narrowing = Narrowing { scopes: Some(vec![scope(one, View), scope(folder("/srv/docs"), Read)]), ttl_ms: 2 * TTL, reshare: true };
    let child = alice_store.reshare(&alice, &parent.id, bob.public_key(), narrowing, NOW).unwrap();
    assert_eq!(child.expires_ms, parent.expires_ms);

    let nonce = Challenge([17; 32]);
    let stolen = prove(&carol, &nonce, &child.token);
    let present = |who: &NodeIdentity| issuer.verify(&root.public_key(), &child.token, &stolen, &who.public_key(), &nonce, NOW);
    assert!(fails(present(&carol), Errc::PermissionDenied, "was issued to"));
    assert!(fails(present(&bob), Errc::Auth, "proof"));

    let grant = verify(&root, &issuer, &bob, &child.token, NOW).unwrap();
    assert_eq!(grant.chain().len(), 2);
    let s1 = session("one", None, NOW);
    assert!(grant.authorize(&Request::session(View, &s1), NOW).is_ok());
    assert!(grant.authorize(&Request::folder(Read, &abs("/srv/docs/x")), NOW).is_ok());
    for denied in [Request::session(Drive, &s1), Request::folder(Read, &abs("/srv")), Request::folder(Write, &abs("/srv/docs"))] {
        assert!(fails(grant.authorize(&denied, NOW), Errc::PermissionDenied, "re-share 1 narrowed"), "{denied:?}");
    }

    bob_store.receive(&bob.public_key(), &root.public_key(), &child.token).unwrap();
    let last = Narrowing { scopes: Some(vec![scope(folder("/srv/docs"), Read)]), ttl_ms: TTL, reshare: false };
    let grandchild = bob_store.reshare(&bob, &child.id, carol.public_key(), last, NOW).unwrap();
    let carols = verify(&root, &issuer, &carol, &grandchild.token, NOW).unwrap();
    assert!(carols.authorize(&Request::folder(Read, &abs("/srv/docs")), NOW).is_ok());
    assert!(carols.authorize(&Request::session(View, &s1), NOW).is_err());
    carol_store.receive(&carol.public_key(), &root.public_key(), &grandchild.token).unwrap();
    let again = Narrowing { scopes: None, ttl_ms: TTL, reshare: false };
    assert!(fails(carol_store.reshare(&carol, &grandchild.id, alice.public_key(), again, NOW), Errc::PermissionDenied, "may not be re-shared"));

    issuer.revoke(&root.public_key(), &parent.id, NOW + 1).unwrap();
    assert!(fails(verify(&root, &issuer, &carol, &grandchild.token, NOW + 2), Errc::PermissionDenied, "revoked"));
    assert!(fails(issuer.renew(&root, &parent.id, &alice.public_key(), NOW + 2), Errc::PermissionDenied, "revoked"));
}

#[test]
fn renewal_refreshes_honours_the_end_and_stops_after_refusal() {
    let (root, alice, issuer, holder) = (key(15), key(16), store(), store());
    let issued = issue(&root, &issuer, &alice, vec![scope(Resource::Session { id: "s".into() }, View)], false);
    holder.receive(&alice.public_key(), &root.public_key(), &issued.token).unwrap();
    assert!(fails(issuer.renew(&root, &issued.id, &key(99).public_key(), NOW), Errc::PermissionDenied, "doesn't hold"));
    let renew = |_: PublicKey, id: GrantId| {
        let answer = issuer.renew(&root, &id, &alice.public_key(), NOW + 40_000).map(|g| g.token);
        async move { answer.map_err(|e| omgui_util_api::error::err(Errc::Rejected, e.message)) }
    };
    let round = |now| block_on(holder.renew_due(&alice.public_key(), 30_000, now, renew)).unwrap();
    assert!(round(NOW + 20_000).is_empty());
    assert!(matches!(round(NOW + 40_000).as_slice(), [(_, Ok(_))]));

    let until = NOW + TTL / 2;
    assert_eq!(issuer.extend(&root, &issued.id, Some(until), NOW).unwrap().expires_ms, until);
    assert!(fails(issuer.renew(&root, &issued.id, &alice.public_key(), until), Errc::PermissionDenied, "has ended"));
    issuer.extend(&root, &issued.id, None, until).unwrap();
    let records = issuer.issued().unwrap();
    assert_eq!((records.len(), records[0].holder, records[0].until_ms), (1, alice.public_key(), None));

    issuer.revoke(&root.public_key(), &issued.id, NOW + 41_000).unwrap();
    assert!(issuer.issued().unwrap()[0].revoked_ms.is_some());
    assert!(matches!(round(NOW + 80_000).as_slice(), [(_, Err(Error { code: Errc::Rejected, .. }))]));
    assert!(round(NOW + 200_000).is_empty());
}

#[test]
fn key_file_migrates_into_the_primary_store_and_bad_values_never_switch() {
    let dir = std::env::temp_dir().join(format!("omgui-trust-keys-{}", std::process::id()));
    let (primary, file) = (dir.join("primary.key"), dir.join("node.key"));
    Slot::File(file.clone()).store(&[5; 32]).unwrap();
    #[cfg(unix)]
    assert_eq!(std::os::unix::fs::PermissionsExt::mode(&std::fs::metadata(&file).unwrap().permissions()) & 0o777, 0o600);
    let (moved, source) = load_identity(&Slot::File(primary.clone()), &file).unwrap();
    assert_eq!((moved.public_key(), source), (key(5).public_key(), KeySource::Keychain));
    assert!(!file.exists() && std::fs::read(&primary).unwrap() == [5; 32]);
    std::fs::write(&primary, [1, 2, 3]).unwrap();
    assert!(fails(load_identity(&Slot::File(primary), &file), Errc::Corrupt, "3 bytes"));
    assert!(!file.exists());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_file_only_identity_is_created_once_and_reloaded() {
    let dir = std::env::temp_dir().join(format!("omgui-trust-file-key-{}", std::process::id()));
    let file = dir.join("node.key");
    let (created, source) = load_file_identity(&file, "off".into()).unwrap();
    assert_eq!(source, KeySource::File { path: file.clone(), keychain_error: "off".into() });
    assert_eq!(load_file_identity(&file, "off".into()).unwrap().0.public_key(), created.public_key());
    std::fs::write(&file, [1, 2, 3]).unwrap();
    assert!(fails(load_file_identity(&file, "off".into()), Errc::Corrupt, "3 bytes"));
    let _ = std::fs::remove_dir_all(&dir);
}

#[cfg(windows)]
#[test]
fn persisted_key_does_not_inherit_access() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("node.key");
    Slot::File(path.clone()).store(&[7; 32]).unwrap();
    Slot::File(path.clone()).store(&[8; 32]).unwrap();
    assert_eq!(std::fs::read(&path).unwrap(), [8; 32]);
    let out = std::process::Command::new("icacls.exe").arg(&path).output().unwrap();
    let text = String::from_utf8_lossy(&out.stdout);
    assert_eq!(text.lines().take_while(|line| !line.trim().is_empty()).count(), 1, "{text}");
    assert!(!text.contains("(I)"), "{text}");
    let who = std::process::Command::new("whoami").output().unwrap();
    let account = String::from_utf8_lossy(&who.stdout).trim().to_lowercase();
    assert!(text.lines().next().unwrap().to_lowercase().contains(&format!("{account}:(f)")), "{text}");
}

#[test]
fn one_key_for_biscuit_and_the_bus() {
    let id = key(42);
    let public = id.public_key();
    assert_eq!(PublicKey::from(omgui_bus_api::NodeKey::from(public)), public);
    assert_eq!(public.as_bytes(), public.to_string().parse::<PublicKey>().unwrap().as_bytes());
    let b32 = BASE32_NOPAD.encode(public.as_bytes());
    assert_eq!(b32.parse::<PublicKey>().unwrap(), public);
    assert_eq!(b32.to_ascii_lowercase().parse::<PublicKey>().unwrap(), public);
    let biscuit = crate::key::biscuit_key(public).unwrap();
    assert_eq!(biscuit.to_bytes().as_slice(), public.as_bytes());
    assert_eq!(crate::key::public_key(&biscuit).unwrap(), public);
    let signature = id.sign(b"dial me");
    assert!(public.verify(b"dial me", &signature) && !public.verify(b"dial you", &signature));
    assert!("not a key".parse::<PublicKey>().is_err());
}

#[test]
fn tokens_minted_before_the_kind_table_still_verify() {
    let token = include_bytes!("../tests/fixtures/v1_reshared_token.bin");
    let (root, store) = (key(1), store());
    let grant = verify(&root, &store, &key(3), token, NOW).unwrap();
    assert_eq!(grant.chain().len(), 2);
    let one = session("one", None, 0);
    assert!(grant.authorize(&Request::session(View, &one), NOW).is_ok());
    if cfg!(unix) {
        assert!(grant.authorize(&Request::folder(Read, "/srv/share/docs/a"), NOW).is_ok());
    }
    assert!(fails(grant.authorize(&Request::session(Drive, &one), NOW), Errc::PermissionDenied, "narrowed"));
    assert!(fails(grant.authorize(&Request::sandbox(Exec), NOW), Errc::PermissionDenied, "narrowed"));
    let scopes = token_scopes(token, &root.public_key()).unwrap();
    assert_eq!(scopes.len(), KINDS.len());
    assert!(scopes.contains(&scope(Resource::Prompt { session: "two".into(), turn: NodeId(3) }, View)));
    assert!(scopes.contains(&scope(Resource::FutureSessions { after_ms: NOW }, Suggest)));
}
const TLS_CLIENT: &[u8] = b"TLS 1.3, client CertificateVerify\0";
const TLS_SERVER: &[u8] = b"TLS 1.3, server CertificateVerify\0";

fn tls_transcript(prefix: &[u8], hash_len: usize) -> Vec<u8> {
    let mut transcript = vec![0x20; 64];
    transcript.extend_from_slice(prefix);
    transcript.extend(vec![0xab; hash_len]);
    transcript
}

#[test]
fn sign_tls13_verify_accepts_only_tls13_transcripts() {
    let id = key(7);
    let public = id.public_key();
    for prefix in [TLS_CLIENT, TLS_SERVER] {
        for hash_len in [32, 48] {
            let transcript = tls_transcript(prefix, hash_len);
            let signature = id.sign_tls13_verify(&transcript).unwrap_or_else(|e| panic!("{prefix:?} {hash_len}-byte hash: {e}"));
            assert!(public.verify(&transcript, &signature), "{prefix:?} {hash_len}-byte hash");
        }
    }
    let reject = |transcript: &[u8]| match id.sign_tls13_verify(transcript) {
        Err(err) => assert_eq!(err.code, Errc::PermissionDenied, "expected PermissionDenied for {transcript:?}, got {err:?}"),
        Ok(_) => panic!("accepted non-TLS transcript: {:?}", transcript),
    };
    reject(b"");
    reject(b"hello");
    reject(b"some arbitrary string that is not a tls transcript");
    reject(&[b"omgui-grant-proof/1\0".as_slice(), &[0u8; 32][..], b"capability token bytes".as_slice()].concat());
    for (prefix, len) in [(TLS_CLIENT, 31), (TLS_SERVER, 31), (TLS_CLIENT, 33), (TLS_SERVER, 64)] {
        reject(&tls_transcript(prefix, len));
    }
    let mutate = |i: usize, value: u8| { let mut t = tls_transcript(TLS_CLIENT, 32); t[i] = value; reject(&t); };
    mutate(80, b'X');
    mutate(97, b'?');
    let mut no_spaces = tls_transcript(TLS_CLIENT, 32);
    no_spaces[..64].fill(0);
    reject(&no_spaces);
}

fn next_tlv<'a>(bytes: &'a [u8], pos: &mut usize) -> (u8, &'a [u8], &'a [u8]) {
    let start = *pos;
    let tag = bytes[start];
    *pos += 1;
    let mut len = bytes[*pos] as usize;
    *pos += 1;
    if len & 0x80 != 0 {
        let n = len & 0x7f;
        len = 0;
        for _ in 0..n { len = len << 8 | bytes[*pos] as usize; *pos += 1; }
    }
    let end = *pos + len;
    let out = (tag, &bytes[*pos..end], &bytes[start..end]);
    *pos = end;
    out
}

fn items(bytes: &[u8]) -> Vec<(u8, &[u8])> {
    let mut out = Vec::new();
    let mut pos = 0;
    while pos < bytes.len() {
        let (tag, content, _) = next_tlv(bytes, &mut pos);
        out.push((tag, content));
    }
    out
}

fn assert_cn_localhost(name: &[u8]) {
    let rdns = items(name);
    assert_eq!(rdns.len(), 1, "one RDN");
    let attrs = items(rdns[0].1);
    assert_eq!(attrs.len(), 1, "one attribute");
    let pairs = items(attrs[0].1);
    assert_eq!(pairs.len(), 2);
    assert_eq!(pairs[0].1, [0x55u8, 0x04, 0x03], "CN OID");
    assert_eq!(pairs[1], (0x0c, b"localhost".as_slice()), "UTF8String localhost");
}

fn assert_extensions(content: &[u8]) {
    let exts = items(content);
    assert_eq!(exts.len(), 2, "basicConstraints + subjectAltName");
    let (mut bc, mut san) = (false, false);
    for ext in exts {
        let fields = items(ext.1);
        if fields[0].1 == [0x55u8, 0x1d, 0x13] {
            bc = true;
            assert_eq!(fields[1], (0x01, &[0xff][..]), "basicConstraints is critical");
            assert_eq!(fields[2], (0x04, &[0x30, 0x00][..]), "cA FALSE");
        } else if fields[0].1 == [0x55u8, 0x1d, 0x11] {
            san = true;
            assert_eq!(fields[1].0, 0x04, "SAN wraps GeneralNames in an OCTET STRING");
            let gns = items(fields[1].1);
            assert_eq!(items(gns[0].1), [(0x82, b"localhost".as_slice())], "dNSName localhost");
        } else {
            panic!("unexpected extension {:?}", fields[0].1);
        }
    }
    assert!(bc && san, "both basicConstraints and SAN present");
}

#[test]
fn self_signed_tls_cert_der_is_a_valid_v3_ed25519_leaf() {
    let id = key(9);
    let public = id.public_key();
    let der = id.self_signed_tls_cert_der();

    let mut pos = 0;
    let (tag, cert, _) = next_tlv(&der, &mut pos);
    assert_eq!((tag, pos), (0x30, der.len()), "certificate SEQUENCE spanning all of der");
    let mut pos = 0;
    let (tag, tbs, tbs_tlv) = next_tlv(cert, &mut pos);
    assert_eq!(tag, 0x30);
    let (tag, sigalg, _) = next_tlv(cert, &mut pos);
    assert_eq!((tag, items(sigalg)), (0x30, vec![(0x06, &[0x2b, 0x65, 0x70][..])]), "signatureAlgorithm id-Ed25519");
    let (tag, signature, _) = next_tlv(cert, &mut pos);
    assert_eq!((tag, pos, signature[0], signature.len()), (0x03, cert.len(), 0, 65), "signature BIT STRING, zero unused bits, 64-byte sig, walk ends at content end");
    assert!(public.verify(tbs_tlv, signature[1..].try_into().unwrap()), "self-signature must verify over the full tbsCertificate TLV");

    let fields = items(tbs);
    assert_eq!(fields.len(), 8, "v3 TBSCertificate has 8 fields");
    assert_eq!(fields[0], (0xa0, &[0x02, 0x01, 0x02][..]), "EXPLICIT [0] version v3");
    assert_eq!(fields[1], (0x02, &[0x01][..]), "serial number 1");
    assert_eq!(items(fields[2].1), [(0x06, &[0x2b, 0x65, 0x70][..])], "id-Ed25519");
    assert_cn_localhost(fields[3].1);
    assert_eq!(items(fields[4].1), [(0x17, b"200101000000Z".as_slice()), (0x18, b"20991231235959Z".as_slice())], "validity notBefore/notAfter");
    assert_cn_localhost(fields[5].1);
    let spki = items(fields[6].1);
    assert_eq!((spki.len(), spki[1].0), (2, 0x03));
    assert_eq!(items(spki[0].1), [(0x06, &[0x2b, 0x65, 0x70][..])], "id-Ed25519");
    assert_eq!(spki[1].1, [&[0u8][..], &public.as_bytes()[..]].concat(), "exact 32-byte ed25519 SPKI");
    assert_eq!(fields[7].0, 0xa3, "extensions are [3] EXPLICIT");
    let exts = items(fields[7].1);
    assert_eq!((exts.len(), exts[0].0), (1, 0x30), "one Extensions SEQUENCE");
    assert_extensions(exts[0].1);
}
