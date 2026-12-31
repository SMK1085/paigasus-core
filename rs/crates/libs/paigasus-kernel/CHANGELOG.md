# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.7.0](https://github.com/SMK1085/paigasus-core/compare/paigasus-kernel-v0.6.0...paigasus-kernel-v0.7.0) - 2026-12-31

### Added

- *(rs)* add the permission for one agent to IAM (SMA-1073) ([#757](https://github.com/SMK1085/paigasus-core/pull/757))

## [0.6.0](https://github.com/SMK1085/paigasus-core/compare/paigasus-kernel-v0.5.0...paigasus-kernel-v0.6.0) - 2026-12-25

### Added

- *(rs)* team, project and key tool grants in IAM (SMA-917) ([#656](https://github.com/SMK1085/paigasus-core/pull/656))

## [0.5.0](https://github.com/SMK1085/paigasus-core/compare/paigasus-kernel-v0.4.0...paigasus-kernel-v0.5.0) - 2026-12-13

### Added

- *(rs)* add the MCP server registry to IAM and the kernel (SMA-926) ([#610](https://github.com/SMK1085/paigasus-core/pull/610))
- *(rs)* add the agent outbox with webhook and email delivery ([#597](https://github.com/SMK1085/paigasus-core/pull/597))
- *(rs)* per-tool-call Allow, Deny and Defer for unattended agent runs (SMA-793) ([#580](https://github.com/SMK1085/paigasus-core/pull/580))

### Fixed

- *(rs)* SMA-793 follow-up sweep: decision records, agent_host grants and screen fixes ([#582](https://github.com/SMK1085/paigasus-core/pull/582))

## [0.4.0](https://github.com/SMK1085/paigasus-core/compare/paigasus-kernel-v0.3.0...paigasus-kernel-v0.4.0) - 2026-12-04

### Added

- *(rs)* [**breaking**] remove the six single-field PRN accessors from the TS and JS bindings (SMA-742) ([#546](https://github.com/SMK1085/paigasus-core/pull/546))
- *(rs)* move the gateway history body into the sorted-set member to meet the p99 limit (SMA-867) ([#540](https://github.com/SMK1085/paigasus-core/pull/540))
- *(rs)* add the signed webhook detector for external finding providers (SMA-856) ([#538](https://github.com/SMK1085/paigasus-core/pull/538))
- *(rs)* evaluate tool-policy history conditions in the gateway (SMA-753) ([#536](https://github.com/SMK1085/paigasus-core/pull/536))
- *(rs)* add tool-call detector findings with severity and the built-in detectors (SMA-855) ([#534](https://github.com/SMK1085/paigasus-core/pull/534))
- *(rs)* add the gateway session history store and session linking (SMA-753, part 1 of 2) ([#527](https://github.com/SMK1085/paigasus-core/pull/527))

## [0.3.0](https://github.com/SMK1085/paigasus-core/compare/paigasus-kernel-v0.2.1...paigasus-kernel-v0.3.0) - 2026-11-20

### Added

- *(rs)* add the gateway tool decision log (SMA-755) ([#509](https://github.com/SMK1085/paigasus-core/pull/509))
- *(rs)* add Cedar InvokeTool decisions to the gateway (SMA-752) ([#475](https://github.com/SMK1085/paigasus-core/pull/475))

## [0.2.1](https://github.com/SMK1085/paigasus-core/compare/paigasus-kernel-v0.2.0...paigasus-kernel-v0.2.1) - 2026-11-14

### Fixed

- *(rs)* ship the SMA-767 macOS fix in kernel 0.2.1 and replace the A14 parser with a python-env wrapper ([#463](https://github.com/SMK1085/paigasus-core/pull/463))

## [0.2.0](https://github.com/SMK1085/paigasus-core/compare/paigasus-kernel-v0.1.1...paigasus-kernel-v0.2.0) - 2026-10-02

### Added

- *(ts)* read a PRN with one prnParse kernel call (SMA-673) ([#360](https://github.com/SMK1085/paigasus-core/pull/360))

## [0.1.1](https://github.com/SMK1085/paigasus-core/compare/paigasus-kernel-v0.1.0...paigasus-kernel-v0.1.1) - 2026-09-27

### Fixed

- *(ci)* stamp the publish = false kernel bindings, and record the release-plz version_group causes (SMA-685) ([#309](https://github.com/SMK1085/paigasus-core/pull/309))

## [0.1.0](https://github.com/SMK1085/paigasus-core/compare/paigasus-kernel-v0.1.0-alpha.1...paigasus-kernel-v0.1.0) - 2026-08-29

### Added

- *(rs)* kernel-family 0.1.0 floor + repo:version-lockstep gate + release-PR job ([#157](https://github.com/SMK1085/paigasus-core/pull/157))
- *(rs)* make paigasus-kernel publishable on crates.io (SMA-376) ([#128](https://github.com/SMK1085/paigasus-core/pull/128))
- *(rs)* PRN primitive + UUIDv7 minting bound to Py/Node/WASM (SMA-448) ([#66](https://github.com/SMK1085/paigasus-core/pull/66))
- *(rs)* cross-binding behavioral parity harness (SMA-433) ([#52](https://github.com/SMK1085/paigasus-core/pull/52))
- *(rs)* wire kernel→bindings affected-graph cascade + add CI regression guard (SMA-409) ([#43](https://github.com/SMK1085/paigasus-core/pull/43))

### Fixed

- *(repo)* make the downstream cascade real in moon ci (SMA-528) ([#145](https://github.com/SMK1085/paigasus-core/pull/145))
- *(rs)* avoid Windows-reserved 'prn' filename in kernel + ts tests (SMA-448) ([#67](https://github.com/SMK1085/paigasus-core/pull/67))

### Other

- *(repo)* set explicit Moon layer across projects and scaffold templates (SMA-381)
- *(rs)* suffix Rust Moon project ids with -rs (SMA-380)
- *(rs)* bootstrap Cargo workspace with libs/bindings/services layout (SMA-357)
