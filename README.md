# The TRAK project format

An open format for audio projects that keep their own history: lossless audio
named by its hash, and a signed, hash-chained ledger for the project, every
channel and every clip, saying what changed, who changed it and in what order.
It is the format of [TRAK](https://www.symbia-labs.com/trak/), Symbia Labs' recorder, and
anyone may read or write it.

| | |
| --- | --- |
| [`docs/format.md`](docs/format.md) | the specification, version 1.2.0 |
| [`tools/trak-verify.mjs`](tools/trak-verify.mjs) | a verifier in plain node, no dependencies |
| [`src/`](src) | `trak-format`, the reference Rust crate: package, ledgers, folding, seals, `.trakz` |
| [`examples/hello.trak`](examples/hello.trak) | a small project: an imported tone, a loop, a sample and a bounce |

```
node tools/trak-verify.mjs examples/hello.trak
cargo test
```

## Versions

The format and the crate carry separate version numbers. The format version
is the one in `docs/format.md` and in every `trak.json`; it is 1.2.0. The crate
version in `Cargo.toml` follows the Rust API; `trak-format` 0.1.0 reads and
writes format 1.0.0, 0.2.0 writes 1.1.0 (video channels), and 0.3.0 writes
1.2.0 (seals that name where every ledger ends). Each reads the earlier ones.
Release tags (`v0.1.0`) name crate versions.

## In short

- `.trak` is a folder: `trak.json`, `ledger/` (JSON Lines), `assets/<sha256>.flac|.wav` (and `.mov|.mp4` for video channels), `recipes/`, `keys/`, and an optional `state/` cache.
- A video channel pairs each clip's lossless audio with a movie (H.264, HEVC or ProRes, video track only) and the offset between them.
- `.trakz` is the same folder in a stored (uncompressed) zip, for sharing.
- Every event is chained with sha256 over RFC 8785 canonical JSON and signed with Ed25519.
- The ledgers are the record: folding them gives the project's state back.

## License

The specification (`docs/format.md`) is CC BY 4.0. The code is Apache-2.0 OR MIT, at your option.
