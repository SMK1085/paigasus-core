// SPDX-License-Identifier: Apache-2.0
//
// The conversation model of the call page (SMA-1069): the state of a run from its events, and the history
// of the next request. `checkHistory` holds the rules of the gateway for a history (spec 8.3).
import { describe, expect, it } from 'vitest';
import {
  applyEvents,
  endOfStream,
  endRun,
  historyOf,
  isBlocked,
  MAX_RUN_CHARS,
  newRun,
  NO_RESULT_TEXT,
  SHOWN_CHARS,
  shownText,
  type HistoryMessage,
  type Run,
} from '../../app/_components/agent-call-model';
import { createAguiParser, type AguiEvent } from '../../app/_components/agui-stream';
import { recordedStream, type RecordName } from '../support/agui-records';

const text = (delta: string, messageId: string | null = 'm'): AguiEvent => ({ type: 'text', messageId, delta, start: false });
const tool = (callId: string, parentMessageId: string | null = null, name = 'lookup'): AguiEvent => ({ type: 'tool-start', callId, name, parentMessageId });
const args = (callId: string, delta: string): AguiEvent => ({ type: 'tool-args', callId, delta });
const result = (callId: string, content: string, messageId: string | null = null): AguiEvent => ({ type: 'tool-result', callId, content, messageId });
const DONE: AguiEvent = { type: 'finished', interrupted: false };

const run = (id: string, ...events: AguiEvent[]): Run => applyEvents(newRun(id, `question ${id}`), events);
const recorded = (id: string, name: RecordName): Run => applyEvents(newRun(id, `question ${id}`), createAguiParser().push(recordedStream(name)));
const NEXT = { id: 'next', question: 'and now?' };

/** Fails for a history that the gateway refuses with `agent-input-refused`. */
function checkHistory(messages: readonly HistoryMessage[]): void {
  const ids = messages.map((message) => message.id);
  expect(new Set(ids).size, 'a message id occurs two times').toBe(ids.length);
  const open = new Set<string>();
  const seen = new Set<string>();
  for (const message of messages) {
    if (message.role === 'tool') {
      expect(open.delete(message.toolCallId), `the result of ${message.toolCallId} has no open call before it`).toBe(true);
      continue;
    }
    expect([...open], 'a tool call has no result directly after it').toEqual([]);
    for (const call of message.role === 'assistant' ? (message.toolCalls ?? []) : []) {
      expect(seen.has(call.id), `the call id ${call.id} occurs two times`).toBe(false);
      seen.add(call.id);
      open.add(call.id);
      expect(() => void JSON.parse(call.function.arguments)).not.toThrow();
    }
  }
  expect([...open]).toEqual([]);
}
const history = (...runs: Run[]): HistoryMessage[] => {
  const messages = historyOf(runs, NEXT);
  checkHistory(messages);
  return messages;
};

describe('the state of a run', () => {
  it('collects the text in parts and the tool call with its arguments and its result', () => {
    const state = run('r', text('Che'), text('cking.'), tool('t'), args('t', '{"q":'), args('t', '1}'), result('t', 'found'), text('Done.', 'm2'), DONE);
    expect(state.parts).toMatchObject([
      { kind: 'text', text: 'Checking.' },
      { kind: 'tool', name: 'lookup', args: '{"q":1}', result: 'found' },
      { kind: 'text', text: 'Done.' },
    ]);
    expect(new Set(state.parts.map((part) => part.key)).size).toBe(3);
    expect(state.end).toEqual({ kind: 'done' });
  });

  it('keeps two parallel calls apart', () => {
    const state = run('r', tool('a'), tool('b'), args('a', '1'), args('b', '2'), result('b', 'B'), result('a', 'A'));
    expect(state.parts).toMatchObject([
      { args: '1', result: 'A', group: 0 },
      { args: '2', result: 'B', group: 0 },
    ]);
  });

  it('has no effect from an event after the end', () => {
    const ended = run('r', text('a'), DONE, text('b'));
    expect(ended.parts).toMatchObject([{ text: 'a' }]);
    expect(applyEvents(ended, [text('c')])).toBe(ended);
    expect(endRun(ended, { kind: 'stopped' })).toBe(ended);
  });

  it('is cut when the stream ends with no terminal event', () => {
    expect(endOfStream(run('r', text('a'))).end).toEqual({ kind: 'cut' });
  });

  it('is interrupted for both forms of an interrupt, and then the conversation is blocked', () => {
    const strands = run('r', tool('t'), { type: 'finished', interrupted: true });
    const langgraph = run('r', tool('t'), { type: 'interrupt' }, DONE);
    for (const state of [strands, langgraph, endOfStream(run('r', { type: 'interrupt' })), recorded('r', 'strandsInterrupt'), recorded('r', 'langgraphInterrupt')]) {
      expect(state.end).toEqual({ kind: 'interrupted' });
      expect(isBlocked([state])).toBe(true);
    }
    expect(isBlocked([run('r', DONE)])).toBe(false);
    expect(isBlocked([])).toBe(false);
  });

  it('keeps the code of an error, and ends on an event that it cannot read', () => {
    expect(run('r', { type: 'failed', code: 'THREAD_BUSY' }).end).toEqual({ kind: 'failed', code: 'THREAD_BUSY' });
    expect(run('r', { type: 'unreadable' }, text('x'))).toMatchObject({ end: { kind: 'unreadable' }, parts: [] });
  });

  it('ends a run that is too long, also one with only empty parts', () => {
    const half = 'x'.repeat(MAX_RUN_CHARS / 2);
    expect(run('r', text(half)).end).toBeNull();
    expect(run('r', text(half), text(half)).end).toEqual({ kind: 'too-long' });
    expect(run('r', ...Array.from({ length: MAX_RUN_CHARS / 256 + 1 }, (): AguiEvent => ({ type: 'text', messageId: null, delta: '', start: true }))).end).toEqual({ kind: 'too-long' });
  });

  it('ignores a result and arguments of a call that the run does not know', () => {
    expect(run('r', result('x', 'a'), args('x', 'b')).parts).toEqual([]);
  });
});

describe('the history of the next request', () => {
  it('has only the question for a new conversation', () => {
    expect(history()).toEqual([{ id: 'next-user', role: 'user', content: 'and now?' }]);
  });

  it('gives a text with its call, the result and the last text, with the ids of the agent', () => {
    expect(history(run('r', text('Checking.', 'a1'), tool('t', 'a1'), args('t', '{}'), result('t', 'found', 'r1'), text('Done.', 'a2'), DONE))).toEqual([
      { id: 'r-user', role: 'user', content: 'question r' },
      { id: 'a1', role: 'assistant', content: 'Checking.', toolCalls: [{ id: 't', type: 'function', function: { name: 'lookup', arguments: '{}' } }] },
      { id: 'r1', role: 'tool', toolCallId: 't', content: 'found' },
      { id: 'a2', role: 'assistant', content: 'Done.' },
      { id: 'next-user', role: 'user', content: 'and now?' },
    ]);
  });

  it('puts a call after a result into a new message', () => {
    const messages = history(run('r', tool('a'), result('a', '1'), tool('b'), result('b', '2'), DONE));
    expect(messages.map((message) => message.role)).toEqual(['user', 'assistant', 'tool', 'assistant', 'tool', 'user']);
  });

  it.each<RecordName>(['helikon', 'helikonTool', 'helikonDenied', 'strands', 'strandsTool', 'langgraph', 'langgraphLong'])(
    'is valid after the recorded stream %s, two times in one conversation',
    (name) => {
      // The second run repeats each id of the first, as Helikon does with `msg-0`.
      const messages = history(recorded('r1', name), recorded('r2', name));
      expect(messages.filter((message) => message.role === 'user')).toHaveLength(3);
      expect(messages.filter((message) => message.role === 'tool').length).toBeGreaterThanOrEqual(2);
    },
  );

  it('gives an error text to a call that a stop or a cut left with no result, and makes cut arguments valid', () => {
    for (const end of [endOfStream(run('r', tool('t'), args('t', '{"q": "sp'))), endRun(run('r', tool('t'), args('t', '{"q": "sp')), { kind: 'stopped' })]) {
      const messages = history(end);
      expect(messages[1]).toMatchObject({ toolCalls: [{ id: 't', function: { arguments: '{}' } }] });
      expect(messages[2]).toEqual({ id: 'r-tool-0', role: 'tool', toolCallId: 't', content: NO_RESULT_TEXT, error: NO_RESULT_TEXT });
    }
  });

  it('is valid after a cut at each event of the recorded streams', () => {
    for (const name of ['helikon', 'strands', 'langgraph'] as const) {
      const events = createAguiParser().push(recordedStream(name));
      for (let at = 0; at <= events.length; at += 1) history(endOfStream(run('r', ...events.slice(0, at))));
    }
  });

  it('does not use an id with the mark of a subagent message', () => {
    expect(history(run('r', tool('t'), result('t', 'x', 't::1'), DONE)).map((message) => message.id)).not.toContain('t::1');
  });

  it('leaves out a run that the agent did not see, and a failed run with no output', () => {
    const refused = endRun(newRun('r1', 'a'), { kind: 'refused', failure: { code: 'rate-limited', presentation: 'rate-limited', correlationId: null } });
    expect(history(refused, run('r2', { type: 'failed', code: null }))).toHaveLength(1);
    expect(history(run('r3', text('part'), { type: 'failed', code: null }))).toHaveLength(3);
    expect(history(endRun(newRun('r4', 'a'), { kind: 'stopped' }))).toHaveLength(2);
  });
});

describe('a long text', () => {
  it('shows the start only, and cuts no character in two', () => {
    expect(shownText('abc')).toEqual({ text: 'abc', cut: false });
    expect(shownText('x'.repeat(SHOWN_CHARS + 1))).toEqual({ text: 'x'.repeat(SHOWN_CHARS), cut: true });
    expect(shownText(`${'x'.repeat(SHOWN_CHARS - 1)}😀`)).toEqual({ text: 'x'.repeat(SHOWN_CHARS - 1), cut: true });
  });
});
