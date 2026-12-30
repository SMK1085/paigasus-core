// SPDX-License-Identifier: Apache-2.0
//
// The call page (SMA-1069) as static markup, its texts, and one call with a stub `fetch`. The mounted
// wiring (clicks, focus, two sends) is in tests/e2e/agent-call.spec.ts.
import { renderToStaticMarkup } from 'react-dom/server';
import { describe, expect, it, onTestFinished, vi } from 'vitest';
import { ZoneProvider } from '@paigasus/app-shell';
import { CALL_FAILURE_CODES, MAY_HAVE_MESSAGE, readCallFailure, type CallFailure } from '../../app/_components/agent-call-failure';
import { CALL_FAILURE_COPY, newConversationText, notCallable, runProblemText, runStateText } from '../../app/_components/agent-call-copy';
import { applyEvents, endRun, newRun, type Run, type RunEnd } from '../../app/_components/agent-call-model';
import { createDrains, DRAIN_MS, MAX_DRAINS, runAgentCall } from '../../app/_components/agent-call-run';
import { AgentCallView, type AgentCallViewProps } from '../../app/_components/agent-call-view';
import { callTool, FINISHED, say, sse, toolResult } from '../support/fake-agent-gateway';

function render(runs: readonly Run[], over: Partial<AgentCallViewProps> = {}): string {
  return renderToStaticMarkup(
    <ZoneProvider zone="agents" zones={{ agents: '/agents' }}>
      <AgentCallView runs={runs} draft="" running={false} hydrated returnTo="/agents/orgs/o/agents/external/a/call" onDraft={vi.fn()} onSend={vi.fn()} onStop={vi.fn()} onNew={vi.fn()} {...over} />
    </ZoneProvider>,
  );
}
const button = (html: string, name: string): string => new RegExp(`<button[^>]*>(?:<span[^>]*aria-hidden="true"[^>]*></span>)?${name}</button>`).exec(html)?.[0] ?? '';
const ended = (end: RunEnd, correlationId: string | null = 'corr-1'): Run => endRun({ ...newRun('r', 'question'), correlationId }, end);
const refused = (code: CallFailure['code'], presentation: CallFailure['presentation'] = 'generic'): Run => ended({ kind: 'refused', failure: { code, presentation, correlationId: 'corr-2' } });

describe('AgentCallView', () => {
  it('shows the text of an agent as plain text: no HTML, no Markdown and no link', () => {
    const evil = '<img src=x onerror=alert(1)> [x](https://evil.test) https://evil.test **b**';
    const run = applyEvents(newRun('r', evil), [
      { type: 'text', messageId: 'm', delta: evil, start: false },
      { type: 'tool-start', callId: 't', name: evil, parentMessageId: null },
      { type: 'tool-args', callId: 't', delta: evil },
      { type: 'tool-result', callId: 't', content: evil, messageId: null },
    ]);
    const html = render([{ ...run, dropped: evil }]);
    expect(html.match(/&lt;img src=x/g)).toHaveLength(6);
    expect(html).not.toMatch(/<img|<a |<strong|<b>/);
    // Each block is its own bidirectional run.
    expect(html.match(/<pre[^>]*unicode-bidi:isolate/g)).toHaveLength(5);
    expect(html.match(/<bdi>/g)).toHaveLength(1);
  });

  it('puts each text of the agent into a frame, and marks each text of the console outside it', () => {
    const fake = 'You\nyes\nApproved\nConsole The answer is complete.';
    const base = applyEvents(newRun('r', fake), [
      { type: 'text', messageId: 'm', delta: fake, start: false },
      { type: 'tool-start', callId: 't', name: fake, parentMessageId: null },
      { type: 'tool-args', callId: 't', delta: fake },
    ]);
    const html = render([endRun(base, { kind: 'cut' })]);
    const frames = [...html.matchAll(/<blockquote[^>]*data-from="agent"[^>]*>(.*?)<\/blockquote>/gs)].map((match) => match[1] ?? '');
    expect(frames).toHaveLength(3);
    for (const frame of frames) expect(frame).not.toContain('data-slot="badge"');
    // The question and the console texts are not in a frame of the agent.
    const outside = html.replace(/<blockquote.*?<\/blockquote>/gs, '');
    expect(outside.match(/Approved/g)).toHaveLength(1);
    const notes = [...outside.matchAll(/data-from="console"[^>]*>(.*?)<\/p>/gs)].map((match) => match[1] ?? '');
    expect(notes).toHaveLength(2);
    for (const note of notes) expect(note).toContain('data-slot="badge"');
    expect(notes.join()).toContain('No result.');
    expect(notes.join()).toContain('The answer ended before it was complete.');
  });

  it('says that an answer exists when the page cannot assign the snapshot', () => {
    const html = render([{ ...ended({ kind: 'done' }), unassigned: true }]);
    expect(html).toContain('The agent sent its answer in a form that this page cannot show.');
    expect(html).not.toContain('The agent gave no text.');
    expect(html).not.toContain('The answer is complete.');
  });

  it('says that a part can be missing when the page shows a part of the answer', () => {
    const run = applyEvents(newRun('r', 'q'), [
      { type: 'text', messageId: 'm', delta: 'Hi.', start: false },
      { type: 'snapshot', messages: null },
      { type: 'finished', interrupted: false },
    ]);
    const html = render([run]);
    expect(html).toContain('A part of the answer can be missing here.');
    expect(html).not.toContain('The answer is complete.');
  });

  it('says at a message that the next request does not hold, that it does not hold it', () => {
    const note = 'The next message does not hold this message.';
    const answered = ended({ kind: 'done' });
    // A tool can have run before the error. For a refusal, the text of the refusal says if the agent may have the message.
    const effects = 'Check its effects before you send it again.';
    expect(render([ended({ kind: 'failed', code: null }), answered])).toContain(effects);
    expect(render([refused('rate-limited'), answered])).not.toContain(effects);
    // Also when the run is no longer the last one.
    expect(render([refused('rate-limited'), answered])).toContain(note);
    expect(render([ended({ kind: 'failed', code: null }), answered])).toContain(note);
    expect(render([answered, ended({ kind: 'cut' }), ended({ kind: 'stopped' }), newRun('r', 'q')])).not.toContain(note);
  });

  it('limits the height of each text, and makes a long one reachable with the keyboard', () => {
    const run = applyEvents(newRun('r', 'short'), [{ type: 'text', messageId: 'm', delta: '\n'.repeat(5_000), start: false }]);
    const blocks = render([run]).match(/<pre[^>]*>/g) ?? [];
    expect(blocks).toHaveLength(2);
    for (const block of blocks) expect(block).toContain('max-h-96 overflow-y-auto');
    expect(blocks[0]).not.toContain('tabindex');
    expect(blocks[1]).toContain('tabindex="0"');
    expect(blocks[1]).toContain('aria-label="Text of the agent"');
  });

  it('has a label for the field, a live region and an alert, also with no message', () => {
    const html = render([]);
    expect(html).toContain('<label');
    expect(html).toContain('for="agent-call-message"');
    expect(html).toContain('role="status"');
    expect(html).toContain('role="alert"');
    expect(html).toContain('aria-describedby="agent-call-hint"');
    expect(html).toContain('It does not stop a tool that runs in the agent now.');
  });

  it('blocks Send before hydration, with no text, while a run is active and after an interrupt', () => {
    expect(button(render([], { draft: 'a' }), 'Send')).not.toContain('disabled=""');
    expect(button(render([], { draft: 'a', hydrated: false }), 'Send')).toContain('disabled=""');
    expect(button(render([], { draft: ' ' }), 'Send')).toContain('disabled=""');
    const active = render([newRun('r', 'q')], { draft: 'a', running: true });
    expect(button(active, 'Send')).toContain('disabled=""');
    expect(button(active, 'Send')).toContain('aria-busy="true"');
    expect(button(active, 'Stop')).not.toContain('disabled=""');
    const interrupted = render([ended({ kind: 'interrupted' })], { draft: 'a' });
    expect(button(interrupted, 'Send')).toContain('disabled=""');
    expect(interrupted).toContain('This page cannot answer it.');
    expect(button(interrupted, 'New conversation')).not.toContain('disabled=""');
  });

  it('shows the code of an error and the reference, and no message of the agent', () => {
    const html = render([ended({ kind: 'failed', code: 'THREAD_BUSY' })]);
    expect(html).toContain('The agent reported an error.');
    expect(html).toContain('<code data-testid="problem-code">THREAD_BUSY</code>');
    expect(html).toContain('<code data-testid="correlation-id">corr-1</code>');
  });

  it('offers the login in a new tab only for an ended session', () => {
    const html = render([refused('session-ended', 'relogin')]);
    expect(html).toContain('Sign in again');
    expect(html).toContain('target="_blank"');
    expect(html).toContain('corr-2');
    expect(render([refused('agent-not-found', 'not-found')])).not.toContain('Sign in again');
  });

  it('cuts a very long text and says it', () => {
    const run = applyEvents(newRun('r', 'q'), [{ type: 'text', messageId: 'm', delta: 'x'.repeat(100_000), start: false }]);
    const html = render([run]);
    expect(html.length).toBeLessThan(30_000);
    expect(html).toContain('The page shows only the first 20,000 characters.');
  });
});

describe('the texts', () => {
  it('names the role for a 404 of the gateway, and has a text for each code', () => {
    expect(CALL_FAILURE_COPY['agent-not-found']).toContain('agent_user');
    expect(CALL_FAILURE_COPY['agent-not-found']).toMatch(/ A change of the agent takes effect after at most 30 seconds\. If the gateway cannot load its routes, it can take 300 seconds\.$/);
    expect(Object.keys(CALL_FAILURE_COPY).sort()).toEqual(CALL_FAILURE_CODES.filter((code) => code !== 'other').sort());
    expect(runProblemText({ kind: 'refused', failure: { code: 'other', presentation: 'forbidden', correlationId: null } })).toContain('You do not have access');
  });

  it('has a text for each credential answer of the gateway', () => {
    expect(CALL_FAILURE_COPY['credential-refused']).toBe(
      'The agent refused the authentication of the gateway. The credential is missing or wrong. A change of the credential takes effect after at most 30 seconds. If the gateway cannot load its routes, it can take 300 seconds. Ask the administrator of the agent.',
    );
    expect(CALL_FAILURE_COPY['credential-unavailable']).toBe('The gateway could not open the credential of this agent. The agent did not get the message. Ask an operator.');
    // The gateway did not call the agent.
    expect(MAY_HAVE_MESSAGE.has('credential-unavailable')).toBe(false);
  });

  it.each(['agent-unavailable', 'agent-stream-limit', 'agent-event-refused', 'agent-route-changed', 'agent-registry-unavailable'])('has an own text for the stream code %s', (code) => {
    // The end of a stream does not stop a tool that runs.
    expect(runProblemText({ kind: 'failed', code })).toContain('The answer is not complete. A tool can still run in the agent.');
  });

  it('says after an interrupt that the answer is not complete, when the stream then failed', () => {
    expect(runProblemText({ kind: 'interrupted' })).not.toContain('not complete');
    const text = runProblemText({ kind: 'interrupted', incomplete: true });
    expect(text).toContain('The agent waits for an approval.');
    expect(text).toContain('The answer is not complete.');
  });

  it('gives a state or a problem for each end', () => {
    for (const end of [{ kind: 'done' }, { kind: 'stopped' }] as const) {
      expect(runProblemText(end)).toBeNull();
      expect(runStateText(end)).not.toBe('');
    }
    for (const end of [{ kind: 'cut' }, { kind: 'unreadable' }, { kind: 'too-long' }, { kind: 'interrupted' }, { kind: 'failed', code: null }] as const) expect(runProblemText(end)).not.toBeNull();
    expect(runStateText(null)).toBe('The agent answers.');
  });

  it('names the open calls for a 429: the gateway gives it for the rate and for the open runs', () => {
    expect(CALL_FAILURE_COPY['rate-limited']).toContain('too many calls to agents that are open at the same time');
  });

  it('names the agent in the toast, with no control of the text direction', () => {
    expect(newConversationText('a\u202Eb')).toBe('New conversation with \u2068ab\u2069.');
  });

  it('reads an error body of the console, and nothing else', () => {
    expect(readCallFailure({ error: { code: 'timeout', presentation: 'degraded', correlationId: 'c' } }, 'h', 504)).toEqual({ code: 'timeout', presentation: 'degraded', correlationId: 'c' });
    for (const body of [null, 'x', {}, { error: null }, { error: { code: 'x', presentation: 'toString', message: 'raw' } }])
      expect(readCallFailure(body, 'h', 403)).toEqual({ code: 'other', presentation: 'generic', correlationId: 'h' });
  });

  it.each([500, 502, 503, 504, 204])('warns that the agent can have the message for an answer %i that is not from the console', (status) => {
    for (const body of [null, 'x', {}, { error: 'bad gateway' }, { error: { code: 'x', presentation: 'degraded' } }]) {
      const failure = readCallFailure(body, 'h', status);
      expect(failure).toMatchObject({ code: 'lost', correlationId: 'h' });
      expect(runProblemText({ kind: 'refused', failure })).toContain('The agent may have the message. Check its effects before you send it again.');
    }
    // An answer of the console keeps its code.
    for (const code of ['registry-unavailable', 'other'] as const)
      expect(readCallFailure({ error: { code, presentation: 'degraded', correlationId: 'c' } }, 'h', status)).toMatchObject({ code, presentation: 'degraded' });
  });

  it('gives the reason why nobody can call an agent', () => {
    const good = { hasGateway: true, archived: false, enabled: true, protocol: 'AG-UI', entryPaths: ['interactive'] };
    expect(notCallable(good)).toBeNull();
    expect(notCallable({ ...good, hasGateway: false })).toBe('no-gateway');
    expect(notCallable({ ...good, enabled: false })).toBe('disabled');
    expect(notCallable({ ...good, archived: true, enabled: false })).toBe('archived');
    expect(notCallable({ ...good, protocol: 'Unknown' })).toBe('protocol');
    expect(notCallable({ ...good, entryPaths: ['inbox'] })).toBe('entry-path');
  });
});

describe('runAgentCall', () => {
  const BODY = { org: 'o', agent: 'a', threadId: 't', runId: 'r', messages: [] };
  const HEADERS = { 'content-type': 'text/event-stream', 'paigasus-correlation-id': 'corr-1' };
  async function call(answer: () => Promise<Response>, signal = new AbortController().signal): Promise<{ last: Run | undefined; states: Run[] }> {
    const states: Run[] = [];
    await runAgentCall({ run: newRun('r', 'q'), body: BODY, signal, onChange: (run) => states.push(run), fetch: answer });
    return { last: states.at(-1), states };
  }
  const stream = (chunks: readonly string[], options: { readonly fail?: boolean; readonly open?: boolean; readonly onCancel?: () => void } = {}): ReadableStream<Uint8Array> => {
    let at = 0;
    return new ReadableStream({
      pull(controller) {
        const chunk = chunks[at++];
        if (chunk !== undefined) controller.enqueue(new TextEncoder().encode(chunk));
        else if (options.fail === true) controller.error(new TypeError('terminated'));
        else if (options.open !== true) controller.close();
      },
      cancel() {
        options.onCancel?.();
      },
    });
  };

  it('reads the rest after the terminal event, and does not cancel a stream that ends', async () => {
    const onCancel = vi.fn();
    const { last } = await call(() => Promise.resolve(new Response(stream([sse(FINISHED), say('m', 'late'), ': end\n\n'], { onCancel }), { headers: HEADERS })));
    expect(last).toMatchObject({ end: { kind: 'done' }, parts: [] });
    await new Promise((resolve) => setTimeout(resolve, 20));
    expect(onCancel).not.toHaveBeenCalled();
  });

  it('closes the request at once when the page itself ends the run', async () => {
    const onCancel = vi.fn();
    await call(() => Promise.resolve(new Response(stream(['data: x\n\n'], { open: true, onCancel }), { headers: HEADERS })));
    expect(onCancel).toHaveBeenCalledOnce();
  });

  it('gives the state for each chunk, returns at the terminal event, and closes an open stream after a short time', async () => {
    vi.useFakeTimers();
    onTestFinished(() => void vi.useRealTimers());
    const onCancel = vi.fn();
    const chunks = [say('m', 'a'), callTool('t', 'find', '{}'), toolResult('t', 'x'), sse(FINISHED)];
    const { last, states } = await call(() => Promise.resolve(new Response(stream(chunks, { open: true, onCancel }), { headers: { ...HEADERS, 'paigasus-agent-dropped-fields': 'a,b' } })));
    expect(states).toHaveLength(5);
    expect(last).toMatchObject({ end: { kind: 'done' }, correlationId: 'corr-1', dropped: 'a,b', parts: [{ text: 'a' }, { name: 'find', result: 'x' }] });
    expect(onCancel).not.toHaveBeenCalled();
    // The gateway gives the agent 5 s after the final event (AFTER_END in its agent_run.rs).
    await vi.advanceTimersByTimeAsync(6_000);
    expect(onCancel).not.toHaveBeenCalled();
    await vi.advanceTimersByTimeAsync(DRAIN_MS - 6_000);
    expect(onCancel).toHaveBeenCalledOnce();
  });

  it.each(['before', 'after'])('closes a request that reads the rest at once for an abort %s its return', async (when) => {
    const onCancel = vi.fn();
    const controller = new AbortController();
    const answer = new Response(stream([sse(FINISHED)], { open: true, onCancel }), { headers: HEADERS });
    const { closed } = await runAgentCall({
      run: newRun('r', 'q'),
      body: BODY,
      signal: controller.signal,
      onChange: (run) => {
        if (when === 'before' && run.end !== null) controller.abort();
      },
      fetch: () => Promise.resolve(answer),
    });
    controller.abort();
    await closed;
    expect(onCancel).toHaveBeenCalledOnce();
  });

  it('has nothing to close later for a call that reads no rest', async () => {
    const controller = new AbortController();
    const input = { run: newRun('r', 'q'), body: BODY, signal: controller.signal, onChange: vi.fn() };
    // createDrains then does not count such a call, so it closes no other one.
    expect(await runAgentCall({ ...input, fetch: () => Promise.resolve(new Response(null, { status: 429 })) })).toEqual({ closed: null });
    expect(await runAgentCall({ ...input, fetch: () => Promise.reject(new TypeError('x')) })).toEqual({ closed: null });
    expect(await runAgentCall({ ...input, fetch: () => Promise.resolve(new Response(stream([say('m', 'a')]), { headers: HEADERS })) })).toEqual({ closed: null });
  });

  it('closes the request at once when an unreadable event follows an interrupt', async () => {
    const onCancel = vi.fn();
    const chunks = [sse({ type: 'CUSTOM', name: 'on_interrupt', value: 'x' }), 'data: x\n\n'];
    const { last } = await call(() => Promise.resolve(new Response(stream(chunks, { open: true, onCancel }), { headers: HEADERS })));
    expect(last?.end).toEqual({ kind: 'interrupted', incomplete: true });
    expect(onCancel).toHaveBeenCalledOnce();
  });

  it.each([
    ['ends', {}],
    ['breaks', { fail: true }],
  ])('is cut when the stream %s with no terminal event', async (_name, options) => {
    const { last } = await call(() => Promise.resolve(new Response(stream([say('m', 'a')], options), { headers: HEADERS })));
    expect(last).toMatchObject({ end: { kind: 'cut' }, parts: [{ text: 'a' }] });
  });

  it('reads a refusal, also with a body that is no JSON', async () => {
    const error = { code: 'agents-off', presentation: 'not-found', correlationId: 'c' };
    expect((await call(() => Promise.resolve(Response.json({ error }, { status: 404 })))).last?.end).toEqual({ kind: 'refused', failure: error });
    expect((await call(() => Promise.resolve(new Response('<html>', { status: 502 })))).last?.end).toMatchObject({ kind: 'refused', failure: { code: 'lost' } });
  });

  it('is lost when the console does not answer, and stopped after an abort', async () => {
    expect((await call(() => Promise.reject(new TypeError('failed')))).last?.end).toMatchObject({ kind: 'refused', failure: { code: 'lost' } });
    const controller = new AbortController();
    controller.abort();
    expect((await call(() => Promise.reject(new DOMException('x', 'AbortError')), controller.signal)).last?.end).toEqual({ kind: 'stopped' });
  });
});

describe('the calls that read the rest of an answer', () => {
  const open = () => {
    const controller = new AbortController();
    let close = (): void => undefined;
    const closed = new Promise<void>((resolve) => {
      close = resolve;
    });
    return { controller, closed, close: () => close() };
  };

  it('keeps some calls open, and closes the oldest one for a new one: the gateway counts them as open runs', async () => {
    const drains = createDrains();
    const calls = Array.from({ length: MAX_DRAINS + 1 }, open);
    for (const call of calls.slice(0, MAX_DRAINS)) drains.add(call.controller, call.closed);
    expect(calls.map((call) => call.controller.signal.aborted)).not.toContain(true);
    // A call that is over needs no place.
    calls[1]?.close();
    await calls[1]?.closed;
    const next = open();
    drains.add(next.controller, next.closed);
    expect(calls[0]?.controller.signal.aborted).toBe(false);
    const last = calls[MAX_DRAINS];
    if (last !== undefined) drains.add(last.controller, last.closed);
    expect(calls.map((call) => call.controller.signal.aborted)).toEqual([true, ...calls.slice(1).map(() => false)]);
  });

  it('closes all of them at once', () => {
    const drains = createDrains();
    const calls = [open(), open()];
    for (const call of calls) drains.add(call.controller, call.closed);
    drains.add(new AbortController(), null);
    drains.closeAll();
    expect(calls.map((call) => call.controller.signal.aborted)).toEqual([true, true]);
  });
});
