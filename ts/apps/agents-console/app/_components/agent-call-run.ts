// SPDX-License-Identifier: Apache-2.0
//
// One call from the browser to the route of this zone (SMA-1069). CLIENT-SAFE, with no React: the
// component gives the run and gets each new state of it.
import { createAguiParser } from './agui-stream';
import { readCallFailure } from './agent-call-failure';
import { applyEvents, endOfStream, endRun, type HistoryMessage, type Run } from './agent-call-model';

/** The full path: a browser `fetch` does not add the basePath. */
export const AGENT_RUN_PATH = '/agents/api/agent-run';

/** How long the page reads on after the last event of a run. */
export const DRAIN_MS = 2_000;

export type AgentRunBody = { readonly org: string; readonly agent: string; readonly threadId: string; readonly runId: string; readonly messages: readonly HistoryMessage[] };

/**
 * Sends the call and gives each new state of the run to `onChange`. The last state has an `end`. It never
 * throws. An abort of `signal` ends the run as `stopped`, and closes the request.
 */
export async function runAgentCall(input: {
  readonly run: Run;
  readonly body: AgentRunBody;
  readonly signal: AbortSignal;
  readonly onChange: (run: Run) => void;
  readonly fetch?: typeof fetch;
}): Promise<void> {
  const { signal, onChange } = input;
  let run = input.run;
  const set = (next: Run): void => {
    if (next === run) return;
    run = next;
    onChange(run);
  };
  let started = false;
  try {
    const response = await (input.fetch ?? fetch)(AGENT_RUN_PATH, {
      method: 'POST',
      headers: { 'content-type': 'application/json' },
      body: JSON.stringify(input.body),
      signal,
    });
    const correlationId = response.headers.get('paigasus-correlation-id');
    if (!response.ok || response.body === null) {
      const body: unknown = await response.json().catch(() => null);
      signal.throwIfAborted();
      set(endRun({ ...run, correlationId }, { kind: 'refused', failure: readCallFailure(body, correlationId) }));
      return;
    }
    started = true;
    set({ ...run, correlationId, dropped: response.headers.get('paigasus-agent-dropped-fields') });
    const parser = createAguiParser();
    const reader = response.body.getReader();
    for (;;) {
      const { done, value } = await reader.read();
      if (done) break;
      set(applyEvents(run, parser.push(value)));
      if (run.end !== null) {
        // Not awaited: the person can send the next message at once.
        if (run.end.kind === 'done' || run.end.kind === 'interrupted' || run.end.kind === 'failed') void drain(reader);
        else await reader.cancel();
        return;
      }
    }
    set(endOfStream(run));
  } catch {
    // A Stop after an interrupt: the agent still waits, so the conversation stays blocked.
    if (signal.aborted) set(endRun(run, run.interrupt ? { kind: 'interrupted' } : { kind: 'stopped' }));
    else if (started) set(endOfStream(run));
    else set(endRun(run, { kind: 'refused', failure: { code: 'lost', presentation: 'generic', correlationId: null } }));
  }
}

/**
 * Reads the rest of an answer whose run is over, and drops it. A cancel at the last event would look like a
 * client that goes away, to the gateway and to the agent. An agent that holds the stream open gets the
 * cancel after a short time.
 */
async function drain(reader: ReadableStreamDefaultReader<Uint8Array>): Promise<void> {
  const timer = setTimeout(() => void reader.cancel().catch(() => undefined), DRAIN_MS);
  try {
    while (!(await reader.read()).done);
  } catch {
    // The stream broke after its last event. The run is complete.
  } finally {
    clearTimeout(timer);
  }
}
