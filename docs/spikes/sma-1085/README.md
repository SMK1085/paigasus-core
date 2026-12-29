# SMA-1085: match a call of the agent tool server with the AG-UI stream of agent A

This code is throwaway code. It is not product code. Do not import it from a product.

The report is
[the findings](../../superpowers/specs/2026-12-28-sma-1085-tool-call-stream-match-findings.md).
The test uses the harness and the pinned environments of [SMA-1065](../sma-1065/README.md). It
changes no file there. The model is a mock model. Each server binds `127.0.0.1` only.

## Layout

| Path | Content |
|---|---|
| `match.py` | The rules. The live gateway and the count use the same code. |
| `gateway.py` | The AG-UI proxy and the agent tool server in one process, with one clock |
| `mock.py` | The mock model of SMA-1065 with the scenarios of this test |
| `agents/` | Agent A on Strands, LangGraph and Helikon, and a hostile agent |
| `drive.py` | Sends the runs. One set is one record file. |
| `collect.py` | Writes the records into `fixtures/` in a shorter form |
| `count.py` | Counts the results from `fixtures/` and prints the tables of the report |
| `run_m.py` | Process manager |
| `fixtures/` | The records of the run of 2026-12-28 |

## Count again, with no process

```bash
python3 count.py
```

It needs only Python 3.11 or later.

## Run again

You need `uv` and `cargo`. `SPIKE_HOME` is a scratch directory outside the repository.

```bash
export SPIKE_HOME="$(mktemp -d)"
python3 run_m.py setup
python3 run_m.py up
python3 run_m.py drive                 # all sets. `drive "attack-strands*"` runs a part.
python3 run_m.py drive --smoke         # one run of each scenario
python3 run_m.py collect               # replaces the files in fixtures/
python3 run_m.py down
python3 count.py "$SPIKE_HOME/match-records"
```

You can run the sets of different frameworks at the same time in different shells. Do not run two
`attack` sets of one agent at the same time: the runs would share the wrong developer code.

## Records

Each line of a record file is one object. `k` gives the kind:

| `k` | Content |
|---|---|
| `run` | The start of a run: agent, scenario and mode |
| `event` | A tool call event or the end of a run, with the time at the gateway |
| `snapshot` | A state or messages snapshot that has a tool call |
| `call` | A call at the tool server. `token_run` is the run of the token. `true_run` is the run that made the call; the rules never read it. `tool_started` is the start of the tool in A. |
| `closed` | The end of the stream |

Times are milliseconds from the start of the gateway process. No record has a token.
