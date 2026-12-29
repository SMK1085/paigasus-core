// SPDX-License-Identifier: Apache-2.0
// SMA-1040: the client of the official AG-UI SDK. It runs the agent through the gateway two times on one
// thread and prints ONE JSON line. Arguments: the URL of the gateway route and the API key.
import { HttpAgent } from '@ag-ui/client';

const [url, key] = process.argv.slice(2);
const out = { ok: false, events: [] };
try {
  const agent = new HttpAgent({ url, threadId: 'client-thread', headers: { authorization: `Bearer ${key}` } });
  for (const content of ['one', 'two']) {
    agent.addMessage({ id: `user-${content}`, role: 'user', content });
    await agent.runAgent({ runId: `run-${content}` }, { onEvent: ({ event }) => void out.events.push(event) });
  }
  out.messages = agent.messages.map(({ role, content }) => ({ role, content }));
  out.ok = true;
} catch (error) {
  out.error = String(error?.stack ?? error);
}
console.log(JSON.stringify(out));
process.exit(0);
