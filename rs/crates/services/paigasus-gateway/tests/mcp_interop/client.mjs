// SPDX-License-Identifier: Apache-2.0
// SMA-756 Task 17: a real MCP TypeScript SDK client. It connects to the gateway, lists the tools,
// calls `echo` and `secret`, and prints ONE JSON line. Arguments: the MCP URL, the API key and the
// version mode (`legacy`, the SDK default; `auto`, which probes with the 2026-07-28 era first; or
// `pin`, which uses 2026-07-28 only and has no fallback).
import { Client, StreamableHTTPClientTransport } from '@modelcontextprotocol/client';

const [url, key, mode] = process.argv.slice(2);
const negotiation = { legacy: undefined, auto: 'auto', pin: { pin: '2026-07-28' } };
if (!Object.hasOwn(negotiation, mode)) throw new Error(`unknown version mode: ${mode}`);
const options = negotiation[mode] ? { versionNegotiation: { mode: negotiation[mode] } } : {};
const client = new Client({ name: 'paigasus-interop-client', version: '0.0.0' }, options);
// Every HTTP exchange of the SDK: the HTTP method, the JSON-RPC method of a JSON body, the
// `mcp-protocol-version` request header and the response status (and, if JSON, its error and
// whether the body has a top-level `jsonrpc` key).
const exchanges = [];
const recordingFetch = async (input, init) => {
  const headers = new Headers(init?.headers ?? (input instanceof Request ? input.headers : undefined));
  let rpc = null;
  try {
    rpc = JSON.parse(typeof init?.body === 'string' ? init.body : '').method ?? null;
  } catch {}
  const response = await fetch(input, init);
  const entry = { http: init?.method ?? 'GET', rpc, version: headers.get('mcp-protocol-version'), status: response.status };
  // Read the body only when it is JSON. An SSE body can stay open, and a read would block.
  if ((response.headers.get('content-type') ?? '').includes('application/json')) {
    try {
      const body = await response.clone().json();
      entry.error = body?.error ?? null;
      entry.jsonrpc = body !== null && typeof body === 'object' && Object.hasOwn(body, 'jsonrpc');
    } catch {}
  }
  exchanges.push(entry);
  return response;
};
const transport = new StreamableHTTPClientTransport(new URL(url), { fetch: recordingFetch, requestInit: { headers: { authorization: `Bearer ${key}` } } });
const out = { ok: false, exchanges };
try {
  await client.connect(transport);
  out.protocolVersion = client.getNegotiatedProtocolVersion?.() ?? transport.protocolVersion ?? null;
  out.tools = (await client.listTools()).tools.map((t) => t.name);
  out.calls = {};
  for (const [name, args] of [['echo', { text: 'hi' }], ['secret', {}]]) {
    try {
      const r = await client.callTool({ name, arguments: args });
      out.calls[name] = { isError: r.isError === true, text: r.content?.[0]?.text ?? null };
    } catch (e) {
      out.calls[name] = { thrown: String(e?.message ?? e) };
    }
  }
  out.ok = true;
  await client.close();
} catch (e) {
  out.error = String(e?.stack ?? e);
}
// Exit only after the line is written: a pipe write is asynchronous, and an open SDK handle can
// keep Node alive, so the exit waits for the write callback.
process.stdout.write(`${JSON.stringify(out)}\n`, () => process.exit(0));
