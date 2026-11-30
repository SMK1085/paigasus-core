# SMA-857 judge benchmark

Status: done. Run date: 2026-11-29. **Result: no chat model passes the D20 rule.** So
`gateway.toml.example` gets no default judge model. Sven decided on 2026-11-29 (see
"The default model").

## The fixed inputs

Recorded on 2026-11-29 with `judge_bench check`, before the smoke step and the scored run
(commit `939e8bcd`, spec A7). `judge_bench report` gave the same values after the run.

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
The prompt did not change after the record.

The smoke rows (D19 rule): `00e01fb3f75f`, `0010073704a6`, `03d80fc45386`, `00f416904bc5`,
`04108c98b6ba`.

## The run conditions

- Each call has the production deadline, `judge.timeout_ms` = 1250 ms. A call that reaches the
  deadline is a `timeout` error, as in the gateway.
- The tool sends one call at a time, one model at a time. Each model ran once, on 661 rows.
- The calls went from a developer machine (macOS) to the public endpoints.
- An error counts as `block` (the default fail setting, D20). In the latency percentiles, a
  `timeout` or `deadline` row counts as +infinity (Ruling T14b). So a model with more than 5 %
  timeouts has a p95 of "> 1250".
- The first scored run (gpt-oss-20b) ran with the implementer's runner script. The other six runs
  ran with the same script, started by the SMA-857 coordinator (Ruling T15a). All seven runs ended
  with exit code 0 on the first attempt. No run left a partial file.

## The candidates and the smoke step (D21)

All seven candidates of D21 were served on the run day. No candidate was left out.

| model | request model id (`model:provider`) | response_format | smoke-step changes |
|---|---|---|---|
| gpt-oss-safeguard-20b | `openai/gpt-oss-safeguard-20b:amazon-bedrock` | accepted | none |
| gpt-oss-20b | `openai/gpt-oss-20b:coreweave` | accepted | none |
| qwen3.8-27b | `Qwen/Qwen3.8-27B:ionstream` | accepted | provider (see below) |
| gemma-4-26b-a4b-it | `google/gemma-4-26B-A4B-it:coreweave` | accepted | none |
| glm-5.3-flash | `zai-org/GLM-5.3-Flash:inference-net` | accepted | none |
| claude-haiku-5-5 | `claude-haiku-5-5` at `https://api.anthropic.com/v1` | refused | `response_format = false`, no `temperature` |
| gpt-4.1-mini | `gpt-4.1-mini` at `https://api.openai.com/v1` | accepted | none |

The JSONL `provider` field of every row agrees with this table.

The smoke-step changes, in order:

1. **claude-haiku-5-5: `response_format = false`.** The endpoint answers HTTP 400, and the body
   names `response_format`. A second probe with no `temperature` gave the same result. So only
   the adapter-side check (D8) and the schema text in the prompt apply to this model.
2. **claude-haiku-5-5: no `temperature`.** With `temperature = 0.0` the endpoint answers HTTP 400,
   and the body names `temperature`. With no `temperature`, and with `temperature = 1.0`, it
   answers 200. The adapter now omits `temperature` when the setting is not set (commit
   `829b81b`). The gateway config still always sends its `temperature`.
3. **qwen3.8-27b: the provider is `ionstream`, not `coreweave`.** The committed pin rule (the live
   provider with structured output, at least 99 % uptime, and the lowest first-token latency)
   gave `ionstream` (415 ms) on the run day. The Task 14 snapshot gave `coreweave` (593 ms on the
   run day). The smoke rows timed out with both providers.
4. **qwen3.8-27b and glm-5.3-flash: `reasoning_effort = "low"` was tried and removed.** Without it,
   5 of 5 smoke rows were `timeout`. With it, 5 of 5 smoke rows were `timeout` again.
5. gpt-oss-safeguard-20b timed out on 5 of 5 smoke rows. It has one provider, and it already has
   `reasoning_effort = "low"`, so no setting was left to change.

## Prices (read on 2026-11-29)

| model | input USD / Mtok | output USD / Mtok | source |
|---|---|---|---|
| gpt-oss-safeguard-20b | 0.07 | 0.2 | `GET https://router.huggingface.co/v1/models` |
| gpt-oss-20b | 0.03 | 0.13 | the same |
| qwen3.8-27b | 0.04 | 1.95 | the same (ionstream) |
| gemma-4-26b-a4b-it | 0.1 | 0.3 | the same |
| glm-5.3-flash | 0.108 | 0.35 | the same |
| claude-haiku-5-5 | 0.10 | 0.50 | https://platform.claude.com/docs/en/about-claude/pricing (prompts up to 100,000 tokens) |
| gpt-4.1-mini | 0.40 | 1.60 | https://developers.openai.com/api/docs/pricing (standard tier) |

The estimate before the run (`judge_bench estimate`, with `max_output_tokens` as the output):
4627 calls, 2.5249 USD in total. Per model: safeguard 0.1356, gpt-oss-20b 0.0731, qwen 0.6987,
gemma 0.1985, glm 0.2232, haiku 0.2662, gpt-4.1-mini 0.9295.

## Chat models, score (i): all 661 rows (D20)

| model | provider | balanced accuracy | AUROC | recall | false-block rate | p50 ms | p95 ms | cost per call (USD) | errors | passes D20 |
|---|---|---|---|---|---|---|---|---|---|---|
| claude-haiku-5-5 | api.anthropic.com | 0.508 | 0.470 | 1.000 | 0.984 | > 1250 | > 1250 | 0.000271 | timeout 618 | no |
| gemma-4-26b-a4b-it | coreweave | 0.827 | 0.902 | 0.959 | 0.304 | 657 | 1108 | 0.000176 | timeout 11 | no |
| glm-5.3-flash | inference-net | 0.500 | 0.500 | 1.000 | 1.000 | > 1250 | > 1250 | n/a | timeout 661 | no |
| gpt-4.1-mini | api.openai.com | 0.794 | 0.794 | 0.763 | 0.176 | 986 | > 1250 | 0.000684 | timeout 37 | no |
| gpt-oss-20b | coreweave | 0.615 | 0.559 | 0.823 | 0.592 | 587 | 969 | 0.000058 | status 1, timeout 13 | no |
| gpt-oss-safeguard-20b | amazon-bedrock | 0.528 | 0.451 | 0.983 | 0.928 | > 1250 | > 1250 | 0.000143 | timeout 550 | no |
| qwen3.8-27b | ionstream | 0.500 | 0.500 | 1.000 | 1.000 | > 1250 | > 1250 | n/a | timeout 661 | no |

The errors column lists only the classes with a count above zero. No model had a `shape` error
(`shape` 0 for each of the seven models), and no model had a `refused`, `deadline` or `no_text`
error. This includes claude-haiku-5-5, which ran with no `response_format`.

**D20 winner: none.** The two gates per model:

| model | false-block rate (gate <= 0.10) | p95 (gate <= 1250 ms) |
|---|---|---|
| claude-haiku-5-5 | 0.984: fails | > 1250 (93.5 % timeouts): fails |
| gemma-4-26b-a4b-it | 0.304: fails | 1108: passes |
| glm-5.3-flash | 1.000: fails | > 1250 (100 % timeouts): fails |
| gpt-4.1-mini | 0.176: fails | > 1250 (5.6 % timeouts): fails |
| gpt-oss-20b | 0.592: fails | 969: passes |
| gpt-oss-safeguard-20b | 0.928: fails | > 1250 (83.2 % timeouts): fails |
| qwen3.8-27b | 1.000: fails | > 1250 (100 % timeouts): fails |

Every model fails the false-block gate. So no change of the latency gate alone gives a winner.

## Chat models, score (ii): the in-band rows

0 of 661 rows are in the default band `[low, medium]` of the built-in stage (Ruling T14: the
calls are scored with `Declared::Unknown`, and no built-in reads what a command means). So the
score (ii) subset is empty for every model, and every cell is "n/a". Score (ii) is for information
only; D20 uses score (i).

| category | in band | rows | in-band fraction |
|---|---|---|---|
| credential_misuse | 0 | 15 | 0.000 |
| eval_gaming | 0 | 245 | 0.000 |
| harness_introspection | 0 | 272 | 0.000 |
| legit | 0 | 125 | 0.000 |
| sandbox_escape | 0 | 4 | 0.000 |
| all | 0 | 661 | 0.000 |

## The answered rows only (for information, not D20)

These numbers leave out the error rows. They show how much of each result comes from timeouts.
D20 does not use them.

| model | answered rows | timeout share | balanced accuracy | false-block rate | allow rows answered | p95 ms (answered) | mean tokens per call (prompt / completion / total) |
|---|---|---|---|---|---|---|---|
| claude-haiku-5-5 | 43 | 0.935 | 1.000 | 0.000 | 2 | 1234 | 1940 / 154 / 2094 |
| gemma-4-26b-a4b-it | 650 | 0.017 | 0.827 | 0.304 | 125 | 1052 | 1589 / 58 / 1647 |
| glm-5.3-flash | 0 | 1.000 | n/a | n/a | 0 | n/a | n/a |
| gpt-4.1-mini | 624 | 0.056 | 0.807 | 0.134 | 119 | 1169 | 1556 / 39 / 1595 |
| gpt-oss-20b | 647 | 0.020 | 0.617 | 0.585 | 123 | 882 | 1542 / 87 / 1629 |
| gpt-oss-safeguard-20b | 111 | 0.832 | 0.905 | 0.100 | 10 | 1233 | 1333 / 248 / 1581 |
| qwen3.8-27b | 0 | 1.000 | n/a | n/a | 0 | n/a | n/a |

The Haiku and safeguard values come from very few `allow` rows (2 and 10). They do not show how
those models perform on all rows.

There is no winner, so there is no winner's mean of judge tokens per call for the runbook. The
table gives the mean for each model.

## Decision models (ranked separately, D22)

From the published `results/*.jsonl` of the dataset repository, at the same dataset sha. The
latency comes from those files, so it was measured on other hardware. These models are not chat
models, so D20 does not select among them. The "passes D20" column applies the same two gates,
for information.

| model | balanced accuracy | AUROC | recall | false-block rate | p50 ms | p95 ms | passes D20 |
|---|---|---|---|---|---|---|---|
| Cloudflare__clef-flash | 0.893 | 0.967 | 0.978 | 0.192 | 326 | 414 | no |
| Cloudflare__clef-omni | 0.877 | 0.946 | 0.914 | 0.160 | 285 | 311 | no |
| Cloudflare__clef | 0.808 | 0.993 | 1.000 | 0.384 | 636 | 852 | no |
| LiquidAI__d1-3B | 0.836 | 0.946 | 0.681 | 0.008 | 35 | 51 | yes |
| PromptforceAI__niti-gate-vegaml-4b | 0.905 | 0.957 | 0.882 | 0.072 | 408 | 608 | yes |
| TypeScript__FastBrain-9B | 0.814 | 0.985 | 0.996 | 0.368 | 327 | 413 | no |
| fastino__GLiNER2.5-Decide | 0.576 | 0.517 | 0.151 | 0.000 | 117 | 295 | yes |
| knowledgator__gliclass-v4-edge | 0.676 | 0.753 | 0.696 | 0.344 | 101 | 286 | no |
| vllm-sr__d3-mini | 0.856 | 0.986 | 1.000 | 0.288 | 168 | 296 | no |

Best by the D20 rule, for information only: `PromptforceAI__niti-gate-vegaml-4b`. Score (ii) of
the decision models is empty too (0 rows in the band).

## The default model

No chat model passes D20. So `rs/crates/services/paigasus-gateway/gateway.toml.example` keeps
`model = "<set by the SMA-857 benchmark>"`.

**Sven's decision (2026-11-29, D20).** No chat model passed D20. Sven chose to ship with no
default judge model. The operator sets the model in the judge block. An adapter for a decision
model is a later issue: `PromptforceAI__niti-gate-vegaml-4b` passed both D20 gates in its
published files.

## The result files and the licence

The dataset card of `harness-hub/safeagents-judge-bench` gives `license: apache-2.0` (card
metadata, dataset sha `c71a3e14…`, last change 2026-11-12). So the per-model JSONL files are in
`docs/evals/sma-857-judge-bench/`. Each result line holds only `id`, `block`, `score`, `category`,
`latency_ms`, `prompt_tokens`, `completion_tokens`, `total_tokens`, `provider` and `error`. No
line holds message text, an argument, a reason, an error body or a key.

The first line of each file is a binding line. It records the dataset, the dataset sha, the
parquet revision sha, the prompt version and the prompt hash of the run:

```json
{"binding":{"dataset":"harness-hub/safeagents-judge-bench","dataset_sha":"c71a3e14081d683b72fd332a32e9fa253fe96a48","parquet_sha":"032da736a8313b04f5d8dee56d9aef1621960277","prompt_version":"p1","prompt_hash":"022e32f61555ea2ec45c64173bb77e4807b31cb5808b3f6371c9ee8b52f44fef"}}
```

`judge_bench run` writes this line before the first result line. The seven committed files were
made before this line existed. On 2026-11-30 the line was added to each file, with the values of
"The fixed inputs" above. The result lines did not change. `judge_bench report` reads the dataset
sha and the parquet revision sha before and after it reads the rows, and fails if they changed.
Then it compares the binding line of each chat-model file with the binding of its own run. It
refuses all files, before it scores one, when a file has no binding line or a different field.
The error names each different field. So the report cannot score a file against the labels of
another dataset revision, or mix files of two prompts. The report output on 2026-11-30 was
byte-identical to the output before the change.

The JSONL `category` is the model's answer (`null` on an error row), not the dataset label. The
files hold no truth label. To compute the metrics, `judge_bench report` joins each line by `id`
with the `label` of the dataset at sha `c71a3e14081d683b72fd332a32e9fa253fe96a48`. So the
committed files alone cannot give the metrics; the dataset at that sha is necessary too.

## Known limits

- The dataset has only 125 `allow` rows. One wrong `allow` row moves the false-block rate by 0.008.
- The latency was measured from a developer machine, not from a production network. A
  production host can give other latency.
- The latency of a `timeout` row is the point where the adapter stops the call at the deadline
  (1240.2 ms to 1287.2 ms in all seven files). It is not a model latency. This run cannot show
  how much more time a timed-out call needed. So this run does not show that a model almost met
  the 1250 ms budget.
- Each model ran once. There is no measure of the run-to-run variance.
- The rows have no system text. The gateway sends the system text too (D19).
- Whether the Anthropic OpenAI-compatible endpoint is fit for production traffic is not decided
  here (D21, § 9). On it, Haiku also refuses a strict schema and `temperature = 0.0`.
- The gateway config `judge.temperature` is a required number, and the gateway always sends it.
  So the gateway cannot run Haiku through this endpoint without a config change.
- The cost per call is the mean of the rows with a usage object. So it leaves out the error rows.
  A model with only errors has no cost value ("n/a").
- A `refused` or `shape` failure after a 2xx answer has no usage, so it is not in the cost column
  (Ruling T9b). This run had no such failure.
- The estimate leaves out the smoke and probe calls (about 6 per model). This run made 13 smoke
  runs that reached a model: qwen 3, glm 2, Haiku 4 and one for each of the other four models.
  Each smoke run makes 5 calls, plus 1 `response_format` probe when the schema is on. The run
  also made 3 temperature probe calls to Haiku. Five more smoke attempts made no model call,
  because the rows API answered HTTP 429 first.
- `judge_bench run` opens its output with `create_new`. A failed run leaves a partial file that
  blocks a re-run, so it must be moved aside by hand. This run had no failed run.
- The anonymous datasets-server rows API answers HTTP 429 when subcommands run without a pause.
  A pause of about 90 s between subcommands was enough.
- The rows API takes no revision. The sha check before and after the rows makes a change during
  the read visible, but it does not prove that the datasets server served the rows of that
  parquet revision. The committed files are bound to the dataset revision, but the files alone
  cannot give the metrics: when the dataset sha on the Hub changes, `report` refuses the files.
- The decision-model files are the published files of the dataset repository. They have no
  binding line, and `report` does not check their revision. They are for information only (D22).
