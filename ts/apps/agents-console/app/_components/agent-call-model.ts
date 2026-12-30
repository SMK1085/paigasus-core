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
// A SNAPSHOT. An agent can send some or all of its messages only in MESSAGES_SNAPSHOT, which holds the whole
// thread. The run uses the last one at its end. The rules of what is new are in agent-call-snapshot.ts.
import type { AguiEvent } from './agui-stream';
import { MAY_HAVE_MESSAGE, type CallFailure } from './agent-call-failure';
import { mergeSnapshot, type HeldSnapshot, type LooseResult } from './agent-call-snapshot';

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
  | { readonly kind: 'interrupted'; /** A problem of the stream followed, so a part of the answer can be missing. */ readonly incomplete?: true }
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
  /** The messages in the request of this run. The last one is the question. */
  readonly request: readonly HistoryMessage[];
  /** The questions before this run that the request does not hold. */
  readonly leftOut: readonly HistoryMessage[];
  /** The results whose call was not streamed. The call can come in a snapshot. */
  readonly results: ReadonlyMap<string, LooseResult>;
  /** The last snapshot of an active run. */
  readonly snapshot: HeldSnapshot | null;
  /** The agent sent a message in a snapshot, and the page cannot tell that it is new in this run. */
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

export function newRun(id: string, question: string, request: readonly HistoryMessage[] = [{ id: `${id}-user`, role: 'user', content: question }], leftOut: readonly HistoryMessage[] = []): Run {
  return { id, question, parts: [], end: null, correlationId: null, dropped: null, interrupt: false, size: 0, request, leftOut, results: new Map(), snapshot: null, unassigned: false };
}

/** After an interrupt the agent waits for an answer, however the stream ends. So the conversation must be blocked. */
function endAfter(interrupt: boolean, end: RunEnd): RunEnd {
  if (!interrupt) return end;
  const isProblem = end.kind === 'failed' || end.kind === 'unreadable' || end.kind === 'too-long';
  return isProblem ? { kind: 'interrupted', incomplete: true } : { kind: 'interrupted' };
}

export function endRun(run: Run, end: RunEnd): Run {
  return run.end === null ? { ...run, end: endAfter(run.interrupt, end), snapshot: null } : run;
}

/** The end of the stream with no terminal event. */
export const endOfStream = (run: Run): Run => endRun(run, { kind: 'cut' });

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

const sizeOf = (parts: readonly Part[]): number =>
  parts.reduce((size, part) => size + PART_COST + (part.kind === 'text' ? part.text.length : part.name.length + part.args.length + (part.result?.length ?? 0)), 0);

/** The run after `events`. An event after the end has no effect. */
export function applyEvents(run: Run, events: readonly AguiEvent[]): Run {
  if (run.end !== null || events.length === 0) return run;
  let parts = [...run.parts];
  let { interrupt, size, snapshot, unassigned } = run;
  const results = new Map(run.results);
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
        if (tool?.kind !== 'tool') {
          // It has no place on the page, unless the last snapshot has its call.
          results.set(event.callId, { content: event.content, id: event.messageId });
          size += PART_COST + event.content.length;
          break;
        }
        parts[at] = { ...tool, result: event.content, resultId: event.messageId };
        size += event.content.length;
        break;
      }
      case 'interrupt':
        interrupt = true;
        break;
      case 'snapshot':
        snapshot = { messages: event.messages, seen: parts.slice() };
        break;
      case 'finished':
        interrupt ||= event.interrupted;
        end = { kind: 'done' };
        if (snapshot !== null) {
          const merged = mergeSnapshot(parts, snapshot, { request: run.request, leftOut: run.leftOut, results });
          ({ unassigned } = merged);
          size = sizeOf(merged.parts);
          if (size <= MAX_RUN_CHARS) parts = [...merged.parts];
          else end = { kind: 'too-long' };
        }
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
  return { ...run, parts, interrupt, size, results, end: end === null ? null : endAfter(interrupt, end), unassigned, snapshot: end === null ? snapshot : null };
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

/** The run is over, and the next request does not hold its question. */
export const isLeftOut = (run: Run): boolean => run.end !== null && !isInHistory(run);

/** The questions that the next request does not hold, but that the agent can have. */
export const leftOutMessages = (runs: readonly Run[]): HistoryMessage[] =>
  runs
    .filter((run) => isLeftOut(run) && (run.end?.kind !== 'refused' || MAY_HAVE_MESSAGE.has(run.end.failure.code)))
    .map((run) => ({ id: `${run.id}-user`, role: 'user', content: wellFormed(run.question) }));

/** The text of the field after a new state of the last run. A question that is left out goes back, but never over a text of the person. */
export const draftAfter = (draft: string, run: Run): string => (draft === '' && isLeftOut(run) ? run.question : draft);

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
