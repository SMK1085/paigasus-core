# SMA-1065 spike: AG-UI proxy

This code is throwaway code. It is not product code. Do not import it from a product.

## What the spike is

The spike runs real Helikon, Strands and LangGraph agents behind a recording AG-UI proxy.
A mock model server answers for the model. No process needs a vendor key or calls a real model.
The checks capture evidence about the behaviour of each agent. The specification is
[the spike design](../../superpowers/specs/2026-12-28-sma-1065-ag-ui-proxy-spike-design.md).
The results are in
[the findings report](../../superpowers/specs/2026-12-28-sma-1065-spike-findings.md).

## Layout

| Path | Content |
| -- | -- |
| `harness/run.py` | Process manager |
| `harness/common.py` | Agent table, ports, paths and file helpers |
| `harness/mock_model.py` | Mock model server |
| `harness/proxy.py` | Recording AG-UI proxy |
| `harness/deny_listener.py` | Refuses and records each outside call |
| `harness/stubs.py` | Stub agents |
| `harness/client.py` | Client of the proxy, and readers of the records |
| `harness/checks/` | Check scripts |
| `harness/scrub.py` | Makes the fixtures from the records, and scans them for secrets and local paths |
| `fixtures-select.txt` | The records that go into `fixtures/` |
| `fixtures/` | Verdict files, selected records and `manifest.json` of the run of 2026-12-28 |
| `agents/` | Helikon, Strands and LangGraph agents |
| `pins-*.txt` | Pinned Python packages with hashes |

## How to run

You need Python 3.11 or later, `uv` and `cargo`. Run the commands from this directory.
`SPIKE_HOME` is a scratch directory outside the repository. It holds the virtual
environments, the logs and the records.

**`all` and `collect` replace `fixtures/`, and remove most of the committed records,** because
`fixtures-select.txt` names the labels of the capture run. To keep them, run `setup`, `up`
and `check`. Then run `python3 harness/scrub.py collect --out <a directory outside the
repository>`, and then `down`.

```bash
export SPIKE_HOME="$(mktemp -d)"
python3 harness/run.py all
```

`scrub.py scan` uses the same patterns as the scrub, with a second list for paths. It is
not a fully independent check.

You can also run the steps one at a time:

| Command | Effect |
| -- | -- |
| `setup` | Makes the virtual environments and builds the Helikon agent |
| `up [--only a,b]` | Starts the processes |
| `status` | Shows the recorded processes |
| `restart <agent>` | Starts one agent again |
| `check <name>...` | Runs check scripts |
| `collect` | Collects the evidence |
| `down` | Stops the recorded processes |

Set `SPIKE_CARGO_TARGET` to use a different Cargo target directory.
Set `SPIKE_PORT_OFFSET` to add a number to each port. Two stacks can then run at the same time.

## Ports

Each server binds `127.0.0.1` only.

| Port | Process |
| -- | -- |
| 18100 | Mock model |
| 18101 | Proxy |
| 18102 | Deny listener |
| 18103, 18104 | Stubs `stub-close`, `stub-comment` |
| 18110, 18111 | `helikon`, `helikon-openai` |
| 18120, 18121, 18122 | `strands-s1`, `strands-s2`, `strands-openai` |
| 18130, 18131, 18132, 18133 | `langgraph-l1`, `langgraph-l2`, `langgraph-l3`, `langgraph-openai` |
