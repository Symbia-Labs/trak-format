#!/usr/bin/env node
// Verify a .trak package with nothing but node: no TRAK code, no packages.
// It is the proof that docs/format.md is enough to read the format.
//   node tools/trak-verify.mjs <project.trak>
// Prints one JSON report; exits 0 when every chain, signature, asset and link
// holds and the state cache matches the ledgers.
import { createHash, createPublicKey, verify } from "node:crypto";
import { closeSync, existsSync, openSync, readdirSync, readFileSync, readSync } from "node:fs";
import { join } from "node:path";

const dir = process.argv[2];
if (!dir) {
  console.error("usage: node tools/trak-verify.mjs <project.trak>");
  process.exit(2);
}

// RFC 8785: keys sorted by UTF-16 code units, no whitespace, ECMAScript
// number form. JSON.stringify already writes numbers and strings that way.
const canonical = (v) =>
  v === null || typeof v !== "object"
    ? JSON.stringify(v)
    : Array.isArray(v)
      ? `[${v.map(canonical).join(",")}]`
      : `{${Object.keys(v)
          .sort()
          .map((k) => `${JSON.stringify(k)}:${canonical(v[k])}`)
          .join(",")}}`;
const sha256 = (b) => createHash("sha256").update(b).digest();
// A file's sha256 in 1 MiB reads: video assets can be larger than one Buffer.
function sha256File(path) {
  const h = createHash("sha256");
  const buf = Buffer.alloc(1 << 20);
  const fd = openSync(path, "r");
  try {
    for (let n; (n = readSync(fd, buf, 0, buf.length, null)) > 0; ) h.update(buf.subarray(0, n));
  } finally {
    closeSync(fd);
  }
  return h.digest();
}
const without = (ev, ...keys) => Object.fromEntries(Object.entries(ev).filter(([k]) => !keys.includes(k)));
const GENESIS = Buffer.alloc(32);

function checkLedger(file) {
  const lines = readFileSync(file, "utf8").split("\n").filter((l) => l.trim());
  let chain = GENESIS;
  let key = null;
  let brokenAt = null;
  const badSignatures = [];
  const events = [];
  lines.forEach((line, i) => {
    let ev;
    try {
      ev = JSON.parse(line);
    } catch {
      if (brokenAt === null) brokenAt = i;
      return;
    }
    events.push(ev);
    if (brokenAt === null) {
      const digest = sha256(canonical(without(ev, "checksum", "signature")));
      const next = sha256(Buffer.concat([chain, digest]));
      if (ev.checksum !== `sha256:${next.toString("hex")}`) brokenAt = i;
      else chain = next;
    }
    if (ev.event_type === "trak.ledger.opened") key = createPublicKey(ev.payload.publicKey);
    const sig = typeof ev.signature === "string" && ev.signature.startsWith("ed25519:") ? Buffer.from(ev.signature.slice(8), "base64") : null;
    const signed = sha256(canonical(without(ev, "signature")));
    if (!key || !sig || !verify(null, signed, key, sig)) badSignatures.push(i);
  });
  return { events, report: { events: lines.length, status: brokenAt !== null ? "broken" : badSignatures.length ? "unsigned" : "intact", broken_at: brokenAt, bad_signatures: badSignatures, head: chain.toString("hex") } };
}

// Folding: create sets an object, an update merges `set` (null removes a
// field), an event type ending in .delete removes the object.
function fold(events, into) {
  for (const ev of events) {
    const p = ev.payload ?? {};
    if (!p.id || ev.event_type.startsWith("trak.ledger.")) continue;
    if (ev.event_type.endsWith(".delete")) delete into[p.id];
    else if (p.value) into[p.id] = structuredClone(p.value);
    else if (p.set && into[p.id]) {
      for (const [k, v] of Object.entries(p.set)) {
        if (v === null) delete into[p.id][k];
        else into[p.id][k] = v;
      }
    }
  }
  return into;
}

const manifest = JSON.parse(readFileSync(join(dir, "trak.json"), "utf8"));
const ledgers = [];
const eventIds = new Set();
const allEvents = [];
const otherLedgers = new Map();
const add = (kind, id, file) => {
  const { events, report } = checkLedger(file);
  ledgers.push({ ledger: kind, id, ...report });
  for (const e of events) {
    eventIds.add(e.event_id);
    allEvents.push(e);
  }
  return events;
};
const projectEvents = add("project", manifest.project_id, join(dir, "ledger/project.jsonl"));
const objects = fold(projectEvents, {});
for (const kind of ["channels", "clips"]) {
  const d = join(dir, "ledger", kind);
  if (!existsSync(d)) continue;
  for (const f of readdirSync(d).filter((f) => f.endsWith(".jsonl")).sort()) {
    const events = add(kind.slice(0, -1), f.slice(0, -6), join(d, f));
    otherLedgers.set(`${kind.slice(0, -1)}/${f.slice(0, -6)}`, events);
    fold(events, objects);
  }
}

// Every end a project seal names must still be there: a ledger cut short keeps
// a good chain and good signatures, and no longer reaches the seal's head.
const cutLedgers = new Map();
const latestEnd = new Map();
let lastNaming = 0;
projectEvents.forEach((ev, i) => {
  if (ev.event_type !== "trak.ledger.sealed" || !ev.payload?.ledgers) return;
  lastNaming = i + 1;
  for (const kind of ["channels", "clips"]) {
    for (const [id, end] of Object.entries(ev.payload.ledgers[kind] ?? {})) {
      const name = `${kind.slice(0, -1)}/${id}`;
      const found = otherLedgers.get(name) ?? [];
      const problem = !found.length ? "missing" : found.length < end.events ? "short" : found[end.events - 1]?.checksum !== `sha256:${end.head}` ? "different" : null;
      if (problem) cutLedgers.set(name, { ledger: kind.slice(0, -1), id, problem, sealed_events: end.events, events: found.length, seal: ev.event_id });
      latestEnd.set(name, end.events);
    }
  }
});
let unsealed = projectEvents.length - lastNaming;
for (const [name, events] of otherLedgers) unsealed += Math.max(0, events.length - (latestEnd.get(name) ?? 0));

const dangling = allEvents.flatMap((e) => (e.parent_links ?? []).filter((l) => l && !eventIds.has(l)).map((l) => ({ event: e.event_id, link: l })));

const assets = [];
const assetDir = join(dir, "assets");
for (const f of existsSync(assetDir) ? readdirSync(assetDir).sort() : []) {
  if (f.startsWith(".")) continue;
  const hash = f.replace(/\.[^.]+$/, "");
  assets.push({ file: f, ok: sha256File(join(assetDir, f)).toString("hex") === hash });
}
const present = new Set(assets.map((a) => a.file.replace(/\.[^.]+$/, "")));
// Every asset a clip names: its sound, and its picture on a video channel.
const named = Object.values(objects).filter((o) => o.kind === "clip").flatMap((o) => [o.asset, o.video?.asset]).filter(Boolean);
const missing = [...new Set(named.filter((h) => !present.has(h)))];

// The state cache, if there is one, must be the fold of the ledgers.
let state = "missing";
const statePath = join(dir, "state/project.json");
if (existsSync(statePath)) {
  const s = JSON.parse(readFileSync(statePath, "utf8"));
  const pick = (kind) => Object.fromEntries(Object.entries(objects).filter(([, o]) => o.kind === kind));
  const listed = (v) => (Array.isArray(v) ? Object.fromEntries(v.map((o) => [o.id, o])) : v ?? {});
  const same =
    canonical(s.project) === canonical(objects[manifest.project_id]) &&
    canonical(listed(s.channels)) === canonical(pick("channel")) &&
    canonical(listed(s.clips)) === canonical(pick("clip")) &&
    canonical(listed(s.takes)) === canonical(pick("take"));
  state = same ? "matches" : "stale";
}

const ok = ledgers.every((l) => l.status === "intact") && !cutLedgers.size && !dangling.length && assets.every((a) => a.ok) && !missing.length && state !== "stale";
console.log(JSON.stringify({ ok, format: `${manifest.format} ${manifest.version}`, ledgers: ledgers.length, not_intact: ledgers.filter((l) => l.status !== "intact"), cut_ledgers: [...cutLedgers.values()], unsealed_events: unsealed, dangling_links: dangling, assets: assets.length, bad_assets: assets.filter((a) => !a.ok), missing_assets: missing, state }, null, 2));
process.exit(ok ? 0 : 1);
