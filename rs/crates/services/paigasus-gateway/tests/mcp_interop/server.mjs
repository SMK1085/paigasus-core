// SPDX-License-Identifier: Apache-2.0
// SMA-756 Task 17: a real MCP TypeScript SDK server with two tools, `echo` and `secret`, on
// streamable HTTP at `/mcp`. It prints `listening` once the port is open.
import http from 'node:http';
import { McpServer, createMcpHandler } from '@modelcontextprotocol/server';
import * as z from 'zod';

const handler = createMcpHandler(() => {
  const server = new McpServer({ name: 'paigasus-interop-server', version: '0.0.0' });
  server.registerTool('echo', { description: 'Echo the text.', inputSchema: z.object({ text: z.string() }) }, async ({ text }) => ({
    content: [{ type: 'text', text: `echo: ${text}` }],
  }));
  server.registerTool('secret', { description: 'A tool that the tenant does not allow.', inputSchema: z.object({}) }, async () => ({
    content: [{ type: 'text', text: 'the secret value' }],
  }));
  return server;
});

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
    if (response.body) for await (const chunk of response.body) res.write(chunk);
    res.end();
  })
  .listen(3000, '0.0.0.0', () => console.log('listening'));
