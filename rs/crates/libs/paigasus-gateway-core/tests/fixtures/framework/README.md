# Framework classifier fixtures (SMA-1051)

Each file holds the signals for one rule of `src/framework/rules.rs`.

| Directory | Content |
| -- | -- |
| `captured/` | Signals copied from the run of the SMA-1065 spike of 2026-12-28 (`docs/spikes/sma-1065/fixtures/`). Each file names its source records and the framework versions. |
| `synthetic/` | **Hand-written. Nobody captured these values.** Each file names the source of the value. |
| `near/` | **Hand-written** near misses. No rule named by the file may match. |

A rule has one file in `captured/` or `synthetic/`, and one file in `near/`. A large body is
reduced to the parts that a rule reads.
