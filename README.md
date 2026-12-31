# Ward-Beck Module Core

The Rust crates that the Ward-Beck module repositories and the
[Ward-Beck Audio Tap](https://github.com/WardBeckSystems/Ward-Beck-Audio-Tap) share. A module takes them from here by
git tag, so a clone of the module repository alone builds and passes its tests.

| Folder | Crate | What it is |
|---|---|---|
| `plugin/` | `wbs-plugin` | the contract every application plugs into |
| `utils/plugin-build/` | `wbs-plugin-build` | the build step that writes a plugin's endpoint catalogue |
| `utils/log/` | `wbs-log` | logging |
| `utils/common/` | `wbs-common` | what every application needs |
| `utils/values/` | `wbs-values` | value types |
| `utils/net/` | `wbs-net` | sockets and interfaces |
| `utils/sys/` | `wbs-sys` | the operating system, clocks, PTP (Precision Time Protocol) |
| `utils/mxl/` | `wbs-mxl` | MXL (Media eXchange Layer) reader and writer |
| `utils/rackio/` | `wbs-rackio` | rack inputs and outputs |
| `utils/sdp/` | `wbs-sdp` | SDP (Session Description Protocol) |
| `utils/nmos-model/` | `wbs-nmos-model` | NMOS (Networked Media Open Specifications) IS-12 device model |
| `utils/tally/` | `wbs-tally` | tallies |
| `utils/samples/` | `wbs-samples` | sample files, fetched when asked |
| `utils/wave/` | `wbs-wave` | WAVE files that symphonia cannot read: RF64, BW64 and more than 26 channels |
| `utils/asset-address/` | `wbs-asset-address` | The address of an asset that does not depend on its place (`urn:uuid:…`), and the saved lists that follow their files by it |
| `utils/as-run/` | `wbs-as-run` | what a player tells the as-run log from its audio pass: it takes no memory, opens no file and never waits |
| `utils/golden/` | `wbs-golden` | golden-file tests (dev-dependency) |
| `utils/pass-proof/` | `wbs-pass-proof` | proof that a warm audio pass allocates nothing and opens no file, and recorded output blocks (dev-dependency) |
| `linux/*.tsv` | | tables that `wbs-common` builds in: ports, modules, module costs |

## Test

```
cargo test --locked --workspace
```

## Use from a module

```toml
[dependencies]
wbs-log = { git = "https://github.com/WardBeckSystems/Ward-Beck-Module-Core", tag = "v1.0.0" }
```

## Change a shared crate

Change it here, tag a new version, then move the `core` submodule of the Audio Tap and the `tag` in the module
repositories that need the change. The Audio Tap patches this git address to its `core` folder, so the Tap always builds
what the submodule holds.

The first commit is a copy of these folders as they were in the Audio Tap at commit `a3a47d0`; their earlier history is
there.

Apache-2.0. See `LICENSE` and `NOTICE`.
