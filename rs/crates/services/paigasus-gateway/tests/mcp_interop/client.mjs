// SPDX-License-Identifier: Apache-2.0
// SMA-756 Task 17: a real MCP TypeScript SDK client. It connects to the gateway, lists the tools,
// calls `echo` and `secret`, and prints ONE JSON line. Arguments: the MCP URL, the API key and the
// version mode (`legacy`, the SDK default, or `auto`, which probes with the 2026-07-28 era first).
import { Client, StreamableHTTPClientTransport } from '@modelcontextprotocol/client';

const [url, key, mode] = process.argv.slice(2);
const client = new Client({ name: 'paigasus-interop-client', version: '0.0.0' }, mode === 'auto' ? { versionNegotiation: { mode: 'auto' } } : {});
const transport = new StreamableHTTPClientTransport(new URL(url), { requestInit: { headers: { authorization: `Bearer ${key}` } } });
const out = { ok: false };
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
console.log(JSON.stringify(out));
process.exit(0);
