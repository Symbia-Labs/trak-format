# The TRAK project format, version 1.0

Status: open specification, version 1.0.0, December 2026. Symbia Labs.
License: this document is CC BY 4.0; the reference library (`format/`, the
`trak-format` crate) and the verifier (`tools/trak-verify.mjs`) are Apache-2.0
OR MIT. Anyone may read and write the format without asking.

A TRAK project is a folder of plain files: lossless audio named by its hash,
and append-only JSON Lines ledgers that say what happened to every channel
and every clip, who did it, and in what order. Each ledger is hash-chained
and signed, so a reader can tell whether anything was changed after the fact.
Nothing in the format needs TRAK: `tools/trak-verify.mjs` checks a whole
project with node alone, in about 150 lines.

The key words MUST, SHOULD and MAY are used as in RFC 2119.

## 1. Two forms

| Form | What it is | Use |
| --- | --- | --- |
| `.trak` | a folder (a macOS package, `com.symbialabs.trak.project`, conforming to `com.apple.package`) | working copy |
| `.trakz` | a zip archive of that folder, entries **stored** (not compressed), ZIP64 when large, every entry under `<name>.trak/` | sharing |

Audio is already compact (FLAC) or meant to stay raw (WAV), so `.trakz` does
not compress. A reader MUST refuse entries whose path would leave the folder
(`..`, absolute paths) and MUST NOT overwrite an existing folder when unpacking.
Writers SHOULD leave out `.tmp/`, `.recording/` and `.DS_Store`.

## 2. Layout

```
Song.trak/
  trak.json                    manifest
  ledger/project.jsonl         the project ledger
  ledger/channels/<id>.jsonl   one ledger per channel
  ledger/clips/<id>.jsonl      one ledger per clip
  state/project.json           cache: the fold of the ledgers (optional)
  assets/<sha256>.flac|.wav    audio, named by the sha256 of the file's bytes
  recipes/<id>.json            how a synthesized clip can be rendered again
  keys/<install>.pub           the public key of each install that wrote here
```

The ledgers are the record. `state/project.json` is a cache a reader MAY use
when it matches and MUST be able to do without: folding the ledgers (§6)
gives it back. Assets are immutable; writers SHOULD make them read-only.

## 3. The manifest, `trak.json`

```json
{
  "format": "trak",
  "version": "1.0.0",
  "project_id": "p2acae4ec0add",
  "name": "T1",
  "rate": 48000,
  "tempo": 120.0,
  "meter": [4, 4],
  "channels": ["ch1c9d17b0ce02", "chb6ba8ed3bed4"],
  "created": "2026-12-14T20:32:25.108Z",
  "generator": "TRAK 0.1.0"
}
```

`rate` is the project's sample rate, fixed for its life. Every position and
length in the format is a count of frames **at this rate** (§7). `tempo`,
`meter`, `name` and `channels` (the channel order) repeat what the project
ledger says, for readers that only want a listing.

`version` is semantic. A reader MUST refuse a project whose major version is
newer than its own, and SHOULD read a newer minor version, ignoring fields
it does not know.

## 4. Audio

| Asset | When |
| --- | --- |
| FLAC, 16-bit | integer sources of 16 bits or fewer |
| FLAC, 24-bit | integer sources of 17 to 24 bits; the default for recording |
| WAV, 32-bit float (IEEE, `WAVE_FORMAT_IEEE_FLOAT`) | float sources, 32-bit integer sources, and every lossy source once decoded |

Assets keep the sample rate and channel count they arrived with; the clip
records both (`asset_rate`, `asset_channels`) and players resample to the
project rate. WAV files larger than 4 GiB are RF64. A lossy import (MP3, AAC,
Ogg) is decoded once and kept as WAV 32f: nothing is lost after the import,
and the clip's `origin.lossless` says the source was lossy.

An asset's file name is the lowercase hex sha256 of its bytes plus the
extension. The same audio imported twice is stored once.

## 5. Ledgers

Each ledger is UTF-8 JSON Lines, one event per line, appended and never
rewritten. The event shape is the one Symbia's studio apps share (Bias
`docs/events.md`, after symbia-lineage's `chain.ts`):

| Field | Holds |
| --- | --- |
| `event_id` | UUID v4 |
| `timestamp` | UTC, RFC 3339 with milliseconds |
| `actor_identity` | who acted (§5.2) |
| `event_type` | `trak.<object>.<verb>` (§5.3) |
| `payload` | create `{id, value}`, update `{id, set}`, delete `{id}`, plus fields some types add |
| `continuity_context` | the project's `{rate, tempo}` when it happened, or null |
| `parent_links` | `[previous event in this ledger, ...events in other ledgers this one depends on]`, by `event_id`; the first event's previous is null |
| `checksum` | `sha256:` + chain(n) |
| `signature` | `ed25519:` + base64 signature |

### 5.1 Chain and signature

```
canonical(x) = RFC 8785 (JCS) serialization of x
digest(n)    = sha256( canonical(event n without checksum and signature) )
chain(-1)    = 32 zero bytes
chain(n)     = sha256( chain(n-1) ‖ digest(n) )          (raw bytes, not hex)
checksum     = "sha256:" + hex(chain(n))
signature    = "ed25519:" + base64( Ed25519( sha256( canonical(event without signature) ) ) )
```

The key that signs is named by the latest `trak.ledger.opened` event before
it in the same ledger, whose payload is `{install, publicKey}`: `publicKey` is
an SPKI PEM Ed25519 key and `install` the first 16 hex digits of
sha256(raw 32-byte key). A writer MUST append `trak.ledger.opened` before its
first event in a ledger and again whenever the signing key changes (another
install, another machine). Writers SHOULD also copy the PEM to
`keys/<install>.pub`.

A ledger's verdict is **intact** when every checksum follows and every
signature verifies, **unsigned** when the chain holds but a signature does
not, and **broken** from the first checksum that does not follow.

What a signature asserts: this install received the change from the named
actor and appended it in this order. It does not prove the actor is who it
says (an MCP client names itself), nor that the change was a good one.

### 5.2 Actors

| Actor | Class | From |
| --- | --- | --- |
| `human/hand` | human | the app's window or menu-bar item |
| `human/midi` | human | a mapped controller |
| `machine/mcp:<client>` | machine | an MCP client, by the name it gave in `initialize` |
| `machine/api:<client>` | machine | the HTTP API or the CLI, by `X-Trak-Client` or User-Agent |
| `machine/import` | machine | audio taken in from a file, a sample library or a render |
| `machine/external` | machine | a change found on disk that no event recorded |
| `machine/trak` | machine | the ledger's own opened and sealed events |

The class is the part before the slash.

### 5.3 Event types

| Ledger | Types |
| --- | --- |
| project | `trak.project.create`, `.update`, `.tempo`, `.channel_add`, `.channel_remove`, `.channel_order`, `.export`; `trak.take.add`, `trak.take.update` |
| channel | `trak.channel.create`, `.update`, `.rename`, `.gain`, `.pan`, `.mute`, `.input`, `.delete`, `.clip_add`, `.clip_remove`, `.clip_in`, `.clip_out` |
| clip | `trak.clip.create`, `.update`, `.move`, `.trim`, `.fade`, `.gain`, `.mute`, `.rename`, `.loop`, `.sample`, `.split`, `.import`, `.consolidate`, `.reverse`, `.normalize`, `.delete` |
| every ledger | `trak.ledger.opened`, `trak.ledger.sealed` |

A writer MAY add event types under `trak.`; a reader MUST fold an unknown type
by its payload's shape (§6) and otherwise ignore it. A clip that moves between
channels writes `clip_out` in the old channel's ledger and `clip_in` in the
new one, each linking the clip ledger's event in `parent_links`.

### 5.4 Seals

`trak.ledger.sealed` commits to what came before:
`{reason, head, events, state_sha256}`, where `head` is the chain value before
the seal, `events` the count of events before it, and `state_sha256` the
sha256 of the canonical fold of this ledger. Writers seal after each take, on
close, on export and on request. A ledger whose last event is already a seal,
or whose object was deleted, is not sealed again.

## 6. Folding

Folding the ledgers in any order gives the project's state:

- `payload.value` present: the object `payload.id` becomes `value`.
- `payload.set` present: merge it into the object; a `null` removes the field.
- `event_type` ends in `.delete`: the object is removed (its ledger stays).
- `trak.ledger.*` events, and payloads without `id`, change no object.

Every object carries `id` and `kind`: `project`, `channel`, `clip` or `take`.
`state/project.json` is `{project, channels, clips, takes}`: the project
object, and the others keyed by id. A cache that differs from the fold is
**stale** and MUST be rebuilt from the ledgers.

## 7. Objects

Positions and lengths are frames at the project rate. A clip plays
`asset[offset .. offset + length]` (in project-rate frames, resampled from
`asset_rate`) starting at `start` on its channel's timeline.

### Project
`{id, kind:"project", name, rate, tempo, meter:[beats, unit], channels:[id...]}`

### Channel
`{id, kind:"channel", name, input:[1-based device inputs], gain_db, pan:-1..1, mute, color}`
A mono input list gives a mono channel, two inputs a stereo one.

### Clip
| Field | Meaning |
| --- | --- |
| `channel` | the channel id, or null for a clip in the pool (samples, unplaced audio) |
| `name` | |
| `source` | `recorded`, `imported`, `sample`, `loop`, `synthesized` or `derived` |
| `asset`, `asset_format` | sha256 of the asset; `flac16`, `flac24` or `wav32f` |
| `asset_rate`, `asset_channels`, `asset_frames` | as stored |
| `start`, `offset`, `length` | placement, in project frames |
| `gain_db`, `fade_in`, `fade_out`, `mute` | fades in frames, linear |
| `loop_length`, `loop_count`, `loop_phase` | a loop repeats `offset .. offset+loop_length`; `length` may exceed it |
| `root_note`, `trim_start`, `trim_end` | samples: MIDI note (C3 = 60) and the hit's bounds |
| `origin` | where the audio came from: `{path, file_name, sha256, codec, lossless, bits, float, rate, channels, metadata, recipe?}` |
| `from`, `split_from` | the clip this one was made from |
| `recipe` | synthesized clips: `recipes/<id>.json` |
| `derived` | `{op, sources:[clip ids], from, to}` for bounces and renders |
| `previous_asset` | after an in-place render (reverse, normalize), the asset it replaced |
| `origin.take_id` | recorded clips: the take; `origin` also holds the device, inputs, latency compensation and start time |

Readers MUST ignore fields they do not know.

### Take
`{id, kind:"take", number, start, length, seconds, clips:[id...], device, rate, keep, notes, started}`

## 8. Recipes

A synthesized clip names a recipe, enough to render it again:

```json
{
  "id": "r49ae30010840", "app": "play", "play_version": "0.1.4",
  "song": "in-his-own-hand", "song_version": "2026-12-14T15-26-36Z",
  "performance": "In His Own Hand", "pass": 1, "tail": null, "rate": 48000,
  "render_dir": "…/renders/2026-12-14T20-33-50Z",
  "manifest_sha256": "…",
  "stems": [{ "name": "mix", "file": "mix.wav", "sha256": "…", "asset": "…", "clip": "…" }]
}
```

Each stem's `sha256` is the rendered file's; it tells whether a new render
matches the old one. `song_version` is the version Play held when it rendered.

## 9. Provenance

Every clip can be followed back to its start: `origin` for audio from outside,
`recipe` for synthesis, `from`/`split_from`/`derived.sources` for audio made in
the project, and `parent_links` across ledgers for the events that caused each
change. TRAK's `provenance` tool walks this graph; any reader can.

## 10. Checking a project

A project **verifies** when every ledger is intact, every `parent_links` entry
names an event that exists in the project, every asset's hash matches its
name, every clip's asset is present, and the state cache is missing or
matches the fold.

```
node tools/trak-verify.mjs Song.trak         # node alone
trak verify Song.trak                        # the reference library
```

## 11. Versioning of this document

1.0.0, December 2026: first publication.
