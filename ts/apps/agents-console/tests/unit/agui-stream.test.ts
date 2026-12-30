// SPDX-License-Identifier: Apache-2.0
//
// The AG-UI reader on the recorded streams of three agent frameworks (SMA-1065), cut at any byte.
import { describe, expect, it } from 'vitest';
import { createAguiParser, type AguiEvent } from '../../app/_components/agui-stream';
import { recordedStream, RECORDS, type RecordName } from '../support/agui-records';

const bytes = (text: string): Uint8Array => new TextEncoder().encode(text);
const read = (...chunks: readonly Uint8Array[]): AguiEvent[] => {
  const parser = createAguiParser();
  return chunks.flatMap((chunk) => parser.push(chunk));
};
const event = (value: unknown): string => `data: ${JSON.stringify(value)}\n\n`;
const readText = (text: string): AguiEvent[] => read(bytes(text));

const textOf = (events: readonly AguiEvent[]): string => events.flatMap((item) => (item.type === 'text' ? item.delta : [])).join('');
const kinds = (events: readonly AguiEvent[]): string[] => [...new Set(events.map((item) => item.type))].sort();

describe('the recorded streams', () => {
  it.each<[RecordName, string]>([
    ['helikon', '{"ok":true}'],
    ['strands', '"\\"found\\""'],
    ['langgraph', 'lookup done'],
  ])('%s: the texts, one tool call with its result, and the end', (name, result) => {
    const events = read(recordedStream(name));
    expect(textOf(events)).toBe('Checking.Done.');
    expect(events.filter((item) => item.type === 'tool-start').map((item) => item.name)).toEqual(['lookup']);
    const [found] = events.filter((item) => item.type === 'tool-result');
    expect(name === 'strands' ? JSON.stringify(found?.content) : found?.content).toBe(result);
    expect(events.at(-1)).toEqual({ type: 'finished', interrupted: false });
    expect(kinds(events).filter((kind) => kind !== 'snapshot')).toEqual(['finished', 'text', 'tool-args', 'tool-result', 'tool-start']);
  });

  it('reads the tool result of Helikon, which has no messageId', () => {
    expect(read(recordedStream('helikon')).find((item) => item.type === 'tool-result')).toMatchObject({ messageId: null });
  });

  it.each<RecordName>(['helikonError', 'strandsError', 'langgraphError'])('%s: ends with the code only, and with no text of the agent', (name) => {
    const last = read(recordedStream(name)).at(-1);
    expect(last?.type).toBe('failed');
    expect(Object.keys(last ?? {}).sort()).toEqual(['code', 'type']);
  });

  it('reads the interrupt of Strands from the outcome, and the one of LangGraph', () => {
    expect(read(recordedStream('strandsInterrupt')).at(-1)).toEqual({ type: 'finished', interrupted: true });
    const langgraph = read(recordedStream('langgraphInterrupt'));
    expect(langgraph.some((item) => item.type === 'interrupt' || (item.type === 'finished' && item.interrupted))).toBe(true);
  });

  it('reads a denied call of Helikon as a tool result, and the run goes on', () => {
    const events = read(recordedStream('helikonDenied'));
    expect(kinds(events)).toContain('tool-result');
    expect(events.at(-1)).toEqual({ type: 'finished', interrupted: false });
  });

  it.each(Object.keys(RECORDS) as RecordName[])('%s: the same events with one byte in each chunk', (name) => {
    const all = recordedStream(name);
    const whole = read(all);
    expect(whole.length).toBeGreaterThan(0);
    expect(whole).not.toContainEqual({ type: 'unreadable' });
    expect(read(...Array.from(all, (byte) => Uint8Array.of(byte)))).toEqual(whole);
  });

  // The long stream (63 KB) is only in the case above: each cut reads the whole stream one time.
  it.each((Object.keys(RECORDS) as RecordName[]).filter((name) => name !== 'langgraphLong'))('%s: the same events with one cut at each byte', (name) => {
    const all = recordedStream(name);
    const whole = JSON.stringify(read(all));
    const wrong: number[] = [];
    for (let at = 0; at <= all.length; at += 1) {
      if (JSON.stringify(read(all.subarray(0, at), all.subarray(at))) !== whole) wrong.push(at);
    }
    expect(wrong).toEqual([]);
  });
});

describe('the SSE form', () => {
  it.each(['\n', '\r\n', '\r'])('reads the line end %j, cut at each byte, also in a character of four bytes', (end) => {
    const all = bytes(
      [`: keep-alive${end}${end}`, `event: x${end}data: {"type":"TEXT_MESSAGE_CONTENT",${end}data: "messageId":"m","delta":"a😀ü"}${end}${end}`, `data:{"type":"RUN_FINISHED"}${end}${end}`].join(''),
    );
    const expected = [
      { type: 'text', messageId: 'm', delta: 'a😀ü', start: false },
      { type: 'finished', interrupted: false },
    ];
    for (let at = 0; at <= all.length; at += 1) expect(read(all.subarray(0, at), all.subarray(at))).toEqual(expected);
  });

  it('gives no event for a record with no blank line at the end', () => {
    expect(readText('data: {"type":"RUN_FINISHED"}\n')).toEqual([]);
  });

  it('gives unreadable for an event over the limit, one time, also when no line ends', () => {
    const parser = createAguiParser(100);
    expect(parser.push(bytes(`data: ${'x'.repeat(60)}`))).toEqual([]);
    expect(parser.push(bytes('y'.repeat(60)))).toEqual([{ type: 'unreadable' }]);
    expect(parser.push(bytes(`\n\n${event({ type: 'RUN_FINISHED' })}`))).toEqual([]);
    const lines = createAguiParser(100);
    expect(lines.push(bytes(`data: ${'x'.repeat(60)}\ndata: ${'x'.repeat(60)}\n\n`))).toEqual([{ type: 'unreadable' }]);
  });

  it('counts the limit for each event, not for the stream', () => {
    const parser = createAguiParser(100);
    const one = bytes(event({ type: 'TEXT_MESSAGE_CONTENT', messageId: 'm', delta: 'x' }));
    for (let i = 0; i < 20; i += 1) expect(parser.push(one)).toHaveLength(1);
  });
});

describe('the events', () => {
  it('ignores an unknown type and the types that the page does not show', () => {
    const ignored = ['SOMETHING_NEW', 'STEP_STARTED', 'STATE_SNAPSHOT', 'THINKING_TEXT_MESSAGE_CONTENT', 'RAW', 'RUN_STARTED', 'TEXT_MESSAGE_END', 'TOOL_CALL_END'];
    expect(readText(ignored.map((type) => event({ type, delta: 7, messageId: {} })).join(''))).toEqual([]);
    expect(readText(event({ type: 'CUSTOM', name: 'helikon.permission_denied' }))).toEqual([]);
  });

  it.each([
    ['no JSON', 'data: {\n\n'],
    ['a list', 'data: []\n\n'],
    ['null', 'data: null\n\n'],
    ['no type', event({ delta: 'x' })],
    ['a text with no delta', event({ type: 'TEXT_MESSAGE_CONTENT', messageId: 'm' })],
    ['a tool result with no content', event({ type: 'TOOL_CALL_RESULT', toolCallId: 't' })],
    ['a tool call with no name', event({ type: 'TOOL_CALL_START', toolCallId: 't' })],
  ])('gives unreadable for %s', (_name, text) => {
    expect(readText(text)).toEqual([{ type: 'unreadable' }]);
  });

  it('reads the messages of a snapshot, and gives null for a form that it does not know', () => {
    const read = (messages: unknown): unknown => createAguiParser().push(new TextEncoder().encode(`data: ${JSON.stringify({ type: 'MESSAGES_SNAPSHOT', messages })}\n\n`));
    const parts = [
      { type: 'text', text: 'a' },
      { type: 'binary', data: 'x' },
      { type: 'text', text: 'b' },
    ];
    expect(
      read([
        { id: 's', role: 'system', content: 'x' },
        { id: 'u', role: 'user', content: parts },
        { id: 'a', role: 'assistant', toolCalls: [{ id: 't', type: 'function', function: { name: 'n', arguments: '{}' } }] },
        { id: 'r', role: 'tool', toolCallId: 't', content: 'found' },
        { role: 'assistant', content: 'Done.' },
      ]),
    ).toEqual([
      {
        type: 'snapshot',
        messages: [
          { role: 'user', id: 'u', content: 'ab' },
          { role: 'assistant', id: 'a', content: '', calls: [{ id: 't', name: 'n', args: '{}' }] },
          { role: 'tool', id: 'r', callId: 't', content: 'found' },
          { role: 'assistant', id: null, content: 'Done.', calls: [] },
        ],
      },
    ]);
    for (const bad of [undefined, 'x', [null], [{ role: 'assistant', content: 5 }], [{ role: 'assistant', toolCalls: [{}] }]]) expect(read(bad)).toEqual([{ type: 'snapshot', messages: null }]);
  });

  it('reads the chunk forms', () => {
    expect(
      readText(
        event({ type: 'TEXT_MESSAGE_CHUNK', messageId: 'm', delta: 'a' }) +
          event({ type: 'TEXT_MESSAGE_CHUNK', delta: 'b' }) +
          event({ type: 'TOOL_CALL_CHUNK', toolCallId: 't', toolCallName: 'find', delta: '{' }) +
          event({ type: 'TOOL_CALL_CHUNK', delta: '}' }),
      ),
    ).toEqual([
      { type: 'text', messageId: 'm', delta: 'a', start: false },
      { type: 'text', messageId: null, delta: 'b', start: false },
      { type: 'tool-start', callId: 't', name: 'find', parentMessageId: null },
      { type: 'tool-args', callId: 't', delta: '{' },
      { type: 'tool-args', callId: null, delta: '}' },
    ]);
  });

  it('keeps a result that is a list of content parts as JSON text', () => {
    expect(readText(event({ type: 'TOOL_CALL_RESULT', toolCallId: 't', content: [{ type: 'text', text: 'x' }] }))).toEqual([
      { type: 'tool-result', callId: 't', content: '[{"type":"text","text":"x"}]', messageId: null },
    ]);
  });

  it.each([
    ['agent-unavailable', 'agent-unavailable'],
    ['<b>x</b>', null],
    ['a'.repeat(65), null],
    [7, null],
    [undefined, null],
  ])('keeps the code %j as %j', (code, expected) => {
    expect(readText(event({ type: 'RUN_ERROR', message: 'secret text', code }))).toEqual([{ type: 'failed', code: expected }]);
  });
});
