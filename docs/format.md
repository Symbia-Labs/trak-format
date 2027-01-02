# The TRAK project format, version 1.3

Status: open specification, version 1.3.0, December 2026. Symbia Labs.
License: this document is CC BY 4.0; the reference library (`format/`, the
`trak-format` crate) and the verifier (`tools/trak-verify.mjs`) are Apache-2.0
OR MIT. Anyone may read and write the format without asking.

A TRAK project is a folder of plain files: lossless audio named by its hash,
video beside it where a channel films as it records,
and append-only JSON Lines ledgers that say what happened to every channel
and every clip, who did it, and in what order. Each ledger is hash-chained
and signed, so a reader can tell whether anything was changed after the fact.
Nothing in the format needs TRAK: `tools/trak-verify.mjs` checks a whole
project with node alone, in about 170 lines.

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
  assets/<sha256>.mov|.mp4     video (§4.1), named the same way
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
  "version": "1.3.0",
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

### 4.1 Video

A clip on a video channel (§7) pairs its audio asset with a video asset: a
QuickTime movie (`.mov`), or MPEG-4 (`.mp4`), holding **one video track and
no audio track**. The sound of the pair is always the clip's own lossless
audio asset, so nothing about the audio changes when there is a picture.

| `video.format` | Codec | When |
| --- | --- | --- |
| `h264` | H.264 | the default: small files, plays everywhere |
| `hevc` | H.265 / HEVC | smaller at the same quality |
| `prores422` | Apple ProRes 422 | for editing and grading: large, visually lossless |

Video is the one place the format holds lossy coding, because cameras and
editors work that way; a writer SHOULD offer `prores422` for work that needs
more. A reader that does not show video MUST still play the clip's audio,
and MAY ignore `video` altogether: a 1.0 reader sees an ordinary audio clip.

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
| `machine/trak` | machine | the ledger's own opened and sealed events, and the measurements TRAK makes after a take (§5.5) |

The class is the part before the slash.

### 5.3 Event types

| Ledger | Types |
| --- | --- |
| project | `trak.project.create`, `.update`, `.tempo`, `.channel_add`, `.channel_remove`, `.channel_order`, `.export`; `trak.take.add`, `trak.take.update` |
| channel | `trak.channel.create`, `.update`, `.rename`, `.gain`, `.pan`, `.mute`, `.input`, `.delete`, `.clip_add`, `.clip_remove`, `.clip_in`, `.clip_out` |
| clip | `trak.clip.create`, `.update`, `.move`, `.trim`, `.fade`, `.gain`, `.mute`, `.rename`, `.loop`, `.sample`, `.split`, `.import`, `.consolidate`, `.reverse`, `.normalize`, `.sync`, `.measure`, `.delete` |
| every ledger | `trak.ledger.opened`, `trak.ledger.sealed` |

A writer MAY add event types under `trak.`; a reader MUST fold an unknown type
by its payload's shape (§6) and otherwise ignore it. A clip that moves between
channels writes `clip_out` in the old channel's ledger and `clip_in` in the
new one, each linking the clip ledger's event in `parent_links`.

### 5.4 Seals

`trak.ledger.sealed` commits to what came before:
`{reason, head, events, state_sha256}`, where `head` is the chain value before
the seal, `events` the count of events before it, and `state_sha256` the
sha256 of the canonical fold of this ledger. Writers seal after each take, after
measuring, on close, on export and on request. A ledger whose last event is already a seal,
or whose object was deleted, is not sealed again.

A ledger with its last events removed still has a good chain and good
signatures, so its own seals cannot show the cut. The **project** ledger's
seal therefore also names where the other ledgers end:

```json
"ledgers": {
  "channels": { "ch1c9d17b0ce02": { "events": 9, "head": "…" } },
  "clips":    { "c772a2b910954":  { "events": 4, "head": "…" } }
}
```

`events` is that ledger's length and `head` its chain value at that length,
its own seal included. A writer MUST append the project's seal after the
others, and MUST name every ledger whose end differs from the last one a
project seal named for it, deleted objects' ledgers included. A kind with
nothing to name is left out. The project is sealed again whenever there is an
end to name, even if its own last event is a seal.

A reader MUST check every end that any project seal names, not only the
latest. The ledger is **cut** when it is absent (`missing`), has fewer events
than `events` (`short`), or its chain value at `events` is not `head`
(`different`). Events that no project seal covers are counted and are not an
error: they were written since the last seal, or by a writer older than 1.2.

This does not show events cut from the end of the project ledger itself. That
takes a copy of its head kept outside the project.

### 5.5 Measurements

`trak.clip.measure` keeps what a program measured in a clip's recording. Its
payload is `{id, measurement}`, with no `value` or `set`, so folding it changes
nothing. Measuring again appends another; the newest one is the current one.

A measurement describes the **whole asset** it names, not the clip: trims,
gain, fades and loops play no part, and positions count the asset's own
frames. After the clip is rendered to a new asset (`previous_asset`, §7) its
earlier measurements still describe the asset they name.

| Field | Holds |
| --- | --- |
| `asset`, `rate`, `channels`, `frames` | the asset's sha256, and what was decoded from it |
| `code` | `{name, version, commit, sha256, generator}`: the measuring library, the commit it came from, a sha256 that fixes its source files, and the program that ran it. TRAK's `sha256` is that of `vendor/audio-measure/SHA256SUMS` |
| `settings`, `settings_sha256` | every threshold used, and the sha256 of its canonical form (§5.1) |
| `integrated_lufs`, `range_lu` | EBU R128 loudness and loudness range |
| `true_peak_dbtp`, `sample_peak_dbfs` | the highest peak of any channel |
| `bands_db` | RMS level of each octave band in `settings.band_hz`, of the channels' average |
| `stereo` | `{width, bass_width, correlation, balance_db}`; null unless there are two channels with sound |
| `by_channel` | one per channel: `{clipped, clipped_samples, clips, gaps_inside, gaps_at_edges, gaps, floor_dbfs, loud_dbfs}` |

`clips` lists `{start, samples, peak_dbfs}` and `gaps` lists `{start, samples,
edge}`, the first `settings.listed` of each; the counts cover all. A gap is a
run of exact zeros. Levels are rounded to 0.01, since machines differ in the
last digits of the arithmetic. A value that doesn't exist, such as the loudness
of silence, is null: JSON has no infinity. A writer MAY leave fields out or add
others, and a reader MUST NOT take a missing or null value for zero.

A dropout that left no zeros behind can't be found this way. A take's `lost`
(§7) says what the recorder itself dropped.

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
`{id, kind:"channel", name, input:[1-based device inputs], gain_db, pan:-1..1, mute, color, type?}`
A mono input list gives a mono channel, two inputs a stereo one.

`type` is `audio` (also when absent) or `video`. A video channel records a
camera and a sound source as a pair, in the same takes as the audio channels:

| Field | Meaning |
| --- | --- |
| `camera` | `{uid, name}`: the capture device, by the platform's unique id |
| `audio` | `inputs`: the sound comes from `input`, inputs of the audio interface; `mic`: from a capture device of its own, such as the camera's microphone |
| `mic` | `{uid, name}` when `audio` is `mic`, else null; `input` is then `[]` |
| `video_codec` | `h264`, `hevc` or `prores422` (§4.1) |

The channel's gain, pan and mute act on its sound as on any channel.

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
| `video` | clips on a video channel: the picture that goes with the sound (below) |

Readers MUST ignore fields they do not know.

#### The `video` of a clip

`{asset, container, format, width, height, frames, dropped, seconds, offset, camera, sync}`

| Field | Meaning |
| --- | --- |
| `asset` | sha256 of the video asset |
| `container`, `format` | `mov` or `mp4`; `h264`, `hevc` or `prores422` |
| `width`, `height`, `frames`, `seconds` | as recorded; `dropped` counts frames the camera dropped |
| `offset` | project frames from the start of the clip's **audio asset** to the first video frame; negative when the picture started first |
| `camera` | the camera's name when it was recorded |
| `sync` | how `offset` was found: `host_time` (both streams stamped by the host clock), `estimated`, or `manual` |

The picture shown at timeline frame `t` is the video frame at
`(t - start + offset_clip - video.offset) / rate` seconds into the video
asset, where `offset_clip` is the clip's own `offset`. Moving, trimming and
splitting a clip therefore keep picture and sound together. A render that
writes a new audio asset from the clip's region (§7, `previous_asset`)
subtracts the old clip `offset` from `video.offset`. `trak.clip.sync` sets
`video.offset` by hand.

### Take
`{id, kind:"take", number, start, length, seconds, clips:[id...], device, rate, keep, notes, started, lost?}`

`lost` is `{frames, blocks}`: sound the recorder dropped from the interface's
inputs because it fell behind, in frames of the take, and in how many blocks.
Nothing marks the place: the sound after a dropped block follows straight on
from the sound before it, so it sits too early by that much. Zeros mean the
recorder dropped nothing, not that the device or the driver didn't. Absent
means it wasn't counted.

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

A project **verifies** when every ledger is intact, no ledger is cut (§5.4), every `parent_links` entry
names an event that exists in the project, every asset's hash matches its
name, every clip's asset (and video asset) is present, and the state cache is missing or
matches the fold.

```
node tools/trak-verify.mjs Song.trak         # node alone
trak verify Song.trak                        # the reference library
```

## 11. Versioning of this document

1.0.0, December 2026: first publication.

1.1.0, December 2026: video channels. Channel `type`, `camera`, `audio`,
`mic` and `video_codec`; a clip's `video`; video assets (`.mov`, `.mp4`);
`trak.clip.sync`. A 1.0 reader reads 1.1 projects, seeing the sound of each
video clip as an ordinary audio clip.

1.2.0, December 2026: the project's seals name where every other ledger ends
(`ledgers`, §5.4), and a reader checks each one. Earlier readers read 1.2
projects and do not notice a cut. Earlier projects verify as before, with
their events counted as unsealed until a 1.2 writer seals them.

1.3.0, December 2026: measurements (`trak.clip.measure`, §5.5) and a take's
`lost` (§7). Earlier readers read 1.3 projects, and earlier projects have
neither.
