// SPDX-License-Identifier: Apache-2.0

//! The seal and open of a credential blob of each type: the AAD binding, the blob layout, the key
//! ids and the key ring.

use std::path::PathBuf;

use paigasus_model_seal::{
    AgentCredentialAad, BLOB_OVERHEAD, BLOB_VERSION, CredentialAad, KeyFileError, KeyRing, KeyRingError, KeyRingLoadError, OpenError, RecipientPublicKey, ScopeRef, SealContext, SealError,
    UsageExportAad, blob_key_id, open, open_agent_credential, open_usage_export, seal, seal_agent_credential, seal_usage_export,
};
use uuid::Uuid;
use zeroize::Zeroizing;

fn unhex(s: &str) -> Vec<u8> {
    (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).expect("hex")).collect()
}

fn arr(s: &str) -> [u8; 32] {
    unhex(s).try_into().expect("32 bytes")
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

// Two X25519 key pairs from RFC 7748 section 6.1 (Alice and Bob).
const SK1: &str = "77076d0a7318a57d3c16c17251b26645df4c2f87ebc0992ab177fba51db92c2a";
const PK1: &str = "8520f0098930a754748b7ddcb43ef75a0dbf3a0d26381af4eba4a98eaa9b4e6a";
const SK2: &str = "5dab087e624a8a4b79e17f8b83800ee66f3bb1292618b6fd1c2f8b27ff88e0eb";
const PK2: &str = "de9edb7d7b7dc1b4d35b61c2ece435373f8343c85b78674dadfc7e146f882b4f";

const SECRET: &str = "sk-test-abcdefghijklmnopqrstuvwxyz0123456789";

fn pk1() -> RecipientPublicKey {
    RecipientPublicKey::from_bytes(arr(PK1))
}

fn pk2() -> RecipientPublicKey {
    RecipientPublicKey::from_bytes(arr(PK2))
}

fn ring(sks: &[&str]) -> KeyRing {
    KeyRing::new(sks.iter().map(|s| Zeroizing::new(arr(s))).collect()).expect("ring")
}

fn org() -> Uuid {
    Uuid::from_u128(0x0193_0000_0000_7000_8000_0000_0000_0001)
}

fn team() -> Uuid {
    Uuid::from_u128(0x0193_0000_0000_7000_8000_0000_0000_0002)
}

fn cred() -> Uuid {
    Uuid::from_u128(0x0193_0000_0000_7000_8000_0000_0000_0003)
}

fn aad() -> CredentialAad<'static> {
    CredentialAad {
        org: org(),
        scope: ScopeRef::Team(team()),
        credential_id: cred(),
        generation: 3,
        provider: "openai",
        base_url: None,
    }
}

#[test]
fn seal_then_open_returns_the_secret() {
    let blob = seal(&pk1(), &aad(), SECRET).expect("seal");
    let secret = open(&ring(&[SK1]), &aad(), &blob).expect("open");
    assert_eq!(secret.as_str(), SECRET);
}

#[test]
fn an_empty_secret_round_trips() {
    let blob = seal(&pk1(), &aad(), "").expect("seal");
    assert_eq!(open(&ring(&[SK1]), &aad(), &blob).expect("open").as_str(), "");
}

#[test]
fn each_changed_aad_field_fails_with_aad_mismatch() {
    let ring = ring(&[SK1]);
    let base = CredentialAad {
        base_url: Some("https://api.example.com/v1"),
        ..aad()
    };
    let blob = seal(&pk1(), &base, SECRET).expect("seal");
    assert_eq!(open(&ring, &base, &blob).expect("control").as_str(), SECRET, "the unchanged AAD must open");

    let other = Uuid::from_u128(0x0193_0000_0000_7000_8000_0000_0000_00ff);
    let cases: Vec<(&str, CredentialAad<'_>)> = vec![
        ("org", CredentialAad { org: other, ..base }),
        ("scope team -> org", CredentialAad { scope: ScopeRef::Org, ..base }),
        (
            "scope team -> project, same id",
            CredentialAad {
                scope: ScopeRef::Project(team()),
                ..base
            },
        ),
        ("team id", CredentialAad { scope: ScopeRef::Team(other), ..base }),
        ("credential id", CredentialAad { credential_id: other, ..base }),
        (
            "generation + 1",
            CredentialAad {
                generation: base.generation + 1,
                ..base
            },
        ),
        ("provider", CredentialAad { provider: "anthropic", ..base }),
        ("base url -> None", CredentialAad { base_url: None, ..base }),
        (
            "base url text",
            CredentialAad {
                base_url: Some("https://api.example.com/v2"),
                ..base
            },
        ),
    ];
    for (name, changed) in cases {
        assert_eq!(open(&ring, &changed, &blob).err(), Some(OpenError::AadMismatch), "{name}");
    }

    // The other direction: sealed for an org scope and no base URL.
    let org_scoped = CredentialAad {
        scope: ScopeRef::Org,
        base_url: None,
        ..aad()
    };
    let blob = seal(&pk1(), &org_scoped, SECRET).expect("seal");
    let to_team = CredentialAad {
        scope: ScopeRef::Team(team()),
        ..org_scoped
    };
    assert_eq!(open(&ring, &to_team, &blob).err(), Some(OpenError::AadMismatch), "scope org -> team");
    let with_url = CredentialAad {
        base_url: Some("https://x"),
        ..org_scoped
    };
    assert_eq!(open(&ring, &with_url, &blob).err(), Some(OpenError::AadMismatch), "base url None -> Some");
    let empty_url = CredentialAad { base_url: Some(""), ..org_scoped };
    assert_eq!(
        open(&ring, &empty_url, &blob).map(|s| s.to_string()).ok(),
        Some(SECRET.to_owned()),
        "a null and an empty base URL encode the same (an empty field)"
    );
}

#[test]
fn a_changed_enc_or_ciphertext_fails_with_aad_mismatch() {
    let ring = ring(&[SK1]);
    let blob = seal(&pk1(), &aad(), SECRET).expect("seal");
    for i in [9, 20, 40, 41, 41 + SECRET.len() / 2, blob.len() - 1] {
        let mut b = blob.clone();
        b[i] ^= 0x01;
        assert_eq!(open(&ring, &aad(), &b).err(), Some(OpenError::AadMismatch), "byte {i}");
    }
    let mut truncated = blob.clone();
    truncated.pop();
    assert_eq!(open(&ring, &aad(), &truncated).err(), Some(OpenError::AadMismatch), "truncated");
}

#[test]
fn a_changed_key_id_fails_with_unknown_key_id() {
    let ring = ring(&[SK1]);
    let blob = seal(&pk1(), &aad(), SECRET).expect("seal");
    for i in 1..9 {
        let mut b = blob.clone();
        b[i] ^= 0x01;
        assert_eq!(open(&ring, &aad(), &b).err(), Some(OpenError::UnknownKeyId), "byte {i}");
    }
}

#[test]
fn a_key_id_relabelled_to_another_ring_key_fails_with_aad_mismatch() {
    // The blob is sealed to pk1 but labelled with the id of pk2: the ring picks k2, which fails.
    let ring = ring(&[SK1, SK2]);
    let mut blob = seal(&pk1(), &aad(), SECRET).expect("seal");
    blob[1..9].copy_from_slice(pk2().id().as_bytes());
    assert_eq!(open(&ring, &aad(), &blob).err(), Some(OpenError::AadMismatch));
}

#[test]
fn a_blob_from_a_ring_without_the_key_fails_with_unknown_key_id() {
    let blob = seal(&pk2(), &aad(), SECRET).expect("seal");
    assert_eq!(open(&ring(&[SK1]), &aad(), &blob).err(), Some(OpenError::UnknownKeyId));
}

#[test]
fn the_key_id_selects_the_key_from_a_ring_of_two() {
    let ring = ring(&[SK1, SK2]);
    assert_eq!(ring.ids(), vec![pk1().id(), pk2().id()]);
    let b2 = seal(&pk2(), &aad(), "second").expect("seal 2");
    assert_eq!(open(&ring, &aad(), &b2).expect("open 2").as_str(), "second");
    let b1 = seal(&pk1(), &aad(), "first").expect("seal 1");
    assert_eq!(open(&ring, &aad(), &b1).expect("open 1").as_str(), "first");
    assert_eq!(blob_key_id(&b1), Some(pk1().id()));
    assert_eq!(blob_key_id(&b2), Some(pk2().id()));
}

#[test]
fn a_ring_can_seal_to_its_own_public_key() {
    let raw_ring = |bytes: &[u8]| KeyRing::new(bytes.iter().map(|b| Zeroizing::new([*b; 32])).collect()).expect("ring");
    let both = raw_ring(&[1, 2]);
    let ids = both.ids();
    let pk = both.public_key(&ids[1]).expect("in the ring");
    let blob = seal(pk, &aad(), "canary").expect("seal");
    assert_eq!(blob.len(), BLOB_OVERHEAD + 6);
    assert_eq!(open(&raw_ring(&[2]), &aad(), &blob).expect("open").as_str(), "canary");
    assert_eq!(open(&raw_ring(&[1]), &aad(), &blob).err(), Some(OpenError::UnknownKeyId));
}

#[test]
fn a_short_blob_fails_with_format() {
    let ring = ring(&[SK1]);
    let blob = seal(&pk1(), &aad(), SECRET).expect("seal");
    for len in [0, 1, 9, 41, 56] {
        assert_eq!(open(&ring, &aad(), &blob[..len]).err(), Some(OpenError::Format), "len {len}");
    }
}

#[test]
fn a_wrong_version_fails_with_format() {
    let ring = ring(&[SK1]);
    let blob = seal(&pk1(), &aad(), SECRET).expect("seal");
    for v in [0u8, 2, 0xff] {
        let mut b = blob.clone();
        b[0] = v;
        assert_eq!(open(&ring, &aad(), &b).err(), Some(OpenError::Format), "version {v}");
        assert_eq!(blob_key_id(&b), None, "version {v}");
    }
}

#[test]
fn blob_key_id_of_a_short_blob_is_none() {
    for len in [0usize, 1, 8] {
        assert_eq!(blob_key_id(&vec![BLOB_VERSION; len]), None, "len {len}");
    }
}

#[test]
fn the_blob_layout_is_version_key_id_enc_ciphertext() {
    let pk = pk1();
    let blob = seal(&pk, &aad(), SECRET).expect("seal");
    assert_eq!(blob[0], BLOB_VERSION);
    assert_eq!(blob[0], 1);
    assert_eq!(&blob[1..9], pk.id().as_bytes());
    assert_eq!(blob.len(), 1 + 8 + 32 + SECRET.len() + 16);
    // Two seals of the same secret differ in enc and ciphertext.
    let again = seal(&pk, &aad(), SECRET).expect("seal again");
    assert_eq!(blob[..9], again[..9]);
    assert_ne!(blob[9..41], again[9..41]);
    assert_ne!(blob[41..], again[41..]);
}

#[test]
fn the_key_id_is_the_first_8_bytes_of_the_sha256_of_the_public_key() {
    // sha256(PK1) computed with `shasum -a 256` over the 32 raw bytes.
    assert_eq!(pk1().id().to_hex(), "300c9c9603b92a4b");
    assert_eq!(pk1().id().to_string(), "300c9c9603b92a4b");
    assert_eq!(format!("{:?}", pk1().id()), "KeyId(300c9c9603b92a4b)");
    assert_ne!(pk1().id(), pk2().id());
}

#[test]
fn the_ring_computes_the_public_key_of_each_private_key() {
    // RFC 7748: the public key of SK1 is PK1, so the ring id is the id of PK1.
    assert_eq!(ring(&[SK1]).ids(), vec![pk1().id()]);
    assert_eq!(ring(&[SK2]).ids(), vec![pk2().id()]);
}

#[test]
fn the_aad_encoding_is_pinned() {
    let a = CredentialAad {
        org: Uuid::from_u128(0x1111_1111_1111_1111_1111_1111_1111_1111),
        scope: ScopeRef::Team(Uuid::from_u128(0x2222_2222_2222_2222_2222_2222_2222_2222)),
        credential_id: Uuid::from_u128(0x3333_3333_3333_3333_3333_3333_3333_3333),
        generation: 7,
        provider: "openai",
        base_url: None,
    };
    assert_eq!(
        hex(&a.encode()),
        concat!(
            "00000010",
            "11111111111111111111111111111111",
            "00000011",
            "01",
            "22222222222222222222222222222222",
            "00000010",
            "33333333333333333333333333333333",
            "00000008",
            "0000000000000007",
            "00000006",
            "6f70656e6169",
            "00000000",
        )
    );
    let b = CredentialAad {
        scope: ScopeRef::Org,
        generation: 0x0102_0304_0506_0708,
        provider: "x",
        base_url: Some("https://a"),
        ..a
    };
    assert_eq!(
        hex(&b.encode()),
        concat!(
            "00000010",
            "11111111111111111111111111111111",
            "00000001",
            "00",
            "00000010",
            "33333333333333333333333333333333",
            "00000008",
            "0102030405060708",
            "00000001",
            "78",
            "00000009",
            "68747470733a2f2f61",
        )
    );
    let p = CredentialAad {
        scope: ScopeRef::Project(Uuid::from_u128(0x4444_4444_4444_4444_4444_4444_4444_4444)),
        ..a
    };
    assert!(hex(&p.encode()).contains("000000110244444444444444444444444444444444"));
}

#[test]
fn open_error_reasons_are_stable() {
    assert_eq!(OpenError::UnknownKeyId.as_reason(), "unknown_key_id");
    assert_eq!(OpenError::AadMismatch.as_reason(), "aad_mismatch");
    assert_eq!(OpenError::Format.as_reason(), "format");
    assert_eq!(OpenError::Internal.as_reason(), "internal");
}

#[test]
fn all_has_each_open_error_one_time() {
    // No wildcard: a new variant does not compile here. Give it the next number, and add it to `ALL`.
    let number = |e| match e {
        OpenError::UnknownKeyId => 0,
        OpenError::AadMismatch => 1,
        OpenError::Format => 2,
        OpenError::Internal => 3,
    };
    assert_eq!(OpenError::ALL.map(number), [0, 1, 2, 3]);
}

#[test]
fn debug_of_a_key_ring_shows_ids_only() {
    let ring = ring(&[SK1, SK2]);
    let debug = format!("{ring:?}");
    for key in [SK1, SK2, PK1, PK2] {
        assert!(!debug.contains(key), "Debug holds key bytes: {debug}");
        // Also no 4-byte window of the key: a partial print is a leak too.
        for w in (0..key.len() - 8).step_by(2) {
            assert!(!debug.contains(&key[w..w + 8]), "Debug holds a key fragment: {debug}");
        }
    }
    assert!(!debug.contains(&format!("{:?}", arr(SK1))), "Debug holds the key as a byte array: {debug}");
    assert!(debug.contains(&pk1().id().to_hex()));
    assert!(debug.contains(&pk2().id().to_hex()));
}

#[test]
fn a_ring_needs_at_least_one_key_and_no_duplicate() {
    assert_eq!(KeyRing::new(vec![]).err(), Some(KeyRingError::Empty));
    let dup = vec![Zeroizing::new(arr(SK1)), Zeroizing::new(arr(SK2)), Zeroizing::new(arr(SK1))];
    assert_eq!(KeyRing::new(dup).err(), Some(KeyRingError::DuplicateKey));
}

struct TempDir(PathBuf);

impl TempDir {
    fn new(tag: &str) -> Self {
        let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).expect("clock").as_nanos();
        let dir = std::env::temp_dir().join(format!("paigasus-model-seal-{tag}-{}-{nanos}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("temp dir");
        Self(dir)
    }

    fn file(&self, name: &str, bytes: &[u8]) -> PathBuf {
        let p = self.0.join(name);
        std::fs::write(&p, bytes).expect("write");
        p
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn a_31_and_a_33_byte_key_file_are_refused() {
    let dir = TempDir::new("len");
    let bytes = [0xabu8; 40];
    for len in [31usize, 33, 40, 0] {
        let path = dir.file(&format!("k{len}"), &bytes[..len]);
        let reported = len.min(33);
        let err = RecipientPublicKey::read_file(&path).expect_err("refused");
        assert_eq!(err, KeyFileError::Length { path: path.clone(), len: reported }, "public, len {len}");
        let text = err.to_string();
        assert!(text.contains(&path.display().to_string()), "{text}");
        assert!(!text.contains("abab"), "{text}");
        let debug = format!("{err:?}");
        assert!(!debug.contains("171, 171") && !debug.contains("abab"), "{debug}");

        let err = KeyRing::load(std::slice::from_ref(&path)).expect_err("refused");
        assert_eq!(err, KeyRingLoadError::File(KeyFileError::Length { path: path.clone(), len: reported }), "ring, len {len}");
        assert!(err.to_string().contains(&path.display().to_string()));
    }
}

#[test]
fn a_missing_key_file_is_an_io_error_with_the_path() {
    let dir = TempDir::new("io");
    let path = dir.0.join("absent");
    let err = RecipientPublicKey::read_file(&path).expect_err("refused");
    assert_eq!(err, KeyFileError::Io { path: path.clone() });
    assert!(err.to_string().contains(&path.display().to_string()));
}

#[test]
fn key_files_load_into_a_ring_and_a_public_key() {
    let dir = TempDir::new("ok");
    let sk1 = dir.file("sk1", &arr(SK1));
    let sk2 = dir.file("sk2", &arr(SK2));
    let pk2_file = dir.file("pk2", &arr(PK2));
    let ring = KeyRing::load(&[sk1.clone(), sk2]).expect("load");
    let pk = RecipientPublicKey::read_file(&pk2_file).expect("public key");
    assert_eq!(pk.id(), pk2().id());
    let blob = seal(&pk, &aad(), SECRET).expect("seal");
    assert_eq!(open(&ring, &aad(), &blob).expect("open").as_str(), SECRET);

    assert_eq!(KeyRing::load(&[]).err(), Some(KeyRingLoadError::Ring(KeyRingError::Empty)));
    assert_eq!(KeyRing::load(&[sk1.clone(), sk1]).err(), Some(KeyRingLoadError::Ring(KeyRingError::DuplicateKey)));
}

#[test]
fn a_model_blob_made_before_the_second_context_still_opens() {
    let blob = unhex(include_str!("fixtures/model-credential-v1.hex").trim());
    assert_eq!(open(&ring(&[SK1]), &aad(), &blob).unwrap().as_str(), SECRET);
}

fn agent_aad() -> AgentCredentialAad<'static> {
    AgentCredentialAad {
        org: org(),
        agent_id: cred(),
        generation: 3,
        url: "https://a.example.com/run",
    }
}

#[test]
fn an_agent_blob_opens_only_with_its_exact_context() {
    let blob = seal_agent_credential(&pk1(), &agent_aad(), SECRET).unwrap();
    assert_eq!(open_agent_credential(&ring(&[SK1]), &agent_aad(), &blob).unwrap().as_str(), SECRET);
    assert_eq!(blob_key_id(&blob), Some(pk1().id()));
    for (what, changed) in [
        ("org", AgentCredentialAad { org: team(), ..agent_aad() }),
        ("agent", AgentCredentialAad { agent_id: team(), ..agent_aad() }),
        ("generation", AgentCredentialAad { generation: 2, ..agent_aad() }),
        (
            "path of the url",
            AgentCredentialAad {
                url: "https://a.example.com/run2",
                ..agent_aad()
            },
        ),
    ] {
        assert!(matches!(open_agent_credential(&ring(&[SK1]), &changed, &blob), Err(OpenError::AadMismatch)), "{what}");
    }
}

fn export_aad() -> UsageExportAad<'static> {
    UsageExportAad {
        org: org(),
        target_id: cred(),
        generation: 3,
        kind: "langfuse",
        endpoint: "https://lf.example.com/",
        public_ref: Some("pk-lf-1"),
    }
}

#[test]
fn a_usage_export_blob_opens_only_with_its_exact_context() {
    let ring = ring(&[SK1]);
    let blob = seal_usage_export(&pk1(), &export_aad(), SECRET).unwrap();
    assert_eq!(open_usage_export(&ring, &export_aad(), &blob).unwrap().as_str(), SECRET);
    assert_eq!(blob_key_id(&blob), Some(pk1().id()));
    for (what, changed) in [
        ("org", UsageExportAad { org: team(), ..export_aad() }),
        ("target id", UsageExportAad { target_id: team(), ..export_aad() }),
        ("generation", UsageExportAad { generation: 4, ..export_aad() }),
        ("kind", UsageExportAad { kind: "otlp", ..export_aad() }),
        (
            "endpoint",
            UsageExportAad {
                endpoint: "https://lf.example.com",
                ..export_aad()
            },
        ),
        (
            "public reference",
            UsageExportAad {
                public_ref: Some("pk-lf-2"),
                ..export_aad()
            },
        ),
        ("no public reference", UsageExportAad { public_ref: None, ..export_aad() }),
    ] {
        assert!(matches!(open_usage_export(&ring, &changed, &blob), Err(OpenError::AadMismatch)), "{what}");
    }
}

#[test]
fn no_type_opens_as_another() {
    let ring = ring(&[SK1]);
    let model = seal(&pk1(), &aad(), SECRET).unwrap();
    let agent = seal_agent_credential(&pk1(), &agent_aad(), SECRET).unwrap();
    let export = seal_usage_export(&pk1(), &export_aad(), SECRET).unwrap();
    let mismatch = |result: Result<Zeroizing<String>, OpenError>| matches!(result, Err(OpenError::AadMismatch));
    assert!(mismatch(open_agent_credential(&ring, &agent_aad(), &model)), "model as agent");
    assert!(mismatch(open_usage_export(&ring, &export_aad(), &model)), "model as usage export");
    assert!(mismatch(open(&ring, &aad(), &agent)), "agent as model");
    assert!(mismatch(open_usage_export(&ring, &export_aad(), &agent)), "agent as usage export");
    assert!(mismatch(open(&ring, &aad(), &export)), "usage export as model");
    assert!(mismatch(open_agent_credential(&ring, &agent_aad(), &export)), "usage export as agent");
}

#[test]
fn the_usage_export_context_is_pinned() {
    assert_eq!(<UsageExportAad<'_> as SealContext>::INFO, b"paigasus/usage-export/v1");
    // Stored blobs depend on these bytes. A change here means that they do not open.
    assert_eq!(
        hex(&export_aad().encode()),
        concat!(
            "0000000c",
            "75736167652d6578706f7274",
            "00000010",
            "01930000000070008000000000000001",
            "00000010",
            "01930000000070008000000000000003",
            "00000008",
            "0000000000000003",
            "00000008",
            "6c616e6766757365",
            "00000017",
            "68747470733a2f2f6c662e6578616d706c652e636f6d2f",
            "00000007",
            "706b2d6c662d31",
        )
    );
    // An absent public reference is an empty field.
    let none = UsageExportAad { public_ref: None, ..export_aad() };
    assert!(hex(&none.encode()).ends_with("636f6d2f00000000"));
}

#[test]
fn a_stored_usage_export_blob_still_opens() {
    let blob = unhex(include_str!("fixtures/usage-export-v1.hex").trim());
    assert_eq!(open_usage_export(&ring(&[SK1]), &export_aad(), &blob).unwrap().as_str(), SECRET);
}

#[test]
fn the_agent_context_is_pinned() {
    assert_eq!(<AgentCredentialAad<'_> as SealContext>::INFO, b"paigasus/agent-credential/v1");
    assert_eq!(<CredentialAad<'_> as SealContext>::INFO, b"paigasus/model-credential/v1");
    // Stored blobs depend on these bytes. A change here means that they do not open.
    assert_eq!(
        hex(&agent_aad().encode()),
        concat!(
            "00000010",
            "6167656e742d63726564656e7469616c",
            "00000010",
            "01930000000070008000000000000001",
            "00000010",
            "01930000000070008000000000000003",
            "00000008",
            "0000000000000003",
            "00000019",
            "68747470733a2f2f612e6578616d706c652e636f6d2f72756e",
        )
    );
}

#[test]
fn the_error_texts_name_no_type() {
    for text in [
        SealError::Seal.to_string(),
        OpenError::UnknownKeyId.to_string(),
        OpenError::AadMismatch.to_string(),
        OpenError::Format.to_string(),
        OpenError::Internal.to_string(),
        KeyRingError::Empty.to_string(),
        KeyRingError::DuplicateKey.to_string(),
        KeyRingError::InvalidKey.to_string(),
    ] {
        assert!(!text.contains("model"), "{text}");
    }
}
