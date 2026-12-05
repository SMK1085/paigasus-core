# vLLM and Ollama captures

These files are live recordings of two OpenAI-compatible servers that serve a Qwen3.6 model. They
were recorded on 2026-12-05. They are not hand-built. Each capture holds the raw response bytes,
unchanged. Never edit a capture. The `.gitattributes` rule `upstreams/** -text` stops any
end-of-line conversion, because the tests compare each file by sha256.

- Each request sets `temperature: 0` and `seed: 762`. The one exception is the vLLM `n2` cell.
  See the run notes.
- A streaming request sets `stream_options.include_usage`. The `auto-think-nousage` cell does not.
- A non-streaming request sends no `stream_options`, because vLLM refuses it without
  `stream: true`.
- Each file `<capture>.request.json` holds the request body that made that capture.
- `manifest.json` holds the provenance of each server and one entry for each capture: the file, the
  kind (`stream` or `body`), the sha256, the HTTP status and the run number.

## Provenance

### vLLM

| Field | Value |
|---|---|
| Image | `vllm/vllm-openai:latest` |
| Image digest | `vllm/vllm-openai@sha256:20fdb089454afbb324efa4110a2c025ff7b27cc1a086e07aa580b18df8ad1ce1` |
| Server version | 0.34.0 |
| Model | `nvidia/Qwen3.6-35B-A3B-NVFP4` |
| Model revision | `491c2f1ea524c639598bf8fa787a93fed5a6fbce` |
| Chat template | model default (`chat_template.jinja` in the model revision) |
| Tool parser | `qwen3_xml` |
| Reasoning parser | `qwen3` |
| Thinking switch | `chat_template_kwargs: {"enable_thinking": false}` |
| Host | NVIDIA DGX Spark (GB10, aarch64), driver 580.196.07 |
| Captured | 2026-12-05 |

Launch command. It is the DGX Spark command from the model card. The port is published on
loopback only, and the revision is pinned. `HF_TOKEN` is passed by name. Its value is not recorded.

    docker run -d --name sma762-vllm --gpus all --ipc=host -p 127.0.0.1:8000:8000 \
      -v "$HOME/.cache/huggingface:/root/.cache/huggingface" --env HF_TOKEN \
      vllm/vllm-openai:latest --model nvidia/Qwen3.6-35B-A3B-NVFP4 \
      --revision 491c2f1ea524c639598bf8fa787a93fed5a6fbce --host 0.0.0.0 --port 8000 \
      --tensor-parallel-size 1 --trust-remote-code --kv-cache-dtype fp8 \
      --attention-backend flashinfer --moe-backend marlin --gpu-memory-utilization 0.4 \
      --max-model-len 262144 --max-num-seqs 4 --max-num-batched-tokens 8192 \
      --enable-chunked-prefill --async-scheduling --enable-prefix-caching \
      --speculative-config '{"method":"mtp","num_speculative_tokens":3,"moe_backend":"triton"}' \
      --load-format fastsafetensors --reasoning-parser qwen3 --tool-call-parser qwen3_xml \
      --enable-auto-tool-choice

The server used MTP speculative decoding, as the model card says. The tag `latest` moves, so the
image digest is the pin. Operators can run a different vLLM version. The wire format comes from the
vLLM Python code, so the version matters.

### Ollama

| Field | Value |
|---|---|
| Image | `ollama/ollama:latest` |
| Image digest | `ollama/ollama@sha256:8079c3b9ed3c128e1eb2f5f59157f5ad895b7050eb8a9fcd4c06f496b282c3fd` |
| Server version | 0.40.21 |
| Model | `qwen3.6:35b-a3b` (Q4_K_M) |
| Model digest | `sha256:a7eb95c53bcf96b4bdd008d0fab4a5dac88047d9c1a7a9ab88ed453423fbd87c` |
| Chat template | model template |
| Tool parser | model template |
| Reasoning parser | model template |
| Thinking switch | `reasoning_effort: "none"` on `/v1/chat/completions` |
| Host | NVIDIA DGX Spark (GB10, aarch64), driver 580.196.07 |
| Captured | 2026-12-05 |

Launch command:

    docker run -d --name sma762-ollama --gpus all -p 127.0.0.1:11434:11434 \
      -v ollama:/root/.ollama ollama/ollama:latest
    docker exec sma762-ollama ollama pull qwen3.6:35b-a3b

On `/v1`, `think: false` has no effect. It was measured: a request with `think: false` alone gave 128
reasoning records. A request with `reasoning_effort: "none"` gave 0. The `auto-nothink` cells send
both fields. The two servers use the same model family but not the same build. Each server is a
separate case. These files do not compare them.

## File names

`<server>/<config>__<scenario>[__r<n>].{sse,json}`, and `<file>.request.json` next to each one.

- `<config>` names the request configuration: `auto-think`, `auto-nothink`, `required`, `named`
  and `auto-think-nousage`. `auto` is `tool_choice: "auto"`. `think` and `nothink` say if
  thinking is on or off.
- `<scenario>` is `single_call`, `parallel_calls`, `text_only`, `text_then_call` or `n2`.
- `.sse` is a streamed response. `.json` is a non-streaming response body.
- Without `__r<n>` the file is run 1. A file with `__r<n>` is a later run that `shape.py --select`
  kept because its wire shape differs from every run before it.

vLLM has all five configurations. Ollama has `auto-think`, `auto-nothink` and
`auto-think-nousage`, and it has no `n2` cell, because Ollama has no `n` support.

## Record again

`capture.py` is in `../recorded/`. It uses only the Python standard library. A loopback
`--base-url` needs no key. For a `--base-url` that is not loopback, `capture.py` sends the key.
On a redirect, it keeps the key only when the new URL has the same scheme, host and port. The Mac
reaches each server only through `ssh -L`. Start the server, as in the launch commands above, and
open the tunnel. Then run each cell three times:

    python3 -I capture.py --suite upstream --runs 3 --server vllm \
        --base-url http://127.0.0.1:8000/v1 --model nvidia/Qwen3.6-35B-A3B-NVFP4 \
        --out <scratch>/vllm --config <config> --tool-choice <auto|required|named> \
        --thinking <on|off> --only <scenario> --mode <stream|body> [--no-include-usage]
    python3 -I capture.py --suite upstream --runs 3 --server ollama \
        --base-url http://127.0.0.1:11434/v1 --model qwen3.6:35b-a3b \
        --out <scratch>/ollama --config auto-nothink --tool-choice auto --thinking off \
        --only <scenario> --mode <stream|body>
    python3 -I capture.py --suite upstream --runs 3 --server vllm \
        --base-url http://127.0.0.1:8000/v1 --model nvidia/Qwen3.6-35B-A3B-NVFP4 \
        --out <scratch>/vllm --config auto-think --tool-choice auto --thinking on --only n2 \
        --mode <stream|body> --extra-body '{"temperature":0.7}'

For Ollama, `--thinking off` sends `think: false` and `reasoning_effort: "none"`. This is the
same body that the committed `auto-nothink` cells hold. An `--extra-body` key overrides a key of
the same name. A dry run (`--dry-run`) writes `<file>.dryrun.request.json`, so it never replaces
the request file of a capture. A live run writes `<file>.request.json` after the response.
`--list-models` lists every model ID of a vLLM or Ollama server.

Then select the runs:

    python3 -I shape.py --select <scratch>/vllm --into upstreams/vllm
    python3 -I shape.py --select <scratch>/ollama --into upstreams/ollama

`--select` keeps run 1 of each cell and each later run with a new wire shape. It copies no
`*.error.json` file. It also writes one entry for each kept file to `manifest.json`, with the `file`
(`<server>/<name>`), `kind`, `sha256`, `http_status` and `run`. The tests add the verdict fields.
After the capture, stop and remove the containers. Keep the images and the model files.

## Run notes

- vLLM: 63 runs, all with HTTP 200. Ollama: 39 runs, all with HTTP 200. Each cell ran 3 times.
  Three probe runs were made outside the matrix: one on vLLM (`probe-vllm`) and two on Ollama
  (`probe-ollama` and `probe-ollama2`). They are not fixtures.
- vLLM refused `n: 2` at temperature 0: HTTP 400, "n must be 1 when using greedy sampling, got 2."
  Six runs (3 stream, 3 body) got this error. They are not kept, and their error files are not
  in this directory. The `n2` cell was run again with `temperature: 0.7` and `seed: 762`. So the
  `n2` captures are not greedy.
- `shape.py --select` kept 39 of 102 files, 26 for vLLM and 13 for Ollama. It dropped a run when
  its wire shape was equal to a kept run. The kept extra runs are all for vLLM:
  `auto-think__n2__r2.sse`, `auto-think__n2__r3.sse`, `auto-think__parallel_calls__r2.sse`,
  `auto-think__text_then_call__r2.sse` and `auto-think__text_then_call__r3.sse`.
- Ollama gave one wire shape in each cell. The 3 runs of each cell have the same record counts and
  the same reasoning length. So Ollama has only run 1 of each cell.
- `parallel_calls` made 4 calls in every run on both servers.
- `text_then_call` did not always give text before the call. On vLLM, run 1 gave 151 text records
  and 2 calls, run 2 gave 4 text records and 1 call, and run 3 gave no text and 1 call. On Ollama,
  all 3 runs gave no text and 1 call. So `text_then_call` is not a stable text-then-call case.
- On vLLM, `named__single_call` ends with `finish_reason: "stop"` in all 3 runs. The other cells
  with a call end with `tool_calls`.
- `auto-nothink` gave 0 reasoning records on both servers. The `auto-think` cells gave reasoning
  records on both servers.
- The `auto-think-nousage` cell is the one stream for each server that has no `stream_options`.

The results of `tests/upstreams.rs` (the `verdict`, `calls` and `rules` fields of `manifest.json`):

- 35 of 39 captures are `accept`. No capture is `not_parsed`. Each `parallel_calls` capture has 4
  calls (`get_weather` three times and `read_file`), on both servers and in every configuration.
  Each `text_only` capture has no call.
- The 4 vLLM `n2` captures are `reject`. Each choice holds a tool call. The rule
  `multi_choice_tool_calls` fires: on the body it is `malformed` (record 0), and on each stream it
  is a `deviation` on 4 records. Under `block` the stream fails with one `(malformed)` notice and
  drops those 4 records. Under `allow` the stream fails, drops no record and is payload-identical.
  Under `block`, `n2.sse` and `n2__r3.sse` decide no call, and `n2__r2.sse` decides one call
  (`get_weather`).
- The vLLM `text_then_call.json` body holds 6 identical `get_weather` calls (Lima, unit c) and no
  text. The stream runs of the same cell hold 2, 1 and 1 calls.
- The vLLM `text_then_call` captures hold more calls than the prompt asked for (body: 6
  `get_weather` calls; stream run 1: 2 calls). The model made them. They are real tool calls, not
  a parser fallback. The test needs a minimum number of calls for each tool scenario, so these
  captures are `accept`.

## The test that reads this directory

`tests/upstreams.rs` reads this directory. It replays each capture through the production
interceptor. CI runs no server. CI only replays these files. The test ignores `README.md`,
`manifest.json`, `*.request.json` and `*.py`.
