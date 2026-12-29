// SPDX-License-Identifier: Apache-2.0
//
// The conversation with one external agent, as pure functions (SMA-1069). CLIENT-SAFE. The component
// agent-call.tsx only holds the state and shows it. This app has no jsdom, so the rules are here, with
// Node tests.
//
// THE HISTORY. AG-UI has no conversation on the server side of the console: each request sends all
// messages. The gateway refuses a history in which a tool call has no result after it, or in which an id
// occurs two times (spec 8.3). So `historyOf` gives a call with no result an error text, and it gives an
// id of its own to each message and call whose id is already used. Helikon uses `msg-0` in each run. The
// ids of the agent stay in each other case: LangGraph finds a message that it already has by its id.
//
// A SNAPSHOT. An agent can send its answer only in MESSAGES_SNAPSHOT, which holds the whole thread. The run
// uses it at its end, and only when no text was streamed. See `fromSnapshot` for the rule of what is new.
import type { AguiEvent, SnapshotMessage } from './agui-stream';
import type { CallFailure } from './agent-call-failure';

export type TextPart = { readonly kind: 'text'; readonly key: number; readonly group: number; readonly messageId: string | null; readonly text: string };
export type ToolPart = {
  readonly kind: 'tool';
  readonly key: number;
  readonly group: number;
  readonly messageId: string | null;
  readonly callId: string;
  readonly name: string;
  readonly args: string;
  /** `null` while the agent gave no result. */
  readonly result: string | null;
  readonly resultId: string | null;
};
export type Part = TextPart | ToolPart;

export type RunEnd =
  | { readonly kind: 'done' }
  /** The agent waits for an approval. This page cannot answer it. */
  | { readonly kind: 'interrupted' }
  | { readonly kind: 'stopped' }
  /** The stream ended with no terminal event. */
  | { readonly kind: 'cut' }
  /** RUN_ERROR, with the code of the gateway or of the agent. */
  | { readonly kind: 'failed'; readonly code: string | null }
  | { readonly kind: 'unreadable' }
  | { readonly kind: 'too-long' }
  /** No answer stream started. */
  | { readonly kind: 'refused'; readonly failure: CallFailure };

export type Run = {
  readonly id: string;
  readonly question: string;
  readonly parts: readonly Part[];
  /** `null` while the run is active. */
  readonly end: RunEnd | null;
  readonly correlationId: string | null;
  /** The input fields that the gateway dropped, from its answer header. */
  readonly dropped: string | null;
  readonly interrupt: boolean;
  readonly size: number;
  /** The ids of the messages in the request of this run. The last one is the question. */
  readonly sent: readonly string[];
  /** The last snapshot of an active run. */
  readonly snapshot: { readonly messages: readonly SnapshotMessage[] | null } | null;
  /** The agent sent an answer in a snapshot, and the page cannot tell that it belongs to this run. */
  readonly unassigned: boolean;
};

export type HistoryMessage =
  | { readonly id: string; readonly role: 'user'; readonly content: string }
  | { readonly id: string; readonly role: 'assistant'; readonly content?: string; readonly toolCalls?: readonly HistoryToolCall[] }
  | { readonly id: string; readonly role: 'tool'; readonly toolCallId: string; readonly content: string; readonly error?: string };
export type HistoryToolCall = { readonly id: string; readonly type: 'function'; readonly function: { readonly name: string; readonly arguments: string } };

/** The page ends a run that is longer: it could not go into a next request, and it would fill the tab. */
export const MAX_RUN_CHARS = 4 * 1024 * 1024;
/** What one part costs beyond its text, so a stream of empty parts also has an end. */
const PART_COST = 256;
/** The page shows only the start of a longer text. The history keeps all of it. */
export const SHOWN_CHARS = 20_000;

/**
 * The result of a call with no result. It goes only into `content`, never also into `error`: Helikon gives
 * both fields to the model, and Strands and LangGraph give only `content`.
 */
export const NO_RESULT_TEXT = 'The tool call has no result. The run ended before the tool gave one.';

export function newRun(id: string, question: string, sent: readonly string[] = [`${id}-user`]): Run {
  return { id, question, parts: [], end: null, correlationId: null, dropped: null, interrupt: false, size: 0, sent, snapshot: null, unassigned: false };
}

export function endRun(run: Run, end: RunEnd): Run {
  return run.end === null ? { ...run, end, snapshot: null } : run;
}

/** The end of the stream with no terminal event. */
export const endOfStream = (run: Run): Run => endRun(run, run.interrupt ? { kind: 'interrupted' } : { kind: 'cut' });

/** The group is one assistant message: a text, then its tool calls. */
function groupOf(parts: readonly Part[], group: number): readonly Part[] {
  return parts.filter((part) => part.group === group);
}

function groupForTool(parts: readonly Part[], parent: string | null): number {
  const last = parts.at(-1);
  if (last === undefined) return 0;
  const members = groupOf(parts, last.group);
  // A call after a result is a new step of the agent, so it is a new message.
  if (members.some((part) => part.kind === 'tool' && part.result !== null)) return last.group + 1;
  const id = members.find((part) => part.messageId !== null)?.messageId ?? null;
  return parent === null || id === null || parent === id ? last.group : last.group + 1;
}

/** The index of the last part that matches, or -1. (`findLastIndex` is not in the `lib` of the workspace.) */
function lastPart(parts: readonly Part[], matches: (part: Part) => boolean): number {
  for (let at = parts.length - 1; at >= 0; at -= 1) {
    const part = parts[at];
    if (part !== undefined && matches(part)) return at;
  }
  return -1;
}

const lastTool = (parts: readonly Part[], callId: string | null): number => lastPart(parts, (part) => part.kind === 'tool' && (callId === null || part.callId === callId));

/**
 * The parts of a run that streamed no text, from the last snapshot. New are the messages after the LAST
 * message of a person, and only when that message is the question of this run: it has the id of the question,
 * or its text and no id of an older message. A message that was in the request is never new. So an old answer
 * cannot show as the new one: the page then says that it cannot show the answer (`unassigned`).
 *
 * A call that was streamed keeps its arguments and its result. A streamed call that the snapshot does not
 * have stays before the new messages.
 */
function fromSnapshot(run: Run, parts: readonly Part[], snapshot: readonly SnapshotMessage[] | null): { readonly parts: readonly Part[]; readonly unassigned: boolean } {
  if (snapshot === null) return { parts, unassigned: true };
  let at = snapshot.length - 1;
  while (at >= 0 && snapshot[at]?.role !== 'user') at -= 1;
  const asked = snapshot[at];
  const isQuestion = asked !== undefined && (asked.id === run.sent.at(-1) || (asked.content === run.question && (asked.id === null || !run.sent.includes(asked.id))));
  if (!isQuestion) return { parts, unassigned: snapshot.some((message) => message.role === 'assistant' && message.content !== '') };

  const after = snapshot.slice(at + 1);
  const fresh = after.filter((message) => message.id === null || !run.sent.includes(message.id));
  const calls = new Set(fresh.flatMap((message) => (message.role === 'assistant' ? message.calls.map((call) => call.id) : [])));
  const made: Part[] = parts.filter((part) => part.kind === 'tool' && !calls.has(part.callId));
  let group = made.at(-1)?.group ?? -1;
  for (const message of fresh) {
    if (message.role !== 'assistant') continue;
    group += 1;
    if (message.content !== '') made.push({ kind: 'text', key: 0, group, messageId: message.id, text: message.content });
    for (const call of message.calls) {
      const streamed = parts.find((part): part is ToolPart => part.kind === 'tool' && part.callId === call.id);
      const answer = fresh.find((other) => other.role === 'tool' && other.callId === call.id);
      made.push({
        kind: 'tool',
        key: 0,
        group,
        messageId: message.id,
        callId: call.id,
        name: call.name,
        args: streamed === undefined || streamed.args === '' ? call.args : streamed.args,
        result: streamed?.result ?? answer?.content ?? null,
        resultId: streamed?.resultId ?? answer?.id ?? null,
      });
    }
  }
  return { parts: made.map((part, key) => ({ ...part, key })), unassigned: fresh.length < after.length };
}

const sizeOf = (parts: readonly Part[]): number =>
  parts.reduce((size, part) => size + PART_COST + (part.kind === 'text' ? part.text.length : part.name.length + part.args.length + (part.result?.length ?? 0)), 0);

/** The run after `events`. An event after the end has no effect. */
export function applyEvents(run: Run, events: readonly AguiEvent[]): Run {
  if (run.end !== null || events.length === 0) return run;
  let parts = [...run.parts];
  let { interrupt, size, snapshot, unassigned } = run;
  let end: RunEnd | null = null;
  let key = parts.length;

  for (const event of events) {
    switch (event.type) {
      case 'text': {
        const at = event.start ? -1 : lastPart(parts, (part) => part.kind === 'text' && (event.messageId === null || part.messageId === event.messageId));
        const open = at === -1 ? undefined : parts[at];
        if (open?.kind === 'text') {
          parts[at] = { ...open, text: open.text + event.delta };
          size += event.delta.length;
        } else {
          const group = (parts.at(-1)?.group ?? -1) + 1;
          parts.push({ kind: 'text', key: key++, group, messageId: event.messageId, text: event.delta });
          size += PART_COST + event.delta.length;
        }
        break;
      }
      case 'tool-start': {
        // A second start of an open call is the same call.
        const at = lastTool(parts, event.callId);
        const known = at === -1 ? undefined : parts[at];
        if (known?.kind === 'tool' && known.result === null) break;
        parts.push({
          kind: 'tool',
          key: key++,
          group: groupForTool(parts, event.parentMessageId),
          messageId: event.parentMessageId,
          callId: event.callId,
          name: event.name,
          args: '',
          result: null,
          resultId: null,
        });
        size += PART_COST + event.name.length;
        break;
      }
      case 'tool-args': {
        const at = lastTool(parts, event.callId);
        const tool = at === -1 ? undefined : parts[at];
        if (tool?.kind !== 'tool') break;
        parts[at] = { ...tool, args: tool.args + event.delta };
        size += event.delta.length;
        break;
      }
      case 'tool-result': {
        const at = lastTool(parts, event.callId);
        const tool = at === -1 ? undefined : parts[at];
        // A result of a call that this run did not start has no place on the page.
        if (tool?.kind !== 'tool') break;
        parts[at] = { ...tool, result: event.content, resultId: event.messageId };
        size += event.content.length;
        break;
      }
      case 'interrupt':
        interrupt = true;
        break;
      case 'snapshot':
        snapshot = { messages: event.messages };
        break;
      case 'finished':
        if (snapshot !== null && !parts.some((part) => part.kind === 'text' && part.text !== '')) {
          const found = fromSnapshot(run, parts, snapshot.messages);
          ({ unassigned } = found);
          size = sizeOf(found.parts);
          if (size <= MAX_RUN_CHARS) parts = [...found.parts];
          else {
            end = { kind: 'too-long' };
            break;
          }
        }
        end = event.interrupted || interrupt ? { kind: 'interrupted' } : { kind: 'done' };
        break;
      case 'failed':
        end = { kind: 'failed', code: event.code };
        break;
      case 'unreadable':
        end = { kind: 'unreadable' };
        break;
    }
    if (end === null && size > MAX_RUN_CHARS) end = { kind: 'too-long' };
    if (end !== null) break;
  }
  return { ...run, parts, interrupt, size, end, unassigned, snapshot: end === null ? snapshot : null };
}

/**
 * A text with no half of a surrogate pair. JSON.stringify writes such a half as an escape, and the JSON
 * reader of the gateway refuses it. (`toWellFormed` is not in the `lib` of the workspace.)
 */
const wellFormed = (text: string): string => text.replace(/\p{Surrogate}/gu, '\ufffd');

/** Arguments that a stop cut in the middle are no JSON. An agent parses them, so they become `{}`. */
function wholeArguments(args: string): string {
  try {
    const value: unknown = JSON.parse(args);
    return typeof value === 'object' && value !== null && !Array.isArray(value) ? args : '{}';
  } catch {
    return '{}';
  }
}

/** False for a run that the agent did not see, or that gave nothing: its question is not in the history. */
function isInHistory(run: Run): boolean {
  if (run.end?.kind === 'refused') return false;
  return run.parts.length > 0 || run.end?.kind !== 'failed';
}

/** The messages of the next request: all runs before it, then the new question. */
export function historyOf(runs: readonly Run[], next: { readonly id: string; readonly question: string }): HistoryMessage[] {
  const messages: HistoryMessage[] = [];
  const messageIds = new Set<string>();
  const callIds = new Set<string>();
  /** The id of the agent when it is good and free, else an id of the console, with a counter when that is not free. */
  const free = (used: Set<string>, wanted: string | null, own: string): string => {
    // `<call id>::` is the mark of a subagent message, and the gateway refuses it on some messages.
    let id = wanted !== null && !wanted.includes('::') && wellFormed(wanted) === wanted && !used.has(wanted) ? wanted : own;
    for (let count = 2; used.has(id); count += 1) id = `${own}-${String(count)}`;
    used.add(id);
    return id;
  };

  for (const run of runs) {
    if (!isInHistory(run)) continue;
    messages.push({ id: free(messageIds, null, `${run.id}-user`), role: 'user', content: wellFormed(run.question) });
    for (const group of new Set(run.parts.map((part) => part.group))) {
      const members = groupOf(run.parts, group);
      const text = members.flatMap((part) => (part.kind === 'text' ? part.text : [])).join('');
      const content = wellFormed(text);
      const tools = members.filter((part) => part.kind === 'tool').map((tool) => ({ tool, id: free(callIds, tool.callId === '' ? null : tool.callId, `${run.id}-call-${String(tool.key)}`) }));
      if (text === '' && tools.length === 0) continue;
      const wanted = members.find((part) => part.messageId !== null)?.messageId ?? null;
      messages.push({
        id: free(messageIds, wanted, `${run.id}-assistant-${String(group)}`),
        role: 'assistant',
        ...(content === '' ? {} : { content }),
        ...(tools.length === 0
          ? {}
          : { toolCalls: tools.map(({ tool, id }) => ({ id, type: 'function' as const, function: { name: wellFormed(tool.name), arguments: wholeArguments(wellFormed(tool.args)) } })) }),
      });
      for (const { tool, id } of tools) {
        messages.push({
          id: free(messageIds, tool.resultId, `${run.id}-tool-${String(tool.key)}`),
          role: 'tool',
          toolCallId: id,
          content: tool.result === null ? NO_RESULT_TEXT : wellFormed(tool.result),
        });
      }
    }
  }
  messages.push({ id: free(messageIds, null, `${next.id}-user`), role: 'user', content: wellFormed(next.question) });
  return messages;
}

/** After an interrupt the agent waits for an answer that this page cannot give, so the conversation ends. */
export const isBlocked = (runs: readonly Run[]): boolean => runs.at(-1)?.end?.kind === 'interrupted';

export function shownText(text: string): { readonly text: string; readonly cut: boolean } {
  if (text.length <= SHOWN_CHARS) return { text, cut: false };
  const last = text.charCodeAt(SHOWN_CHARS - 1);
  // Never the first half of a surrogate pair.
  return { text: text.slice(0, last >= 0xd800 && last <= 0xdbff ? SHOWN_CHARS - 1 : SHOWN_CHARS), cut: true };
}
