# Vendored Public Suffix List

- Source: https://publicsuffix.org/list/public_suffix_list.dat
- Version: 2026-12-08_20-45-04_UTC
- Commit: 46320cb23b6d1c992705ca025e47ff1ec3e2e3a5
- Licence: MPL-2.0 (the header of the file carries the notice)

The file lives under `src/` so that `fileGroups.upstreams` (`src/**/*`) covers it.
A refresh must affect the tests of every crate that depends on this crate.

Refresh command, run in `rs/crates/libs/paigasus-egress-core`:

    curl -fsSL https://publicsuffix.org/list/public_suffix_list.dat -o src/psl/public_suffix_list.dat

Then update the version and commit lines above and run the tests of this crate.
