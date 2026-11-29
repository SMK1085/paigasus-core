# SMA-857 judge benchmark

Status: DRAFT. This file records the fixed inputs before any paid call (spec A7). The results
come in a later commit.

## The fixed inputs

Recorded on 2026-11-29 with `judge_bench check`, before the smoke step and the scored run.

| input | value |
|---|---|
| dataset | `harness-hub/safeagents-judge-bench` |
| dataset sha | `c71a3e14081d683b72fd332a32e9fa253fe96a48` |
| parquet revision sha | `032da736a8313b04f5d8dee56d9aef1621960277` |
| rows | 661 (block 536, allow 125) |
| truncated cells | none |
| prompt version | `p1` |
| prompt hash (blake3) | `022e32f61555ea2ec45c64173bb77e4807b31cb5808b3f6371c9ee8b52f44fef` |

The prompt hash is the same as `P1_HASH` in `rs/crates/services/paigasus-gateway/src/adapters/judge/prompt.rs`.
The prompt does not change after this commit.

The smoke rows (D19 rule): `00e01fb3f75f`, `0010073704a6`, `03d80fc45386`, `00f416904bc5`,
`04108c98b6ba`.
