// SPDX-License-Identifier: Apache-2.0
//
// The call page (SMA-1069) as static markup, its texts, and one call with a stub `fetch`. The mounted
// wiring (clicks, focus, two sends) is in tests/e2e/agent-call.spec.ts.
import { renderToStaticMarkup } from 'react-dom/server';
import { describe, expect, it, vi } from 'vitest';
import { ZoneProvider } from '@paigasus/app-shell';
import { CALL_FAILURE_CODES, readCallFailure, type CallFailure } from '../../app/_components/agent-call-failure';
import { CALL_FAILURE_COPY, notCallable, runProblemText, runStateText } from '../../app/_components/agent-call-copy';
import { applyEvents, endRun, newRun, type Run, type RunEnd } from '../../app/_components/agent-call-model';
import { runAgentCall } from '../../app/_components/agent-call-run';
import { AgentCallView, type AgentCallViewProps } from '../../app/_components/agent-call-view';
import { callTool, FINISHED, say, sse, toolResult } from '../support/fake-agent-gateway';

function render(runs: readonly Run[], over: Partial<AgentCallViewProps> = {}): string {
  return renderToStaticMarkup(
    <ZoneProvider zone="agents" zones={{ agents: '/agents' }}>
      <AgentCallView runs={runs} draft="" running={false} hydrated returnTo="/agents/orgs/o/agents/external/a/call" onDraft={vi.fn()} onSend={vi.fn()} onStop={vi.fn()} onNew={vi.fn()} {...over} />
    </ZoneProvider>,
  );
}
const button = (html: string, name: string): string => new RegExp(`<button[^>]*>${name}</button>`).exec(html)?.[0] ?? '';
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
    expect(html.match(/<pre[^>]*unicode-bidi:isolate/g)).toHaveLength(4);
    expect(html.match(/<bdi>/g)).toHaveLength(2);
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
    expect(Object.keys(CALL_FAILURE_COPY).sort()).toEqual(CALL_FAILURE_CODES.filter((code) => code !== 'other').sort());
    expect(runProblemText({ kind: 'refused', failure: { code: 'other', presentation: 'forbidden', correlationId: null } })).toContain('You do not have access');
  });

  it.each(['agent-unavailable', 'agent-stream-limit', 'agent-event-refused', 'agent-route-changed', 'agent-registry-unavailable'])('has an own text for the stream code %s', (code) => {
    expect(runProblemText({ kind: 'failed', code })).toContain('The answer is not complete.');
  });

  it('gives a state or a problem for each end', () => {
    for (const end of [{ kind: 'done' }, { kind: 'stopped' }] as const) {
      expect(runProblemText(end)).toBeNull();
      expect(runStateText(end)).not.toBe('');
    }
    for (const end of [{ kind: 'cut' }, { kind: 'unreadable' }, { kind: 'too-long' }, { kind: 'interrupted' }, { kind: 'failed', code: null }] as const) expect(runProblemText(end)).not.toBeNull();
    expect(runStateText(null)).toBe('The agent answers.');
  });

  it('reads an error body of the console, and nothing else', () => {
    expect(readCallFailure({ error: { code: 'timeout', presentation: 'degraded', correlationId: 'c' } }, 'h')).toEqual({ code: 'timeout', presentation: 'degraded', correlationId: 'c' });
    for (const body of [null, 'x', {}, { error: null }, { error: { code: 'x', presentation: 'toString', message: 'raw' } }])
      expect(readCallFailure(body, 'h')).toEqual({ code: 'other', presentation: 'generic', correlationId: 'h' });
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

  it('gives the state for each chunk, then closes the request at the terminal event', async () => {
    const onCancel = vi.fn();
    const chunks = [say('m', 'a'), callTool('t', 'find', '{}'), toolResult('t', 'x'), sse(FINISHED)];
    const { last, states } = await call(() => Promise.resolve(new Response(stream(chunks, { open: true, onCancel }), { headers: { ...HEADERS, 'paigasus-agent-dropped-fields': 'a,b' } })));
    expect(states).toHaveLength(5);
    expect(last).toMatchObject({ end: { kind: 'done' }, correlationId: 'corr-1', dropped: 'a,b', parts: [{ text: 'a' }, { name: 'find', result: 'x' }] });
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
    expect((await call(() => Promise.resolve(new Response('<html>', { status: 502 })))).last?.end).toMatchObject({ kind: 'refused', failure: { code: 'other' } });
  });

  it('is lost when the console does not answer, and stopped after an abort', async () => {
    expect((await call(() => Promise.reject(new TypeError('failed')))).last?.end).toMatchObject({ kind: 'refused', failure: { code: 'lost' } });
    const controller = new AbortController();
    controller.abort();
    expect((await call(() => Promise.reject(new DOMException('x', 'AbortError')), controller.signal)).last?.end).toEqual({ kind: 'stopped' });
  });
});
