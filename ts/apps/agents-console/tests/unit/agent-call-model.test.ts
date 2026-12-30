// SPDX-License-Identifier: Apache-2.0
//
// The conversation model of the call page (SMA-1069): the state of a run from its events, and the history
// of the next request. `checkHistory` holds the rules of the gateway for a history (spec 8.3).
import { describe, expect, it } from 'vitest';
import {
  applyEvents,
  draftAfter,
  endOfStream,
  endRun,
  historyOf,
  isBlocked,
  isLeftOut,
  leftOutMessages,
  MAX_RUN_CHARS,
  newRun,
  NO_RESULT_TEXT,
  SHOWN_CHARS,
  shownText,
  type HistoryMessage,
  type Run,
} from '../../app/_components/agent-call-model';
import { createAguiParser, type AguiEvent, type SnapshotMessage } from '../../app/_components/agui-stream';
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

  it('stays interrupted when an error, an event that it cannot read or a too long answer follows the interrupt', () => {
    const interrupt: AguiEvent = { type: 'interrupt' };
    const long = text('x'.repeat(MAX_RUN_CHARS + 1));
    const ends = [
      run('r', tool('t'), interrupt, { type: 'failed', code: 'agent-unavailable' }),
      run('r', tool('t'), interrupt, { type: 'unreadable' }),
      run('r', tool('t'), interrupt, long),
      run(
        'r',
        {
          type: 'snapshot',
          messages: [
            { role: 'user', id: 'r-user', content: 'x' },
            { role: 'assistant', id: 'a', content: 'x'.repeat(MAX_RUN_CHARS + 1), calls: [] },
          ],
        },
        { type: 'finished', interrupted: true },
      ),
      endRun(run('r', interrupt), { kind: 'stopped' }),
    ];
    for (const state of ends) {
      expect(state.end?.kind).toBe('interrupted');
      expect(isBlocked([state])).toBe(true);
    }
    // The person must also see that the answer is not complete. A Stop is no surprise for them.
    expect(ends.map((state) => state.end?.kind === 'interrupted' && state.end.incomplete === true)).toEqual([true, true, true, true, false]);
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

  it('gives one text, and not a second one in `error`, to a call that a stop or a cut left with no result, and makes cut arguments valid', () => {
    for (const end of [endOfStream(run('r', tool('t'), args('t', '{"q": "sp'))), endRun(run('r', tool('t'), args('t', '{"q": "sp')), { kind: 'stopped' })]) {
      const messages = history(end);
      expect(messages[1]).toMatchObject({ toolCalls: [{ id: 't', function: { arguments: '{}' } }] });
      expect(messages[2]).toEqual({ id: 'r-tool-0', role: 'tool', toolCallId: 't', content: NO_RESULT_TEXT });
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

  it('gives the text back only for a run that ended and that the history leaves out', () => {
    const refused = endRun(newRun('r', 'a'), { kind: 'refused', failure: { code: 'rate-limited', presentation: 'rate-limited', correlationId: null } });
    const failed = run('r', { type: 'failed', code: null });
    for (const state of [refused, failed]) {
      expect(isLeftOut(state)).toBe(true);
      expect(draftAfter('', state)).toBe(state.question);
      // The person typed a new text while the agent worked.
      expect(draftAfter('new text', state)).toBe('new text');
      expect(draftAfter(' ', state)).toBe(' ');
    }
    for (const state of [newRun('r', 'a'), run('r', DONE), run('r', text('a'), { type: 'failed', code: null }), endOfStream(newRun('r', 'a')), endRun(newRun('r', 'a'), { kind: 'stopped' })]) {
      expect(isLeftOut(state)).toBe(false);
      expect(draftAfter('', state)).toBe('');
    }
  });
});

describe('an answer that is only in a snapshot', () => {
  const user = (content: string, id: string | null = null): SnapshotMessage => ({ role: 'user', id, content });
  const assistant = (content: string, id: string | null = null, ...calls: readonly string[]): SnapshotMessage => ({
    role: 'assistant',
    id,
    content,
    calls: calls.map((call) => ({ id: call, name: 'lookup', args: '{}' })),
  });
  const found = (callId: string): SnapshotMessage => ({ role: 'tool', id: null, callId, content: 'found' });
  const snapshot = (...messages: SnapshotMessage[]): AguiEvent => ({ type: 'snapshot', messages });

  it('shows the new messages of the last snapshot at the end, and the next request holds them', () => {
    const state = run(
      'r',
      snapshot(user('question r'), assistant('Old state')),
      snapshot(assistant('before'), user('question r'), assistant('Checking.', 'a1', 't'), found('t'), assistant('Done.', 'a2')),
      DONE,
    );
    expect(state).toMatchObject({ end: { kind: 'done' }, unassigned: false, snapshot: null });
    expect(state.parts).toMatchObject([
      { kind: 'text', text: 'Checking.' },
      { kind: 'tool', callId: 't', name: 'lookup', result: 'found' },
      { kind: 'text', text: 'Done.' },
    ]);
    expect(history(state).map((message) => message.content)).toEqual(['question r', 'Checking.', 'found', 'Done.', 'and now?']);
  });

  it('gives the same answer for the recorded stream of LangGraph with and without its streamed events', () => {
    const events = createAguiParser().push(recordedStream('langgraph'));
    const [snap] = events.filter((item) => item.type === 'snapshot').slice(-1);
    const question = snap?.messages?.find((message) => message.role === 'user')?.content ?? '';
    const of = (items: readonly AguiEvent[]): Run => applyEvents(newRun('r', question), items);
    const only = of(events.filter((item) => item.type === 'snapshot' || item.type === 'finished'));
    const visible = (state: Run) => state.parts.map((part) => (part.kind === 'text' ? part.text : [part.callId, part.name, part.args, part.result]));
    expect(visible(only)).toEqual(visible(of(events)));
    expect(visible(only)).toHaveLength(3);
    history(only);
  });

  it('finds the question by its id also when the agent changed its text', () => {
    expect(run('r', snapshot(user('changed', 'r-user'), assistant('Hi.')), DONE).parts).toMatchObject([{ text: 'Hi.' }]);
  });

  it('keeps the streamed calls when the snapshot does not have them', () => {
    const state = run('r', tool('t'), result('t', 'x'), snapshot(user('question r'), assistant('Done.')), DONE);
    expect(state.parts).toMatchObject([
      { kind: 'tool', result: 'x' },
      { kind: 'text', text: 'Done.' },
    ]);
    history(state);
  });

  it('does not show a call two times, and keeps its streamed result', () => {
    const state = run('r', tool('t'), result('t', 'x'), snapshot(user('question r'), assistant('Checking.', null, 't'), assistant('Done.')), DONE);
    expect(state.parts).toMatchObject([{ text: 'Checking.' }, { callId: 't', result: 'x' }, { text: 'Done.' }]);
  });

  const texts = (state: Run) => state.parts.map((part) => (part.kind === 'text' ? part.text : part.callId));
  const request = (...messages: readonly (readonly [HistoryMessage['role'], string, string])[]): HistoryMessage[] =>
    messages.map(([role, id, content]) => (role === 'tool' ? { id, role, content, toolCallId: 't' } : { id, role, content }));

  it('shows a final message that comes only in the snapshot after a streamed text, and the next request holds it', () => {
    const state = run('r', text('Checking.', 'm1'), snapshot(user('question r', 'r-user'), assistant('Checking.', 'm1'), assistant('Order cancelled.', 'm2')), DONE);
    expect(texts(state)).toEqual(['Checking.', 'Order cancelled.']);
    expect(state).toMatchObject({ unassigned: false, end: { kind: 'done' } });
    expect(history(state).map((message) => [message.id, message.content])).toEqual([
      ['r-user', 'question r'],
      ['m1', 'Checking.'],
      ['m2', 'Order cancelled.'],
      ['next-user', 'and now?'],
    ]);
  });

  it('puts each new message at its place in the snapshot', () => {
    const state = run(
      'r',
      text('One.', 'm1'),
      tool('t', 'm1'),
      result('t', 'found'),
      text('Three.', 'm3'),
      snapshot(user('question r'), assistant('Zero.', 'm0'), assistant('One.', 'm1', 't'), found('t'), assistant('Two.', 'm2', 'u'), found('u'), assistant('Three.', 'm3'), assistant('Four.', 'm4')),
      DONE,
    );
    expect(texts(state)).toEqual(['Zero.', 'One.', 't', 'Two.', 'u', 'Three.', 'Four.']);
    expect(state.parts.map((part) => part.key)).toEqual([0, 1, 2, 3, 4, 5, 6]);
    expect(state.unassigned).toBe(false);
    expect(history(state).map((message) => message.role)).toEqual(['user', 'assistant', 'assistant', 'tool', 'assistant', 'tool', 'assistant', 'assistant', 'user']);
  });

  it('shows no text two times when the snapshot has other ids or no id', () => {
    for (const id of ['x', null]) {
      const state = run(
        'r',
        text('Checking.', 'm1'),
        text('Done.', 'm2'),
        snapshot(user('question r'), assistant('Checking.', id && `${id}1`), assistant('Done.', id && `${id}2`), assistant('More.', id && `${id}3`)),
        DONE,
      );
      expect(texts(state)).toEqual(['Checking.', 'Done.', 'More.']);
      expect(state.unassigned).toBe(false);
    }
  });

  it('shows the same text two times only when the snapshot has it two times', () => {
    const state = run('r', text('Done.', 'm1'), snapshot(user('question r'), assistant('Done.', 'x1'), assistant('Done.', 'x2')), DONE);
    expect(texts(state)).toEqual(['Done.', 'Done.']);
  });

  it('does not guess when a text of the snapshot can be a changed form of a streamed one: it says that a part can be missing', () => {
    const otherId = run('r', text('Hi.', 'm'), snapshot(user('question r'), assistant('Hi, all.', 'a')), DONE);
    const sameId = run('r', text('Hi.', 'm'), snapshot(user('question r'), assistant('Other.', 'm')), DONE);
    const otherCall = run('r', text('Hi.', 'm'), tool('t'), snapshot(user('question r'), assistant('Hi.', 'm', 'u')), DONE);
    const unknown = run('r', text('Hi.', 'm'), { type: 'snapshot', messages: null }, DONE);
    for (const state of [otherId, sameId, unknown]) expect(texts(state)).toEqual(['Hi.']);
    expect(texts(otherCall)).toEqual(['Hi.', 't']);
    for (const state of [otherId, sameId, otherCall, unknown]) expect(state).toMatchObject({ unassigned: true, end: { kind: 'done' } });
  });

  it('completes a text and a call that the agent streamed only in part', () => {
    const state = run('r', text('Check', 'm'), tool('t', 'm'), snapshot(user('question r'), assistant('Checking.', 'm', 't'), found('t')), DONE);
    expect(state.parts).toMatchObject([{ text: 'Checking.' }, { callId: 't', args: '{}', result: 'found' }]);
    expect(state.unassigned).toBe(false);
  });

  it('keeps a text that the agent streamed after its last snapshot', () => {
    const state = run('r', snapshot(user('question r'), assistant('First.', 'm0')), text('Done.', 'm1'), DONE);
    expect(texts(state)).toEqual(['First.', 'Done.']);
    expect(state.unassigned).toBe(false);
  });

  it('never shows an older message of the conversation as new, also with a streamed text', () => {
    const before = request(['user', 'q0', 'yes'], ['assistant', 'a0', 'Old.'], ['user', 'r-user', 'yes']);
    // The agent has ids of its own, and sends the state from before this question. The older question has the same text.
    const stale = applyEvents(newRun('r', 'yes', before), [snapshot(user('yes', 'x0'), assistant('Old.', 'x1')), text('New.', 'm'), DONE]);
    expect(stale).toMatchObject({ unassigned: false, parts: [{ text: 'New.' }] });
    const other = applyEvents(newRun('r', 'yes', before), [snapshot(user('yes', 'x0'), assistant('Not known.', 'x1')), text('New.', 'm'), DONE]);
    expect(other).toMatchObject({ unassigned: true, parts: [{ text: 'New.' }] });
    const whole = applyEvents(newRun('r', 'yes', before), [
      text('New.', 'm'),
      snapshot(user('yes', 'x0'), assistant('Old.', 'x1'), user('yes', 'x2'), assistant('New.', 'x3'), assistant('More.', 'x4')),
      DONE,
    ]);
    expect(texts(whole)).toEqual(['New.', 'More.']);
    expect(whole.unassigned).toBe(false);
    // The ids of the old messages are known, so nothing is missing.
    const known = applyEvents(newRun('r', 'yes', before), [snapshot(user('yes', 'q0'), assistant('Old.', 'a0')), text('New.', 'm'), DONE]);
    expect(known).toMatchObject({ unassigned: false, parts: [{ text: 'New.' }] });
  });

  it('shows no text two times when the agent streams two messages with one id', () => {
    const snap = snapshot(user('question r'), assistant('A.', 'm', 't'), found('t'), assistant('B.', 'x'));
    const parts = run('r', text('A.', 'm'), tool('t'), result('t', 'found'), { type: 'text', messageId: 'm', delta: 'B.', start: true }, snap, DONE);
    expect(parts).toMatchObject({ unassigned: false, parts: [{ text: 'A.' }, { callId: 't' }, { text: 'B.' }] });
    expect(parts.parts).toHaveLength(3);
    const joined = run('r', text('A.', 'm'), text('B.', 'm'), snapshot(user('question r'), assistant('A.', 'm'), assistant('B.', 'x')), DONE);
    expect(joined).toMatchObject({ unassigned: false });
    expect(texts(joined)).toEqual(['A.B.']);
    // The snapshot has both texts in one message, and the stream has them in two.
    const split = run('r', text('A.', 'm'), text('B.', 'y'), snapshot(user('question r'), assistant('A.B.', 'm')), DONE);
    expect(split).toMatchObject({ unassigned: true });
    expect(texts(split)).toEqual(['A.', 'B.']);
  });

  it('keeps the messages of the snapshot apart in the next request, in the order of the page', () => {
    const ask = user('question r');
    const added = run('r', text('Checking.', 'm1'), tool('t'), snapshot(ask, assistant('Checking.', 'm1'), assistant('Calling.', 'm2', 't'), found('t')), DONE);
    expect(history(added).map((message) => [message.id, message.content])).toEqual([
      ['r-user', 'question r'],
      ['m1', 'Checking.'],
      ['m2', 'Calling.'],
      ['r-tool-2', 'found'],
      ['next-user', 'and now?'],
    ]);
    const between = run('r', text('Checking.', 'm1'), tool('t'), snapshot(ask, assistant('Checking.', 'm1'), assistant('Between.', 'mx'), assistant('', 'm2', 't'), found('t')), DONE);
    expect(texts(between)).toEqual(['Checking.', 'Between.', 't']);
    expect(history(between).map((message) => message.id)).toEqual(['r-user', 'm1', 'mx', 'm2', 'r-tool-2', 'next-user']);
  });

  it('keeps a streamed result whose call comes only in the snapshot', () => {
    const state = run('r', text('Hi.', 'm1'), snapshot(user('question r'), assistant('Hi.', 'm1', 't')), result('t', 'ok', 'res'), DONE);
    expect(state.parts).toMatchObject([{ text: 'Hi.' }, { callId: 't', result: 'ok', resultId: 'res' }]);
    history(state);
  });

  it('takes the result of a call of this run also when its message has an id of an older message', () => {
    const before = request(['user', 'q0', 'a'], ['tool', 'res-0', 'old'], ['user', 'r-user', 'question r']);
    const state = applyEvents(newRun('r', 'question r', before), [tool('t'), snapshot(user('question r'), assistant('', 'a1', 't'), { role: 'tool', id: 'res-0', callId: 't', content: 'new' }), DONE]);
    expect(state.parts).toMatchObject([{ callId: 't', result: 'new' }]);
  });

  it('shows no old answer after a second send of a question that the request does not hold', () => {
    const failed = run('r0', { type: 'failed', code: null });
    const again = { id: 'r', question: failed.question };
    const start = newRun(again.id, again.question, historyOf([failed], again), leftOutMessages([failed]));
    const stale = applyEvents(start, [snapshot(user(again.question, 'x0'), assistant('Old.', 'x1')), text('New.', 'm'), DONE]);
    expect(texts(stale)).toEqual(['New.']);
    expect(stale.unassigned).toBe(true);
    const whole = applyEvents(start, [snapshot(user(again.question, 'x0'), user(again.question, 'x2'), assistant('New.', 'x3')), DONE]);
    expect(whole).toMatchObject({ unassigned: false, parts: [{ text: 'New.' }] });
  });

  it('shows the answer after a second send of a question that the agent surely did not get', () => {
    const sendAgain = (code: 'rate-limited' | 'lost'): Run => {
      const refused = endRun(newRun('r0', 'order 17'), { kind: 'refused', failure: { code, presentation: 'generic', correlationId: null } });
      const next = { id: 'r', question: 'order 17' };
      return applyEvents(newRun('r', 'order 17', historyOf([refused], next), leftOutMessages([refused])), [snapshot(user('order 17', 'x1'), assistant('Done.', 'x2')), DONE]);
    };
    expect(sendAgain('rate-limited')).toMatchObject({ unassigned: false, parts: [{ text: 'Done.' }] });
    // The agent can have the first one, so the answer can be the old one.
    expect(sendAgain('lost')).toMatchObject({ unassigned: true, parts: [] });
  });

  it('keeps two calls with one id apart, and says when it cannot', () => {
    const call = (content: string, k: number): SnapshotMessage => ({ role: 'assistant', id: `a${String(k)}`, content, calls: [{ id: 'c0', name: 'lookup', args: `{"k":${String(k)}}` }] });
    const answer = (content: string): SnapshotMessage => ({ role: 'tool', id: null, callId: 'c0', content });
    const snap = snapshot(user('question r'), assistant('Hi.', 'm'), call('First.', 1), answer('R1'), call('Second.', 2), answer('R2'));
    const added = run('r', text('Hi.', 'm'), snap, DONE);
    expect(added.parts).toMatchObject([{ text: 'Hi.' }, { text: 'First.' }, { args: '{"k":1}', result: 'R1' }, { text: 'Second.' }, { args: '{"k":2}', result: 'R2' }]);
    history(added);
    const both = run('r', text('Hi.', 'm'), tool('c0'), args('c0', '{"k":1}'), result('c0', 'R1'), tool('c0'), args('c0', '{"k":2}'), snap, DONE);
    expect(both.parts.filter((part) => part.kind === 'tool')).toMatchObject([
      { args: '{"k":1}', result: 'R1' },
      { args: '{"k":2}', result: 'R2' },
    ]);
    expect(both.unassigned).toBe(false);
    const one = run('r', text('Hi.', 'm'), tool('c0'), args('c0', '{"k":1}'), result('c0', 'R1'), snap, DONE);
    expect(one.parts.filter((part) => part.kind === 'tool')).toMatchObject([{ args: '{"k":1}', result: 'R1' }]);
    expect(one.unassigned).toBe(true);
  });

  it('does not take a text that came after the snapshot for the same one in the snapshot', () => {
    const state = run('r', snapshot(user('question r'), assistant('Checking.', 'x1')), text('Checking.', 'm2'), DONE);
    // It can be the same message with another id, or a new one with the same words.
    expect(texts(state)).toEqual(['Checking.']);
    expect(state.unassigned).toBe(true);
  });

  it('knows a text that was not complete when the snapshot came', () => {
    for (const id of ['m1', 'x1']) {
      const state = run('r', text('Check', 'm1'), snapshot(user('question r'), assistant('Zero.', 'm0'), assistant('Check', id)), text('ing.', 'm1'), DONE);
      expect(texts(state)).toEqual(['Zero.', 'Checking.']);
      expect(state.unassigned).toBe(false);
    }
  });

  it.each<RecordName>(['strands', 'strandsTool', 'strandsInterrupt', 'langgraph', 'langgraphLong', 'langgraphInterrupt'])(
    'changes nothing for the recorded stream %s, whose snapshot has only streamed messages',
    (name) => {
      const events = createAguiParser().push(recordedStream(name));
      const question = events.flatMap((event) => (event.type === 'snapshot' ? (event.messages ?? []) : [])).find((message) => message.role === 'user')?.content ?? '';
      const state = applyEvents(newRun('r', question), events);
      expect(state.unassigned).toBe(false);
      expect(state.parts).toEqual(
        applyEvents(
          newRun('r', question),
          events.filter((event) => event.type !== 'snapshot'),
        ).parts,
      );
    },
  );

  it('never shows an old answer as the new one, and says that the answer is not shown', () => {
    // The last message of the person is not the question of this run.
    const old = run('r', snapshot(user('something else'), assistant('Old answer.')), DONE);
    // The same question two times: the id of the answer was in the request.
    const sent = applyEvents(newRun('r', 'question r', request(['user', 'q0', 'question r'], ['assistant', 'a0', 'Old answer.'], ['user', 'r-user', 'question r'])), [
      snapshot(user('question r', 'q0'), assistant('Old answer.', 'a0')),
      DONE,
    ]);
    const unknown = run('r', { type: 'snapshot', messages: null }, DONE);
    for (const state of [old, sent, unknown]) expect(state).toMatchObject({ parts: [], unassigned: true, end: { kind: 'done' } });
    expect(run('r', snapshot(user('question r')), DONE).unassigned).toBe(false);
  });

  it('ends a run whose snapshot is too long', () => {
    expect(run('r', snapshot(user('question r'), assistant('x'.repeat(MAX_RUN_CHARS + 1))), DONE).end).toEqual({ kind: 'too-long' });
  });
});

describe('texts and ids that a request cannot hold', () => {
  it('replaces half of a surrogate pair in each text, and gives an own id for a bad id', () => {
    const half = '\ud83d';
    const bad = {
      ...run('r', text(`a${half}`, `m${half}`), tool(`t${half}`, null, `n${half}`), args(`t${half}`, `{"q":"${half}"}`), result(`t${half}`, `x${half}`, `r${half}`), DONE),
      question: `q${half}`,
    };
    const messages = history(bad);
    expect(JSON.stringify(messages)).not.toMatch(/\\ud[89a-f]/i);
    expect(messages).toMatchObject([
      { content: 'q\ufffd' },
      { id: 'r-assistant-0', content: 'a\ufffd', toolCalls: [{ id: 'r-call-1', function: { name: 'n\ufffd', arguments: '{"q":"\ufffd"}' } }] },
      { id: 'r-tool-1', toolCallId: 'r-call-1', content: 'x\ufffd' },
      { content: 'and now?' },
    ]);
    // A whole pair stays.
    expect(history(run('r', text('😀'), DONE))[1]).toMatchObject({ content: '😀' });
  });

  it('keeps each id apart when an agent uses the ids of the console', () => {
    const taken = run('r', text('a', 'r2-user'), tool('r2-call-0', 'r2-user'), result('r2-call-0', 'x', 'next-user'), DONE);
    history(taken, run('r2', tool('r2-call-0'), result('r2-call-0', 'x', 'r2-user'), DONE));
  });
});

describe('a long text', () => {
  it('shows the start only, and cuts no character in two', () => {
    expect(shownText('abc')).toEqual({ text: 'abc', cut: false });
    expect(shownText('x'.repeat(SHOWN_CHARS + 1))).toEqual({ text: 'x'.repeat(SHOWN_CHARS), cut: true });
    expect(shownText(`${'x'.repeat(SHOWN_CHARS - 1)}😀`)).toEqual({ text: 'x'.repeat(SHOWN_CHARS - 1), cut: true });
  });
});
