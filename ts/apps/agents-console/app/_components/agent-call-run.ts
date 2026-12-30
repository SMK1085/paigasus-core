// SPDX-License-Identifier: Apache-2.0
//
// One call from the browser to the route of this zone (SMA-1069). CLIENT-SAFE, with no React: the
// component gives the run and gets each new state of it.
import { createAguiParser } from './agui-stream';
import { readCallFailure } from './agent-call-failure';
import { applyEvents, endOfStream, endRun, type HistoryMessage, type Run } from './agent-call-model';

/** The full path: a browser `fetch` does not add the basePath. */
export const AGENT_RUN_PATH = '/agents/api/agent-run';

/**
 * How long the page reads on after the last event of a run. The gateway gives the agent 5 s after that event
 * (`AFTER_END` in its agent_run.rs), for example to store its state. This time must stay longer, so that the
 * gateway ends the answer and not the page.
 */
export const DRAIN_MS = 7_000;
/** The gateway permits 10 open runs for each person, and it counts a run until its answer ends. */
export const MAX_DRAINS = 3;

export type AgentRunBody = { readonly org: string; readonly agent: string; readonly threadId: string; readonly runId: string; readonly messages: readonly HistoryMessage[] };

/** The calls whose run is over and whose answer is still open. The page closes them when it does not need them. */
export type Drains = { readonly add: (controller: AbortController, closed: Promise<void> | null) => void; readonly closeAll: () => void };

export function createDrains(): Drains {
  const open = new Set<AbortController>();
  return {
    add(controller, closed) {
      if (closed === null) return;
      open.add(controller);
      void closed.then(() => open.delete(controller));
      const [oldest] = open;
      if (open.size <= MAX_DRAINS || oldest === undefined) return;
      open.delete(oldest);
      oldest.abort();
    },
    closeAll() {
      for (const controller of open) controller.abort();
      open.clear();
    },
  };
}

/**
 * Sends the call and gives each new state of the run to `onChange`. The last state has an `end`. It never
 * throws. An abort of `signal` ends the run as `stopped`, and closes the request.
 *
 * It returns when the run is over, so the next message does not wait. The request can then be open for DRAIN_MS
 * at most. `closed` resolves when it is closed, and an abort closes it at once. It is
 * `null` when nothing is open.
 */
export async function runAgentCall(input: {
  readonly run: Run;
  readonly body: AgentRunBody;
  readonly signal: AbortSignal;
  readonly onChange: (run: Run) => void;
  readonly fetch?: typeof fetch;
}): Promise<{ readonly closed: Promise<void> | null }> {
  const { signal, onChange } = input;
  let run = input.run;
  const set = (next: Run): void => {
    if (next === run) return;
    run = next;
    onChange(run);
  };
  const over = { closed: null };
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
      set(endRun({ ...run, correlationId }, { kind: 'refused', failure: readCallFailure(body, correlationId, response.status) }));
      return over;
    }
    started = true;
    set({ ...run, correlationId, dropped: response.headers.get('paigasus-agent-dropped-fields') });
    const parser = createAguiParser();
    const reader = response.body.getReader();
    for (;;) {
      const { done, value } = await reader.read();
      if (done) break;
      const events = parser.push(value);
      set(applyEvents(run, events));
      if (run.end !== null) {
        // The agent ended the run. In each other case the page did, and then it needs no more of the answer.
        if (events.some((event) => event.type === 'finished' || event.type === 'failed')) return { closed: drain(reader, signal) };
        await reader.cancel();
        return over;
      }
    }
    set(endOfStream(run));
  } catch {
    if (signal.aborted) set(endRun(run, { kind: 'stopped' }));
    else if (started) set(endOfStream(run));
    else set(endRun(run, { kind: 'refused', failure: { code: 'lost', presentation: 'generic', correlationId: null } }));
  }
  return over;
}

/**
 * Reads the rest of an answer whose run is over, and drops it. A cancel at the last event would look like a
 * client that goes away, to the gateway and to the agent. An agent that holds the stream open gets the
 * cancel after a short time.
 */
async function drain(reader: ReadableStreamDefaultReader<Uint8Array>, signal: AbortSignal): Promise<void> {
  const cancel = (): void => void reader.cancel().catch(() => undefined);
  const timer = setTimeout(cancel, DRAIN_MS);
  signal.addEventListener('abort', cancel, { once: true });
  if (signal.aborted) cancel();
  try {
    while (!(await reader.read()).done);
  } catch {
    // The stream broke after its last event. The run is complete.
  } finally {
    clearTimeout(timer);
    signal.removeEventListener('abort', cancel);
  }
}
