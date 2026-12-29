// SPDX-License-Identifier: Apache-2.0
// SMA-1040: an agent with the official AG-UI SDK. It checks the run input with the schema of the SDK and
// writes each event with the encoder of the SDK. The answer text shows the version and
// the thread id that the agent got.
import { createServer } from 'node:http';
import { EventType } from '@ag-ui/core';
import { RunAgentInputSchema } from '@ag-ui/core/schemas';
import { EventEncoder } from '@ag-ui/encoder';

createServer(async (request, response) => {
  const chunks = [];
  for await (const chunk of request) chunks.push(chunk);
  const parsed = RunAgentInputSchema.safeParse(JSON.parse(Buffer.concat(chunks).toString('utf8')));
  if (!parsed.success) {
    response.writeHead(422, { 'content-type': 'application/json' }).end(JSON.stringify(parsed.error));
    return;
  }
  const { threadId, runId, messages, protocolVersion } = parsed.data;
  const encoder = new EventEncoder({ accept: request.headers.accept });
  response.writeHead(200, { 'content-type': encoder.getContentType() });
  const send = (event) => response.write(encoder.encodeSSE(event));
  const messageId = `answer-${runId}`;
  send({ type: EventType.RUN_STARTED, threadId, runId });
  send({ type: EventType.TEXT_MESSAGE_START, messageId, role: 'assistant' });
  send({ type: EventType.TEXT_MESSAGE_CONTENT, messageId, delta: `echo: ${messages.at(-1).content}` });
  send({ type: EventType.TEXT_MESSAGE_CONTENT, messageId, delta: ` version: ${protocolVersion} thread: ${threadId}` });
  send({ type: EventType.TEXT_MESSAGE_END, messageId });
  send({ type: EventType.RAW, event: { private: 'canary-raw' } });
  send({ type: EventType.RUN_FINISHED, threadId, runId });
  response.end();
}).listen(3000, '0.0.0.0', () => console.log('listening'));
