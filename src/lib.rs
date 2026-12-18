//! trak-format: read, write and verify `.trak` packages.
//!
//! A `.trak` is a folder (a macOS package) of plain JSON and standard audio
//! files. The spec is `docs/format.md`. In short:
//!
//! ```text
//! Song.trak/
//!   trak.json                  manifest: format, version, project id, rate, tempo, channel order
//!   ledger/project.jsonl       the project and its takes
//!   ledger/channels/<id>.jsonl one ledger per channel
//!   ledger/clips/<id>.jsonl    one ledger per clip
//!   state/project.json         working copy, folded from the ledgers (a cache)
//!   assets/<sha256>.flac|.wav|.mov  immutable audio (and video), named by content hash
//!   recipes/<id>.json          Play render references for synthesized clips
//!   keys/<install>.pub         public keys of every install that signed here
//! ```
//!
//! Writers only append to ledgers and add assets. The state folder is a cache:
//! when it is missing or disagrees, the ledgers win.

pub mod ledger;
pub mod trakz;

use ledger::{Event, Identity, Ledger, Verdict};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;
use std::io::Read;
use std::path::{Path, PathBuf};

pub use ledger::{canonical, sha256_hex, utc_now, uuid4};

/// The format this crate writes.
pub const FORMAT: &str = "trak";
/// The version of the specification (`docs/format.md`) this crate writes to
/// `trak.json`. The crate's own version in `Cargo.toml` is a separate number
/// for its Rust API.
pub const FORMAT_VERSION: &str = "1.1.0";
/// The newest major format version this crate reads.
pub const FORMAT_MAJOR: u64 = 1;

/// `trak.json`.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Manifest {
    pub format: String,
    pub version: String,
    pub project_id: String,
    pub name: String,
    /// frames per second of the timeline
    pub rate: u32,
    pub tempo: f64,
    #[serde(default = "four_four")]
    pub meter: [u32; 2],
    /// channel ids, top to bottom
    #[serde(default)]
    pub channels: Vec<String>,
    pub created: String,
    #[serde(default)]
    pub generator: String,
}

fn four_four() -> [u32; 2] {
    [4, 4]
}

/// The working copy: everything the ledgers add up to.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct State {
    pub project: Map<String, Value>,
    /// in channel order
    pub channels: Vec<Map<String, Value>>,
    /// every clip not deleted, ordered by id
    pub clips: Vec<Map<String, Value>>,
    pub takes: Vec<Map<String, Value>>,
}

impl State {
    pub fn clip(&self, id: &str) -> Option<&Map<String, Value>> {
        self.clips.iter().find(|c| c.get("id").and_then(Value::as_str) == Some(id))
    }
    pub fn channel(&self, id: &str) -> Option<&Map<String, Value>> {
        self.channels.iter().find(|c| c.get("id").and_then(Value::as_str) == Some(id))
    }
}

/// An open `.trak` package.
pub struct Package {
    pub root: PathBuf,
    pub manifest: Manifest,
    pub project: Ledger,
    pub channels: BTreeMap<String, Ledger>,
    pub clips: BTreeMap<String, Ledger>,
}

fn io<E: std::fmt::Display>(what: &Path) -> impl FnOnce(E) -> String + '_ {
    move |e| format!("{}: {e}", what.display())
}

/// A short random id for channels, clips and takes.
pub fn new_id(prefix: &str) -> String {
    format!("{prefix}{}", &uuid4().replace('-', "")[..12])
}

impl Package {
    /// Make a new package at `root` (which must not exist yet).
    pub fn create(root: &Path, name: &str, rate: u32, tempo: f64, ident: &Identity, actor: &str, generator: &str) -> Result<Package, String> {
        if root.exists() {
            return Err(format!("{} already exists", root.display()));
        }
        if !(8_000..=384_000).contains(&rate) {
            return Err(format!("rate {rate} is out of range"));
        }
        for d in ["ledger/channels", "ledger/clips", "state", "assets", "recipes", "keys"] {
            std::fs::create_dir_all(root.join(d)).map_err(io(root))?;
        }
        let manifest = Manifest {
            format: FORMAT.into(),
            version: FORMAT_VERSION.into(),
            project_id: new_id("p"),
            name: name.into(),
            rate,
            tempo,
            meter: [4, 4],
            channels: vec![],
            created: utc_now(),
            generator: generator.into(),
        };
        let mut p = Package { root: root.to_path_buf(), project: Ledger::open(root.join("ledger/project.jsonl")), manifest, channels: BTreeMap::new(), clips: BTreeMap::new() };
        p.write_manifest()?;
        let value = json!({ "id": p.manifest.project_id, "kind": "project", "name": name, "rate": rate, "tempo": tempo, "meter": [4, 4], "channels": [] });
        p.project_event(ident, actor, "trak.project.create", json!({ "id": p.manifest.project_id, "value": value }), &[])?;
        p.write_state()?;
        Ok(p)
    }

    /// Open a package. A newer major version is refused.
    pub fn open(root: &Path) -> Result<Package, String> {
        let mpath = root.join("trak.json");
        let bytes = std::fs::read(&mpath).map_err(io(&mpath))?;
        let manifest: Manifest = serde_json::from_slice(&bytes).map_err(io(&mpath))?;
        if manifest.format != FORMAT {
            return Err(format!("{} is not a trak manifest (format {:?})", mpath.display(), manifest.format));
        }
        let major: u64 = manifest.version.split('.').next().and_then(|m| m.parse().ok()).ok_or_else(|| format!("bad version {:?}", manifest.version))?;
        if major > FORMAT_MAJOR {
            return Err(format!("this .trak is format {} and this reader knows up to {FORMAT_MAJOR}.x", manifest.version));
        }
        let mut p = Package { root: root.to_path_buf(), project: Ledger::open(root.join("ledger/project.jsonl")), manifest, channels: BTreeMap::new(), clips: BTreeMap::new() };
        for (dir, map) in [("ledger/channels", &mut p.channels), ("ledger/clips", &mut p.clips)] {
            if let Ok(rd) = std::fs::read_dir(root.join(dir)) {
                for e in rd.flatten() {
                    let path = e.path();
                    if path.extension().and_then(|x| x.to_str()) == Some("jsonl") {
                        if let Some(id) = path.file_stem().and_then(|s| s.to_str()) {
                            map.insert(id.to_string(), Ledger::open(path.clone()));
                        }
                    }
                }
            }
        }
        for d in ["state", "assets", "recipes", "keys"] {
            let _ = std::fs::create_dir_all(root.join(d));
        }
        Ok(p)
    }

    pub fn write_manifest(&self) -> Result<(), String> {
        let path = self.root.join("trak.json");
        write_atomic(&path, &serde_json::to_vec_pretty(&self.manifest).map_err(|e| e.to_string())?)
    }

    fn note_key(&self, ident: &Identity) -> Result<(), String> {
        let path = self.root.join("keys").join(format!("{}.pub", ident.install_id()));
        if !path.exists() {
            std::fs::create_dir_all(self.root.join("keys")).map_err(io(&self.root))?;
            std::fs::write(&path, ident.public_pem()).map_err(io(&path))?;
        }
        Ok(())
    }

    fn context(&self) -> Value {
        json!({ "rate": self.manifest.rate, "tempo": self.manifest.tempo })
    }

    pub fn project_event(&mut self, ident: &Identity, actor: &str, kind: &str, payload: Value, links: &[String]) -> Result<Event, String> {
        self.note_key(ident)?;
        let ctx = self.context();
        self.project.append(ident, actor, kind, payload, ctx, links)
    }

    pub fn channel_event(&mut self, ident: &Identity, channel: &str, actor: &str, kind: &str, payload: Value, links: &[String]) -> Result<Event, String> {
        self.note_key(ident)?;
        let ctx = self.context();
        let root = self.root.clone();
        let l = self.channels.entry(channel.to_string()).or_insert_with(|| Ledger::open(root.join(format!("ledger/channels/{channel}.jsonl"))));
        l.append(ident, actor, kind, payload, ctx, links)
    }

    pub fn clip_event(&mut self, ident: &Identity, clip: &str, actor: &str, kind: &str, payload: Value, links: &[String]) -> Result<Event, String> {
        self.note_key(ident)?;
        let ctx = self.context();
        let root = self.root.clone();
        let l = self.clips.entry(clip.to_string()).or_insert_with(|| Ledger::open(root.join(format!("ledger/clips/{clip}.jsonl"))));
        l.append(ident, actor, kind, payload, ctx, links)
    }

    /// The last event id of a clip's ledger, for links from other ledgers.
    pub fn clip_head_id(&self, clip: &str) -> Option<String> {
        self.clips.get(clip).and_then(|l| l.last_id().map(str::to_string))
    }

    pub fn channel_head_id(&self, ch: &str) -> Option<String> {
        self.channels.get(ch).and_then(|l| l.last_id().map(str::to_string))
    }

    // ---- folding ---------------------------------------------------------------

    /// Everything the ledgers add up to.
    pub fn fold(&self) -> State {
        let project_objs = fold_events(self.project.events());
        let project = project_objs.get(&self.manifest.project_id).cloned().flatten().unwrap_or_default();
        let takes = project_objs
            .values()
            .flatten()
            .filter(|o| o.get("kind").and_then(Value::as_str) == Some("take"))
            .cloned()
            .collect::<Vec<_>>();
        let order: Vec<String> = project.get("channels").and_then(Value::as_array).map(|a| a.iter().filter_map(|v| v.as_str().map(str::to_string)).collect()).unwrap_or_default();
        let mut channels = Vec::new();
        for id in &order {
            if let Some(l) = self.channels.get(id) {
                if let Some(Some(o)) = fold_events(l.events()).get(id) {
                    channels.push(o.clone());
                }
            }
        }
        let mut clips = Vec::new();
        for (id, l) in &self.clips {
            if let Some(Some(o)) = fold_events(l.events()).get(id) {
                clips.push(o.clone());
            }
        }
        let mut takes = takes;
        takes.sort_by_key(|t| t.get("number").and_then(Value::as_u64).unwrap_or(0));
        State { project, channels, clips, takes }
    }

    /// Fold the ledgers and write `state/project.json`.
    pub fn write_state(&self) -> Result<State, String> {
        let st = self.fold();
        let path = self.root.join("state/project.json");
        let _ = std::fs::create_dir_all(self.root.join("state"));
        write_atomic(&path, &serde_json::to_vec_pretty(&st).map_err(|e| e.to_string())?)?;
        Ok(st)
    }

    // ---- assets -----------------------------------------------------------------

    /// Move a finished audio file into `assets/`, named by its sha256. The file
    /// is moved (or removed, if that asset is already there). Returns the hash.
    pub fn add_asset_file(&self, src: &Path, ext: &str) -> Result<String, String> {
        let hash = hash_file(src)?;
        let dest = self.root.join("assets").join(format!("{hash}.{ext}"));
        if dest.exists() {
            let _ = std::fs::remove_file(src);
        } else if std::fs::rename(src, &dest).is_err() {
            std::fs::copy(src, &dest).map_err(io(src))?;
            let _ = std::fs::remove_file(src);
        }
        // Assets are never rewritten: read-only on disk.
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&dest, std::fs::Permissions::from_mode(0o444));
        }
        Ok(hash)
    }

    /// The file holding an asset, whichever extension it has.
    pub fn asset_path(&self, hash: &str) -> Option<PathBuf> {
        ["flac", "wav", "mov", "mp4"].iter().map(|x| self.root.join("assets").join(format!("{hash}.{x}"))).find(|p| p.exists())
    }

    /// A scratch folder inside the package, for files on their way to `assets/`.
    pub fn scratch(&self) -> PathBuf {
        let d = self.root.join(".tmp");
        let _ = std::fs::create_dir_all(&d);
        d
    }

    // ---- seals and checks -------------------------------------------------------

    /// Append a seal to every ledger still open (a deleted clip's is closed):
    /// the chain head it commits to and the sha256 of what that ledger adds up to.
    pub fn seal(&mut self, ident: &Identity, actor: &str, reason: &str) -> Result<Vec<Value>, String> {
        let mut out = Vec::new();
        let pid = self.manifest.project_id.clone();
        // A ledger with nothing new since its last seal is left as it is:
        // sealing it again would only say the same thing twice.
        if !sealed(&self.project) {
            let objs = fold_events(self.project.events());
            let payload = json!({ "reason": reason, "head": self.project.head(), "events": self.project.len(), "state_sha256": sha256_hex(canonical(&json!(objs)).as_bytes()) });
            self.project_event(ident, actor, ledger::SEALED, payload, &[])?;
            out.push(json!({ "ledger": "project", "id": pid, "head": self.project.head() }));
        }
        let chans: Vec<String> = self.channels.keys().cloned().collect();
        for id in chans {
            let l = &self.channels[&id];
            if closed(l) || sealed(l) {
                continue;
            }
            let objs = fold_events(l.events());
            let payload = json!({ "reason": reason, "head": l.head(), "events": l.len(), "state_sha256": sha256_hex(canonical(&json!(objs)).as_bytes()) });
            self.channel_event(ident, &id, actor, ledger::SEALED, payload, &[])?;
            out.push(json!({ "ledger": "channel", "id": id, "head": self.channels[&id].head() }));
        }
        let clips: Vec<String> = self.clips.keys().cloned().collect();
        for id in clips {
            let l = &self.clips[&id];
            if closed(l) || sealed(l) {
                continue;
            }
            let objs = fold_events(l.events());
            let payload = json!({ "reason": reason, "head": l.head(), "events": l.len(), "state_sha256": sha256_hex(canonical(&json!(objs)).as_bytes()) });
            self.clip_event(ident, &id, actor, ledger::SEALED, payload, &[])?;
            out.push(json!({ "ledger": "clip", "id": id, "head": self.clips[&id].head() }));
        }
        Ok(out)
    }

    /// Check every chain and signature, every asset's hash, every link between
    /// ledgers, and whether the state cache matches the ledgers.
    pub fn verify(&self) -> Report {
        let mut ledgers = Vec::new();
        ledgers.push(LedgerReport { ledger: "project".into(), id: self.manifest.project_id.clone(), verdict: ledger::verify(&self.project.path) });
        for (id, l) in &self.channels {
            ledgers.push(LedgerReport { ledger: "channel".into(), id: id.clone(), verdict: ledger::verify(&l.path) });
        }
        for (id, l) in &self.clips {
            ledgers.push(LedgerReport { ledger: "clip".into(), id: id.clone(), verdict: ledger::verify(&l.path) });
        }
        // Links to other ledgers name events that must exist somewhere.
        let mut ids = std::collections::HashSet::new();
        let all = std::iter::once(&self.project).chain(self.channels.values()).chain(self.clips.values());
        for l in all.clone() {
            for e in l.events() {
                ids.insert(e.event_id.clone());
            }
        }
        let mut dangling = Vec::new();
        for l in all {
            for e in l.events() {
                for link in e.parent_links.iter().flatten() {
                    if !ids.contains(link) {
                        dangling.push(json!({ "event": e.event_id, "link": link }));
                    }
                }
            }
        }
        // Each asset's name is its hash.
        let mut assets = Vec::new();
        if let Ok(rd) = std::fs::read_dir(self.root.join("assets")) {
            for e in rd.flatten() {
                let p = e.path();
                let Some(stem) = p.file_stem().and_then(|s| s.to_str()) else { continue };
                if stem.starts_with('.') {
                    continue;
                }
                let got = hash_file(&p).unwrap_or_default();
                assets.push(json!({ "file": p.file_name().and_then(|s| s.to_str()), "ok": got == stem }));
            }
        }
        // Every asset a clip names is present.
        let st = self.fold();
        let mut missing = Vec::new();
        for c in &st.clips {
            // The sound, and the picture of a clip on a video channel.
            let video = c.get("video").and_then(|v| v.get("asset"));
            for h in [c.get("asset"), video].into_iter().flatten().filter_map(Value::as_str) {
                if self.asset_path(h).is_none() {
                    missing.push(json!({ "clip": c.get("id"), "asset": h }));
                }
            }
        }
        let cached: Option<State> = std::fs::read(self.root.join("state/project.json")).ok().and_then(|b| serde_json::from_slice(&b).ok());
        let state = match cached {
            None => "missing",
            Some(c) if c == st => "matches",
            Some(_) => "stale",
        };
        let ok = ledgers.iter().all(|l| l.verdict.status == "intact") && dangling.is_empty() && assets.iter().all(|a| a["ok"] == true) && missing.is_empty();
        Report { ok, ledgers, dangling_links: dangling, assets, missing_assets: missing, state: state.into() }
    }
}

fn sealed(l: &Ledger) -> bool {
    l.events().last().is_some_and(|e| e.event_type == ledger::SEALED)
}

fn closed(l: &Ledger) -> bool {
    l.events().iter().rev().find(|e| e.event_type != ledger::SEALED).is_some_and(|e| e.event_type.ends_with(".delete"))
}

#[derive(Debug, Clone, Serialize)]
pub struct LedgerReport {
    pub ledger: String,
    pub id: String,
    #[serde(flatten)]
    pub verdict: Verdict,
}

#[derive(Debug, Clone, Serialize)]
pub struct Report {
    pub ok: bool,
    pub ledgers: Vec<LedgerReport>,
    pub dangling_links: Vec<Value>,
    pub assets: Vec<Value>,
    pub missing_assets: Vec<Value>,
    /// the state cache: matches, stale or missing (stale and missing are rebuilt, not errors)
    pub state: String,
}

/// Fold one ledger's events into its objects, by id. A payload with `value`
/// creates (or replaces) an object; one with `set` changes fields (null
/// removes a field); an event type ending in `.delete` deletes it, which
/// leaves `None`. Every other event (opened, sealed, links) changes nothing.
pub fn fold_events(events: &[Event]) -> BTreeMap<String, Option<Map<String, Value>>> {
    let mut objs: BTreeMap<String, Option<Map<String, Value>>> = BTreeMap::new();
    for ev in events {
        let Some(id) = ev.payload.get("id").and_then(Value::as_str) else { continue };
        if ev.event_type.ends_with(".delete") {
            objs.insert(id.to_string(), None);
        } else if let Some(v) = ev.payload.get("value").and_then(Value::as_object) {
            objs.insert(id.to_string(), Some(v.clone()));
        } else if let Some(set) = ev.payload.get("set").and_then(Value::as_object) {
            if let Some(Some(o)) = objs.get_mut(id) {
                for (k, v) in set {
                    if v.is_null() {
                        o.remove(k);
                    } else {
                        o.insert(k.clone(), v.clone());
                    }
                }
            }
        }
    }
    objs
}

/// sha256 of a file, streamed.
pub fn hash_file(path: &Path) -> Result<String, String> {
    use sha2::{Digest, Sha256};
    let mut f = std::fs::File::open(path).map_err(io(path))?;
    let mut h = Sha256::new();
    let mut buf = vec![0u8; 1 << 20];
    loop {
        let n = f.read(&mut buf).map_err(io(path))?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    Ok(ledger::hex(&h.finalize()))
}

/// Write through a temp file and rename, so a reader never sees half a file.
pub fn write_atomic(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let tmp = path.with_extension(format!("tmp{}", std::process::id()));
    std::fs::write(&tmp, bytes).map_err(io(&tmp))?;
    std::fs::rename(&tmp, path).map_err(io(path))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmpdir(name: &str) -> PathBuf {
        let p = std::env::temp_dir().join(format!("trak-pkg-{name}-{}.trak", std::process::id()));
        let _ = std::fs::remove_dir_all(&p);
        p
    }

    fn build(root: &Path) -> (Package, Identity) {
        let ident = Identity::from_seed([3; 32]);
        let mut p = Package::create(root, "Test", 48_000, 120.0, &ident, "human/hand", "test").unwrap();
        let pid = p.manifest.project_id.clone();
        p.channel_event(&ident, "ch1", "human/hand", "trak.channel.create", json!({ "id": "ch1", "value": { "id": "ch1", "name": "Vox", "gain_db": 0.0, "pan": 0.0, "mute": false } }), &[]).unwrap();
        p.project_event(&ident, "human/hand", "trak.project.channel_add", json!({ "id": pid, "set": { "channels": ["ch1"] } }), &[]).unwrap();
        let src = p.scratch().join("a.wav");
        std::fs::write(&src, b"RIFF....not really audio").unwrap();
        let hash = p.add_asset_file(&src, "wav").unwrap();
        p.clip_event(&ident, "c1", "machine/import", "trak.clip.create", json!({ "id": "c1", "value": { "id": "c1", "channel": "ch1", "asset": hash, "start": 0, "offset": 0, "length": 100 } }), &[]).unwrap();
        p.clip_event(&ident, "c1", "machine/mcp:test", "trak.clip.trim", json!({ "id": "c1", "set": { "length": 50 } }), &[]).unwrap();
        (p, ident)
    }

    #[test]
    fn create_fold_and_reopen() {
        let root = tmpdir("fold");
        let (p, _) = build(&root);
        let st = p.write_state().unwrap();
        assert_eq!(st.channels.len(), 1);
        assert_eq!(st.clips[0]["length"], 50);
        // Without its state folder it still opens fully.
        std::fs::remove_dir_all(root.join("state")).unwrap();
        let q = Package::open(&root).unwrap();
        assert_eq!(q.fold(), st);
        let r = q.verify();
        assert!(r.ok, "{r:?}");
        assert_eq!(r.state, "missing");
    }

    #[test]
    fn seal_and_tamper() {
        let root = tmpdir("seal");
        let (mut p, ident) = build(&root);
        p.seal(&ident, "machine/trak", "test").unwrap();
        p.write_state().unwrap();
        assert!(p.verify().ok);
        // Change one byte of the clip ledger.
        let lp = root.join("ledger/clips/c1.jsonl");
        let t = std::fs::read_to_string(&lp).unwrap().replacen("\"length\":50", "\"length\":51", 1);
        std::fs::write(&lp, t).unwrap();
        let r = Package::open(&root).unwrap().verify();
        assert!(!r.ok);
        let c = r.ledgers.iter().find(|l| l.id == "c1").unwrap();
        assert_eq!(c.verdict.status, "broken");
    }

    #[test]
    fn format_major_matches_format_version() {
        assert_eq!(FORMAT_VERSION.split('.').next().unwrap().parse::<u64>().unwrap(), FORMAT_MAJOR);
    }

    #[test]
    fn newer_major_is_refused() {
        let root = tmpdir("major");
        let (mut p, _) = build(&root);
        p.manifest.version = "2.0.0".into();
        p.write_manifest().unwrap();
        assert!(Package::open(&root).is_err());
    }

    #[test]
    fn a_video_clip_needs_its_picture() {
        let root = tmpdir("video");
        let (mut p, ident) = build(&root);
        let src = p.scratch().join("v.mov");
        std::fs::write(&src, b"....moov not really a movie").unwrap();
        let vh = p.add_asset_file(&src, "mov").unwrap();
        assert_eq!(p.asset_path(&vh).unwrap().extension().unwrap(), "mov");
        let video = json!({ "asset": vh, "container": "mov", "format": "h264", "width": 1920, "height": 1080, "frames": 3, "seconds": 0.1, "offset": -480, "sync": "host_time" });
        p.clip_event(&ident, "c1", "machine/trak", "trak.clip.sync", json!({ "id": "c1", "set": { "video": video } }), &[]).unwrap();
        p.write_state().unwrap();
        let r = p.verify();
        assert!(r.ok, "{r:?}");
        // Without the movie the project doesn't verify.
        let mov = p.asset_path(&vh).unwrap();
        std::fs::remove_file(&mov).unwrap();
        let r = p.verify();
        assert!(!r.ok);
        assert_eq!(r.missing_assets[0]["asset"], json!(vh));
    }

    #[test]
    fn delete_keeps_the_ledger() {
        let root = tmpdir("del");
        let (mut p, ident) = build(&root);
        p.clip_event(&ident, "c1", "human/hand", "trak.clip.delete", json!({ "id": "c1" }), &[]).unwrap();
        assert!(p.fold().clips.is_empty());
        assert!(root.join("ledger/clips/c1.jsonl").exists());
        let sealed = p.seal(&ident, "machine/trak", "close").unwrap();
        assert!(!sealed.iter().any(|s| s["id"] == "c1"));
    }
}
