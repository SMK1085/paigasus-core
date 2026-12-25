// SPDX-License-Identifier: Apache-2.0
// SMA-756 Task 17: a real MCP TypeScript SDK server with two tools, `echo` and `secret`, on
// streamable HTTP at `/mcp`. It prints `listening` once the port is open. Argument: `dual`
// (`createMcpHandler`, both eras) or `legacy` (the legacy streamable HTTP transport with sessions,
// no 2026-07-28 era).
import { randomUUID } from 'node:crypto';
import http from 'node:http';
import { McpServer, WebStandardStreamableHTTPServerTransport, createMcpHandler } from '@modelcontextprotocol/server';
import * as z from 'zod';

const buildServer = () => {
  const server = new McpServer({ name: 'paigasus-interop-server', version: '0.0.0' });
  server.registerTool('echo', { description: 'Echo the text.', inputSchema: z.object({ text: z.string() }) }, async ({ text }) => ({
    content: [{ type: 'text', text: `echo: ${text}` }],
  }));
  server.registerTool('secret', { description: 'A tool that the tenant does not allow.', inputSchema: z.object({}) }, async () => ({
    content: [{ type: 'text', text: 'the secret value' }],
  }));
  return server;
};

// One transport and one server for each session. A request without a known session gets a new
// transport, and the SDK refuses it unless it is `initialize`.
const legacyHandler = () => {
  const sessions = new Map();
  return {
    async fetch(request) {
      let transport = sessions.get(request.headers.get('mcp-session-id'));
      if (!transport) {
        transport = new WebStandardStreamableHTTPServerTransport({
          sessionIdGenerator: () => randomUUID(),
          onsessioninitialized: (id) => sessions.set(id, transport),
          onsessionclosed: (id) => sessions.delete(id),
        });
        await buildServer().connect(transport);
      }
      return transport.handleRequest(request);
    },
  };
};

const kind = process.argv[2];
if (kind !== 'dual' && kind !== 'legacy') throw new Error(`unknown server kind: ${kind}`);
const handler = kind === 'dual' ? createMcpHandler(buildServer) : legacyHandler();

http
  .createServer(async (req, res) => {
    const chunks = [];
    for await (const chunk of req) chunks.push(chunk);
    const hasBody = req.method !== 'GET' && req.method !== 'HEAD';
    const request = new Request(`http://${req.headers.host}${req.url}`, {
      method: req.method,
      headers: req.headers,
      body: hasBody ? Buffer.concat(chunks) : undefined,
    });
    const response = await handler.fetch(request);
    res.writeHead(response.status, Object.fromEntries(response.headers));
    // A legacy GET stream can stay open with no data. Send the headers now.
    res.flushHeaders();
    if (response.body) for await (const chunk of response.body) res.write(chunk);
    res.end();
  })
  .listen(3000, '0.0.0.0', () => console.log('listening'));
