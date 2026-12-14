//! One append-only ledger: a `.jsonl` file, one event per line, in the event
//! shape the studio apps share (Bias `docs/events.md`, after symbia-lineage's
//! `chain.ts`), so the stack's own verifier reads it.
//!
//! - `checksum` = `sha256:` chain(n), chain(n) = sha256(chain(n-1) ‖ digest(n)),
//!   digest(n) = sha256 of the RFC 8785 canonical event without `checksum` and
//!   `signature`, chain(-1) = 32 zero bytes.
//! - `signature` = `ed25519:` over sha256 of the canonical event without
//!   `signature`, by the key named in the latest `trak.ledger.opened` event
//!   before it.
//!
//! A signature asserts that this install received the change from the named
//! actor and appended it in this order. It does not prove the actor is who it
//! says, nor that the change was a good one.

use ed25519_dalek::{Signature, Signer, SigningKey, Verifier, VerifyingKey};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

pub const GENESIS: &str = "0000000000000000000000000000000000000000000000000000000000000000";
pub const OPENED: &str = "trak.ledger.opened";
pub const SEALED: &str = "trak.ledger.sealed";

// ---- identity -----------------------------------------------------------------

/// The key one TRAK install signs with.
pub struct Identity {
    key: SigningKey,
}

impl Identity {
    /// This install's key, made on first use and kept in `dir`.
    pub fn load_or_create(dir: &Path) -> Result<Identity, String> {
        let path = dir.join("ledger-identity.key");
        if let Ok(b) = std::fs::read(&path) {
            if let Ok(arr) = <[u8; 32]>::try_from(b.as_slice()) {
                return Ok(Identity { key: SigningKey::from_bytes(&arr) });
            }
        }
        let mut seed = [0u8; 32];
        getrandom::getrandom(&mut seed).map_err(|e| e.to_string())?;
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        std::fs::write(&path, seed).map_err(|e| e.to_string())?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600));
        }
        Ok(Identity { key: SigningKey::from_bytes(&seed) })
    }

    pub fn from_seed(seed: [u8; 32]) -> Identity {
        Identity { key: SigningKey::from_bytes(&seed) }
    }

    /// SPKI PEM, which node's `createPublicKey` reads.
    pub fn public_pem(&self) -> String {
        spki_pem(&self.key.verifying_key())
    }

    /// A short name for this install: the first 16 hex digits of sha256(public key).
    pub fn install_id(&self) -> String {
        hex(&Sha256::digest(self.key.verifying_key().as_bytes()))[..16].to_string()
    }
}

const SPKI_PREFIX: [u8; 12] = [0x30, 0x2a, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x70, 0x03, 0x21, 0x00];

fn spki_pem(vk: &VerifyingKey) -> String {
    use base64::Engine;
    let mut der = SPKI_PREFIX.to_vec();
    der.extend_from_slice(vk.as_bytes());
    format!("-----BEGIN PUBLIC KEY-----\n{}\n-----END PUBLIC KEY-----\n", base64::engine::general_purpose::STANDARD.encode(der))
}

pub fn key_of_pem(pem: &str) -> Option<VerifyingKey> {
    use base64::Engine;
    let body: String = pem.lines().filter(|l| !l.starts_with("-----")).collect();
    let der = base64::engine::general_purpose::STANDARD.decode(body.trim()).ok()?;
    if der.len() != 44 || der[..12] != SPKI_PREFIX {
        return None;
    }
    VerifyingKey::from_bytes(&<[u8; 32]>::try_from(&der[12..]).ok()?).ok()
}

// ---- the event -------------------------------------------------------------------

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Event {
    pub event_id: String,
    pub timestamp: String,
    pub actor_identity: String,
    pub event_type: String,
    pub payload: Value,
    #[serde(default)]
    pub continuity_context: Value,
    pub parent_links: Vec<Option<String>>,
    pub checksum: String,
    #[serde(default)]
    pub signature: Option<String>,
}

impl Event {
    /// The one shape that is hashed, signed and written.
    fn normalized(&self) -> Map<String, Value> {
        let mut m = Map::new();
        m.insert("event_id".into(), json!(self.event_id));
        m.insert("timestamp".into(), json!(self.timestamp));
        m.insert("actor_identity".into(), json!(self.actor_identity));
        m.insert("event_type".into(), json!(self.event_type));
        m.insert("payload".into(), self.payload.clone());
        m.insert("continuity_context".into(), self.continuity_context.clone());
        m.insert("parent_links".into(), json!(self.parent_links));
        m.insert("checksum".into(), json!(self.checksum));
        m.insert("signature".into(), json!(self.signature));
        m
    }

    /// What this event adds to the chain: the canonical event without its seal fields.
    pub fn digest(&self) -> String {
        let mut m = self.normalized();
        m.remove("checksum");
        m.remove("signature");
        hex(&Sha256::digest(canonical(&Value::Object(m)).as_bytes()))
    }

    fn signing_digest(&self) -> Vec<u8> {
        let mut m = self.normalized();
        m.remove("signature");
        Sha256::digest(canonical(&Value::Object(m)).as_bytes()).to_vec()
    }

    pub fn line(&self) -> String {
        serde_json::to_string(&Value::Object(self.normalized())).unwrap_or_default() + "\n"
    }

    /// The chain head this event leaves, without the `sha256:` prefix.
    pub fn head(&self) -> &str {
        self.checksum.trim_start_matches("sha256:")
    }

    /// "human" or "machine".
    pub fn class(&self) -> &str {
        class_of(&self.actor_identity)
    }
}

pub fn class_of(actor: &str) -> &str {
    if actor.starts_with("human/") {
        "human"
    } else {
        "machine"
    }
}

/// RFC 8785 canonical JSON.
pub fn canonical(v: &Value) -> String {
    serde_jcs::to_string(v).unwrap_or_default()
}

pub fn sha256_hex(b: &[u8]) -> String {
    hex(&Sha256::digest(b))
}

pub fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

fn unhex(s: &str) -> Vec<u8> {
    (0..s.len() / 2).filter_map(|i| u8::from_str_radix(&s[i * 2..i * 2 + 2], 16).ok()).collect()
}

/// chain(n) = sha256( chain(n-1) ‖ digest(n) )
pub fn advance(chain_hex: &str, digest_hex: &str) -> String {
    let mut h = Sha256::new();
    h.update(unhex(chain_hex));
    h.update(unhex(digest_hex));
    hex(&h.finalize())
}

pub fn uuid4() -> String {
    let mut b = [0u8; 16];
    let _ = getrandom::getrandom(&mut b);
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    let h = hex(&b);
    format!("{}-{}-{}-{}-{}", &h[0..8], &h[8..12], &h[12..16], &h[16..20], &h[20..32])
}

/// UTC, RFC 3339 with milliseconds.
pub fn utc_now() -> String {
    let d = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default();
    let (secs, ms) = (d.as_secs() as i64, d.subsec_millis());
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + if month <= 2 { 1 } else { 0 };
    format!("{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}.{ms:03}Z", rem / 3600, rem % 3600 / 60, rem % 60)
}

// ---- the ledger ---------------------------------------------------------------------

/// One ledger file, open for appending.
pub struct Ledger {
    pub path: PathBuf,
    head: String,
    count: usize,
    last_id: Option<String>,
    /// the key named by the latest opened event
    key_pem: Option<String>,
    events: Vec<Event>,
}

impl Ledger {
    /// Read what's there (or nothing) and carry on from its last line.
    pub fn open(path: PathBuf) -> Ledger {
        let mut l = Ledger { path, head: GENESIS.into(), count: 0, last_id: None, key_pem: None, events: Vec::new() };
        for ev in read(&l.path) {
            l.note(ev);
        }
        l
    }

    fn note(&mut self, ev: Event) {
        self.head = ev.head().to_string();
        self.count += 1;
        if ev.event_type == OPENED {
            self.key_pem = ev.payload.get("publicKey").and_then(Value::as_str).map(str::to_string);
        }
        self.last_id = Some(ev.event_id.clone());
        self.events.push(ev);
    }

    pub fn len(&self) -> usize {
        self.count
    }

    pub fn is_empty(&self) -> bool {
        self.count == 0
    }

    pub fn head(&self) -> &str {
        &self.head
    }

    pub fn last_id(&self) -> Option<&str> {
        self.last_id.as_deref()
    }

    pub fn events(&self) -> &[Event] {
        &self.events
    }

    /// Append one event, chained on the last and signed by `ident`. `links`
    /// names events in other ledgers this one depends on. If this install's
    /// key isn't the one the ledger last named, a `trak.ledger.opened` event
    /// naming it goes first.
    pub fn append(&mut self, ident: &Identity, actor: &str, event_type: &str, payload: Value, context: Value, links: &[String]) -> Result<Event, String> {
        let pem = ident.public_pem();
        if self.key_pem.as_deref() != Some(pem.as_str()) && event_type != OPENED {
            self.append(ident, "machine/trak", OPENED, json!({ "install": ident.install_id(), "publicKey": pem }), Value::Null, &[])?;
        }
        let mut parents = vec![self.last_id.clone()];
        parents.extend(links.iter().cloned().map(Some));
        let mut ev = Event {
            event_id: uuid4(),
            timestamp: utc_now(),
            actor_identity: actor.to_string(),
            event_type: event_type.to_string(),
            payload,
            continuity_context: context,
            parent_links: parents,
            checksum: String::new(),
            signature: None,
        };
        let head = advance(&self.head, &ev.digest());
        ev.checksum = format!("sha256:{head}");
        let sig: Signature = ident.key.sign(&ev.signing_digest());
        use base64::Engine;
        ev.signature = Some(format!("ed25519:{}", base64::engine::general_purpose::STANDARD.encode(sig.to_bytes())));
        if let Some(dir) = self.path.parent() {
            std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        }
        let mut f = std::fs::OpenOptions::new().create(true).append(true).open(&self.path).map_err(|e| format!("{}: {e}", self.path.display()))?;
        f.write_all(ev.line().as_bytes()).map_err(|e| e.to_string())?;
        f.flush().map_err(|e| e.to_string())?;
        self.note(ev.clone());
        Ok(ev)
    }
}

/// Every event in a ledger file, in order. Lines that don't parse are skipped
/// here; `verify` counts them.
pub fn read(path: &Path) -> Vec<Event> {
    std::fs::read_to_string(path)
        .unwrap_or_default()
        .lines()
        .filter(|l| !l.trim().is_empty())
        .filter_map(|l| serde_json::from_str(l).ok())
        .collect()
}

/// What checking one ledger found.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Verdict {
    /// intact, broken or unsigned
    pub status: String,
    pub events: usize,
    /// the first event (0-based) whose checksum doesn't follow from the one before
    pub broken_at: Option<usize>,
    /// events with a missing or bad signature, or signed before any key was named
    pub bad_signatures: Vec<usize>,
    pub unreadable_lines: Vec<usize>,
    pub head: String,
    /// installs (key ids) that signed here
    pub installs: Vec<String>,
}

pub fn verify(path: &Path) -> Verdict {
    let text = std::fs::read_to_string(path).unwrap_or_default();
    let mut v = Verdict { status: "intact".into(), events: 0, broken_at: None, bad_signatures: vec![], unreadable_lines: vec![], head: GENESIS.into(), installs: vec![] };
    let mut key: Option<VerifyingKey> = None;
    let mut unsigned = 0usize;
    for (i, l) in text.lines().filter(|l| !l.trim().is_empty()).enumerate() {
        let Ok(ev) = serde_json::from_str::<Event>(l) else {
            v.unreadable_lines.push(i);
            if v.broken_at.is_none() {
                v.broken_at = Some(i);
            }
            continue;
        };
        v.events += 1;
        if v.broken_at.is_none() {
            let next = advance(&v.head, &ev.digest());
            if ev.checksum != format!("sha256:{next}") {
                v.broken_at = Some(i);
            } else {
                v.head = next;
            }
        }
        if ev.event_type == OPENED {
            key = ev.payload.get("publicKey").and_then(Value::as_str).and_then(key_of_pem);
            if let Some(id) = ev.payload.get("install").and_then(Value::as_str) {
                if !v.installs.iter().any(|x| x == id) {
                    v.installs.push(id.to_string());
                }
            }
        }
        if ev.signature.is_none() {
            unsigned += 1;
            continue;
        }
        let good = match (&key, ev.signature.as_deref()) {
            (Some(k), Some(s)) => {
                use base64::Engine;
                base64::engine::general_purpose::STANDARD
                    .decode(s.trim_start_matches("ed25519:"))
                    .ok()
                    .and_then(|b| Signature::from_slice(&b).ok())
                    .is_some_and(|sig| k.verify(&ev.signing_digest(), &sig).is_ok())
            }
            _ => false,
        };
        if !good {
            v.bad_signatures.push(i);
        }
    }
    v.status = if v.broken_at.is_some() || !v.bad_signatures.is_empty() {
        "broken".into()
    } else if unsigned > 0 {
        "unsigned".into()
    } else {
        "intact".into()
    };
    // A signature failure without a chain break is still a break at that event.
    if v.broken_at.is_none() {
        v.broken_at = v.bad_signatures.first().copied();
    }
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(name: &str) -> PathBuf {
        let p = std::env::temp_dir().join(format!("trak-ledger-{name}-{}.jsonl", std::process::id()));
        let _ = std::fs::remove_file(&p);
        p
    }

    fn sample(path: &Path, n: usize) {
        let ident = Identity::from_seed([7; 32]);
        let mut l = Ledger::open(path.to_path_buf());
        for i in 0..n {
            let actor = if i % 3 == 0 { "machine/mcp:test" } else { "human/hand" };
            l.append(&ident, actor, "trak.clip.gain", json!({ "id": "c1", "set": { "gain_db": i as f64 / 10.0, "name": format!("Café ♪ {i}") } }), Value::Null, &[]).unwrap();
        }
    }

    #[test]
    fn chain_and_signatures_verify() {
        let p = tmp("ok");
        sample(&p, 40);
        let v = verify(&p);
        assert_eq!(v.status, "intact", "{v:?}");
        assert_eq!(v.events, 41); // the opened event, then 40
        assert_eq!(v.installs.len(), 1);
    }

    #[test]
    fn one_byte_breaks_at_that_event() {
        let p = tmp("tamper");
        sample(&p, 20);
        let text = std::fs::read_to_string(&p).unwrap();
        let mut lines: Vec<String> = text.lines().map(str::to_string).collect();
        let target = 12;
        let bad = lines[target].replacen("Café ♪ 11", "Café ♪ 19", 1);
        assert_ne!(bad, lines[target]);
        lines[target] = bad;
        std::fs::write(&p, lines.join("\n") + "\n").unwrap();
        let v = verify(&p);
        assert_eq!(v.status, "broken");
        assert_eq!(v.broken_at, Some(target));
    }

    #[test]
    fn a_second_install_names_its_key_first() {
        let p = tmp("two");
        sample(&p, 2);
        let other = Identity::from_seed([9; 32]);
        let mut l = Ledger::open(p.clone());
        l.append(&other, "human/hand", "trak.clip.trim", json!({ "id": "c1", "set": { "length": 10 } }), Value::Null, &[]).unwrap();
        let evs = read(&p);
        assert_eq!(evs[evs.len() - 2].event_type, OPENED);
        let v = verify(&p);
        assert_eq!(v.status, "intact", "{v:?}");
        assert_eq!(v.installs.len(), 2);
    }
}
