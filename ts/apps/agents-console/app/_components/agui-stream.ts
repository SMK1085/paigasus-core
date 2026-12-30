// SPDX-License-Identifier: Apache-2.0
//
// Reads the AG-UI events of a run from the bytes of an SSE answer (SMA-1069). CLIENT-SAFE and pure.
//
// It knows only the events that the call page shows. An event type that it does not know gives no event,
// so a new type of AG-UI does not break the page. A known type with a wrong form, and data that is no
// JSON object, give `unreadable`: without that, a lost tool result would look like a complete answer.
//
// It reads the forms of the agents that SMA-1065 recorded. The deviations of Helikon (spec 8.3) need no
// special case here: a TOOL_CALL_RESULT with no `messageId`, THINKING_* events, and any key order.
// LangGraph can report an interrupt as `CUSTOM` with the name `on_interrupt`, with no `outcome` later.

/** A message of a snapshot. The roles that the page does not use are not in the list. */
export type SnapshotMessage =
  | { readonly role: 'user'; readonly id: string | null; readonly content: string }
  | { readonly role: 'assistant'; readonly id: string | null; readonly content: string; readonly calls: readonly { readonly id: string; readonly name: string; readonly args: string }[] }
  | { readonly role: 'tool'; readonly id: string | null; readonly callId: string; readonly content: string };

export type AguiEvent =
  | { readonly type: 'text'; readonly messageId: string | null; readonly delta: string; readonly start: boolean }
  | { readonly type: 'tool-start'; readonly callId: string; readonly name: string; readonly parentMessageId: string | null }
  | { readonly type: 'tool-args'; readonly callId: string | null; readonly delta: string }
  | { readonly type: 'tool-result'; readonly callId: string; readonly content: string; readonly messageId: string | null }
  | { readonly type: 'interrupt' }
  /** All messages of the thread. `null` for a form that this reader does not know. */
  | { readonly type: 'snapshot'; readonly messages: readonly SnapshotMessage[] | null }
  | { readonly type: 'finished'; readonly interrupted: boolean }
  /** The code only. The gateway replaces the text of the agent, and the page shows its own text. */
  | { readonly type: 'failed'; readonly code: string | null }
  | { readonly type: 'unreadable' };

export type AguiParser = {
  push(bytes: Uint8Array): AguiEvent[];
};

/** The gateway limits an event to 4 MiB. It can write some characters as `\u` escapes, so this limit is larger. */
export const MAX_EVENT_CHARS = 8 * 1024 * 1024;

const SAFE_CODE = /^[A-Za-z0-9_.:-]{1,64}$/;

type Fields = Readonly<Record<string, unknown>>;

class Unreadable extends Error {}

function required(fields: Fields, name: string): string {
  const value = fields[name];
  if (typeof value !== 'string') throw new Unreadable();
  return value;
}

/** An absent field, `null` and an empty text are the same: "not given". */
function optional(fields: Fields, name: string): string | null {
  const value = fields[name];
  if (value === undefined || value === null || value === '') return null;
  if (typeof value !== 'string') throw new Unreadable();
  return value;
}

/** A tool result is a text, or in AG-UI 1.0 a list of content parts. A list stays JSON text. */
function resultText(value: unknown): string {
  if (typeof value === 'string') return value;
  if (Array.isArray(value)) return JSON.stringify(value);
  throw new Unreadable();
}

/** The text of a message: a text, a list of content parts, or nothing. */
function messageText(value: unknown): string {
  if (value === undefined || value === null) return '';
  if (typeof value === 'string') return value;
  if (!Array.isArray(value)) throw new Unreadable();
  return value.map((part) => ((part as Fields | null)?.['type'] === 'text' ? required(part as Fields, 'text') : '')).join('');
}

function snapshotMessage(value: unknown): SnapshotMessage[] {
  if (typeof value !== 'object' || value === null) throw new Unreadable();
  const fields = value as Fields;
  const id = optional(fields, 'id');
  switch (required(fields, 'role')) {
    case 'user':
      return [{ role: 'user', id, content: messageText(fields['content']) }];
    case 'assistant': {
      const calls = fields['toolCalls'] ?? [];
      if (!Array.isArray(calls)) throw new Unreadable();
      return [
        {
          role: 'assistant',
          id,
          content: messageText(fields['content']),
          calls: calls.map((call: unknown) => {
            const made = (call ?? {}) as Fields;
            const target = (made['function'] ?? {}) as Fields;
            return { id: required(made, 'id'), name: required(target, 'name'), args: required(target, 'arguments') };
          }),
        },
      ];
    }
    case 'tool':
      return [{ role: 'tool', id, callId: required(fields, 'toolCallId'), content: resultText(fields['content']) }];
    default:
      return [];
  }
}

/** A snapshot matters only for an agent that streams no text. So a bad one does not end the run. */
function snapshotOf(messages: unknown): readonly SnapshotMessage[] | null {
  try {
    return Array.isArray(messages) ? messages.flatMap(snapshotMessage) : null;
  } catch {
    return null;
  }
}

function isInterrupted(outcome: unknown): boolean {
  return typeof outcome === 'object' && outcome !== null && (outcome as Fields)['type'] === 'interrupt';
}

function eventsOf(fields: Fields): AguiEvent[] {
  switch (required(fields, 'type')) {
    case 'TEXT_MESSAGE_START':
      return [{ type: 'text', messageId: optional(fields, 'messageId'), delta: '', start: true }];
    case 'TEXT_MESSAGE_CONTENT':
      return [{ type: 'text', messageId: optional(fields, 'messageId'), delta: required(fields, 'delta'), start: false }];
    case 'TEXT_MESSAGE_CHUNK':
      return [{ type: 'text', messageId: optional(fields, 'messageId'), delta: optional(fields, 'delta') ?? '', start: false }];
    case 'TOOL_CALL_START':
      return [{ type: 'tool-start', callId: required(fields, 'toolCallId'), name: required(fields, 'toolCallName'), parentMessageId: optional(fields, 'parentMessageId') }];
    case 'TOOL_CALL_ARGS':
      return [{ type: 'tool-args', callId: required(fields, 'toolCallId'), delta: required(fields, 'delta') }];
    case 'TOOL_CALL_CHUNK': {
      const callId = optional(fields, 'toolCallId');
      const name = optional(fields, 'toolCallName');
      const delta = optional(fields, 'delta');
      return [
        ...(callId !== null && name !== null ? [{ type: 'tool-start', callId, name, parentMessageId: optional(fields, 'parentMessageId') } as const] : []),
        ...(delta !== null ? [{ type: 'tool-args', callId, delta } as const] : []),
      ];
    }
    case 'TOOL_CALL_RESULT':
      return [{ type: 'tool-result', callId: required(fields, 'toolCallId'), content: resultText(fields['content']), messageId: optional(fields, 'messageId') }];
    case 'CUSTOM':
      return fields['name'] === 'on_interrupt' ? [{ type: 'interrupt' }] : [];
    case 'MESSAGES_SNAPSHOT':
      return [{ type: 'snapshot', messages: snapshotOf(fields['messages']) }];
    case 'RUN_FINISHED':
      return [{ type: 'finished', interrupted: isInterrupted(fields['outcome']) }];
    case 'RUN_ERROR': {
      const code = fields['code'];
      return [{ type: 'failed', code: typeof code === 'string' && SAFE_CODE.test(code) ? code : null }];
    }
    default:
      return [];
  }
}

function decode(data: string): AguiEvent[] {
  try {
    const value: unknown = JSON.parse(data);
    if (typeof value !== 'object' || value === null || Array.isArray(value)) throw new Unreadable();
    return eventsOf(value as Fields);
  } catch {
    return [{ type: 'unreadable' }];
  }
}

/**
 * A reader for ONE answer. The bytes can be cut at any place: in a character, in a CRLF or in a line. A
 * record with no blank line at the end of the stream is not complete, so it gives no event.
 */
export function createAguiParser(maxEventChars: number = MAX_EVENT_CHARS): AguiParser {
  const decoder = new TextDecoder();
  // The open line, in pieces: one join for each line, so a long event in many chunks stays cheap.
  let line: string[] = [];
  let data: string[] = [];
  let size = 0;
  let afterCr = false;
  let broken = false;

  const endLine = (out: AguiEvent[]): void => {
    const text = line.length === 1 ? (line[0] ?? '') : line.join('');
    line = [];
    if (text === '') {
      if (data.length > 0) out.push(...decode(data.join('\n')));
      data = [];
      size = 0;
      return;
    }
    // A comment line (`:`), `event:`, `id:` and `retry:` have no meaning here.
    if (text === 'data') data.push('');
    else if (text.startsWith('data:')) data.push(text.slice(text[5] === ' ' ? 6 : 5));
  };

  return {
    push(bytes) {
      const out: AguiEvent[] = [];
      if (broken) return out;
      const chunk = decoder.decode(bytes, { stream: true });
      let start = 0;
      for (let at = 0; at < chunk.length; at += 1) {
        const char = chunk.charCodeAt(at);
        // The LF of a CRLF. The CR ended the line, also when it was the last character of a chunk.
        if (char === 10 && afterCr) {
          afterCr = false;
          start = at + 1;
          continue;
        }
        afterCr = char === 13;
        if (char !== 10 && char !== 13) continue;
        if (at > start) line.push(chunk.slice(start, at));
        size += at - start;
        start = at + 1;
        if (size <= maxEventChars) endLine(out);
      }
      if (chunk.length > start) line.push(chunk.slice(start));
      size += chunk.length - start;
      if (size > maxEventChars) {
        broken = true;
        line = [];
        data = [];
        out.push({ type: 'unreadable' });
      }
      return out;
    },
  };
}
