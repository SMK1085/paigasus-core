// SPDX-License-Identifier: Apache-2.0
//
// The parts of a run together with the last MESSAGES_SNAPSHOT of the agent (SMA-1127). CLIENT-SAFE and pure.
//
// A snapshot holds the whole thread. An agent can send some or all of its messages only there. The rules:
//
// WHAT IS OF THIS RUN. Only the messages after the LAST message of a person, and only when that message is the
// question of this run. A message that was in the request is never new.
//
// WHAT IS NEW. A text is known when a streamed text has the same id, or the same words (an agent can use other
// ids in the snapshot). A call is known when a streamed call has the same id. Each other one is new, and it goes
// to its place in the order of the snapshot.
//
// NO GUESS. When a text stays with no partner on BOTH sides, the one can be a changed form of the other. Then
// the page adds no text, and `unassigned` says that a part can be missing. The same rule holds for the calls.
// A part that came after the snapshot is not in it, so it does not count.
import type { SnapshotMessage } from './agui-stream';
import type { HistoryMessage, Part, ToolPart } from './agent-call-model';

/** A snapshot, and the number of the parts that the run had when it came. */
export type HeldSnapshot = { readonly messages: readonly SnapshotMessage[] | null; readonly seen: number };

type Answer = Extract<SnapshotMessage, { role: 'assistant' }>;
type Merged = { readonly parts: readonly Part[]; readonly unassigned: boolean };

/** The index of the question of this run, or -1. */
function questionIndex(messages: readonly SnapshotMessage[], request: readonly HistoryMessage[]): number {
  let at = messages.length - 1;
  while (at >= 0 && messages[at]?.role !== 'user') at -= 1;
  const asked = messages[at];
  const question = request.at(-1);
  if (asked === undefined || question === undefined) return -1;
  if (asked.id === question.id) return at;
  if (asked.content !== question.content || (asked.id !== null && request.some((message) => message.id === asked.id))) return -1;
  // The person can send the same text again. A snapshot from before the question then ends with the older one.
  const count = (list: readonly { readonly role: string; readonly content?: string }[]): number => list.filter((message) => message.role === 'user' && message.content === question.content).length;
  return count(messages) >= count(request) ? at : -1;
}

type FoundText = { readonly at: number; readonly text: string; readonly differs: boolean };

/** The streamed part of each text of the snapshot, and the streamed texts that have no partner. */
function matchTexts(parts: readonly Part[], answers: readonly Answer[]): { readonly found: ReadonlyMap<Answer, FoundText>; readonly open: ReadonlySet<number> } {
  const found = new Map<Answer, FoundText>();
  const open = new Set<number>();
  const byId = new Map<string, { text: string; last: number; readonly at: number[]; readonly single: Map<string, number> }>();
  parts.forEach((part, at) => {
    if (part.kind !== 'text' || part.text === '') return;
    open.add(at);
    if (part.messageId === null) return;
    const known = byId.get(part.messageId);
    if (known === undefined) byId.set(part.messageId, { text: part.text, last: at, at: [at], single: new Map([[part.text.trim(), at]]) });
    else {
      known.text += part.text;
      known.last = at;
      known.at.push(at);
      known.single.set(part.text.trim(), at);
    }
  });
  const texts = answers.filter((answer) => answer.content !== '');
  for (const answer of texts) {
    const known = answer.id === null ? undefined : byId.get(answer.id);
    if (known === undefined) continue;
    for (const at of known.at.splice(0)) open.delete(at);
    const single = known.single.get(answer.content.trim());
    const streamed = parts[single ?? known.last];
    const text = streamed?.kind === 'text' ? streamed.text : '';
    if (single !== undefined || known.text.startsWith(answer.content)) found.set(answer, { at: single ?? known.last, text, differs: false });
    else if (answer.content.startsWith(known.text)) {
      // The agent streamed only the start of this message.
      found.set(answer, { at: known.last, text: text + answer.content.slice(known.text.length), differs: false });
      known.text = answer.content;
    } else found.set(answer, { at: known.last, text, differs: true });
  }
  const byText = new Map<string, number[]>();
  // From the end, so that `pop` gives the first one.
  for (const at of [...open].reverse()) {
    const part = parts[at];
    if (part?.kind !== 'text') continue;
    const same = byText.get(part.text.trim());
    if (same === undefined) byText.set(part.text.trim(), [at]);
    else same.push(at);
  }
  for (const answer of texts) {
    if (found.has(answer)) continue;
    const at = byText.get(answer.content.trim())?.pop();
    const part = at === undefined ? undefined : parts[at];
    if (at === undefined || part?.kind !== 'text') continue;
    open.delete(at);
    found.set(answer, { at, text: part.text, differs: false });
  }
  return { found, open };
}

/** The snapshot does not have the question of this run, so nothing in it can show as new. */
function withoutQuestion(parts: readonly Part[], messages: readonly SnapshotMessage[], request: readonly HistoryMessage[]): Merged {
  const answers = messages.filter((message) => message.role === 'assistant').filter((answer) => answer.content !== '');
  if (!parts.some((part) => part.kind === 'text' && part.text !== '')) return { parts, unassigned: answers.length > 0 };
  // The agent streamed an answer. The page says that a part can be missing only for a text that it does not know.
  const { found } = matchTexts(parts, answers);
  const ids = new Set(request.map((message) => message.id));
  const texts = new Set(request.map((message) => message.content?.trim()));
  return { parts, unassigned: answers.some((answer) => !found.has(answer) && !(answer.id !== null && ids.has(answer.id)) && !texts.has(answer.content.trim())) };
}

/** One text or one call of the snapshot. `at` is its streamed part, and `made` is a new part. */
type Item = { readonly message: number; readonly at: number | null; readonly made: Part | null };

export function mergeSnapshot(parts: readonly Part[], { messages, seen }: HeldSnapshot, request: readonly HistoryMessage[]): Merged {
  if (messages === null) return { parts, unassigned: true };
  const question = questionIndex(messages, request);
  if (question === -1) return withoutQuestion(parts, messages, request);

  const sent = new Set(request.map((message) => message.id));
  const isSent = (id: string | null): boolean => id !== null && sent.has(id);
  const after = messages.slice(question + 1);
  const answers = after.filter((message) => message.role === 'assistant');
  const results = new Map(after.flatMap((message) => (message.role === 'tool' && !isSent(message.id) ? [[message.callId, message] as const] : [])));
  const { found, open } = matchTexts(parts, answers);
  const calls = new Map(parts.flatMap((part, at) => (part.kind === 'tool' ? [[part.callId, at] as const] : [])));
  const inSnapshot = new Set(answers.flatMap((answer) => answer.calls.map((call) => call.id)));
  const textIsOpen = [...open].some((at) => at < seen);
  const callIsOpen = parts.some((part, at) => at < seen && part.kind === 'tool' && !inSnapshot.has(part.callId));

  let unassigned = false;
  const next = [...parts];
  const items: Item[] = [];
  answers.forEach((answer, message) => {
    const { id: messageId, content } = answer;
    // The parts of one message are one group. A negative number is a group that the stream does not have.
    const known = answer.calls.map((call) => calls.get(call.id)).find((at) => at !== undefined);
    const text = found.get(answer);
    const home = parts[text?.at ?? known ?? -1]?.group;
    const group = home ?? -1 - message;
    if (text !== undefined) {
      const streamed = next[text.at];
      if (streamed?.kind === 'text') next[text.at] = { ...streamed, text: text.text };
      if (text.differs) unassigned = true;
      items.push({ message, at: text.at, made: null });
    } else if (content !== '') {
      if (textIsOpen || isSent(messageId)) unassigned = true;
      else items.push({ message, at: null, made: { kind: 'text', key: 0, group, messageId, text: content } });
    }
    for (const call of answer.calls) {
      const at = calls.get(call.id);
      const result = results.get(call.id);
      const streamed = at === undefined ? undefined : next[at];
      if (at !== undefined && streamed?.kind === 'tool') {
        const whole: ToolPart = { ...streamed, args: streamed.args === '' ? call.args : streamed.args };
        next[at] = whole.result === null && result !== undefined ? { ...whole, result: result.content, resultId: result.id } : whole;
        items.push({ message, at, made: null });
      } else if (callIsOpen || isSent(messageId)) unassigned = true;
      else
        items.push({
          message,
          at: null,
          made: { kind: 'tool', key: 0, group, messageId, callId: call.id, name: call.name, args: call.args, result: result?.content ?? null, resultId: result?.id ?? null },
        });
    }
  });
  return { parts: inOrder(next, items, seen), unassigned };
}

/**
 * Puts each new part into the streamed ones: after the part before it of the same message, else before the next
 * part of the snapshot that was streamed, else after all parts that came before the snapshot.
 */
function inOrder(parts: readonly Part[], items: readonly Item[], seen: number): readonly Part[] {
  const following: number[] = [];
  let streamedNext = -1;
  for (let at = items.length - 1; at >= 0; at -= 1) {
    following[at] = streamedNext;
    streamedNext = items[at]?.at ?? streamedNext;
  }
  const slots = new Map<number, Part[]>();
  let slot = 0;
  let message = -1;
  items.forEach((item, at) => {
    const isSame = item.message === message;
    message = item.message;
    if (item.at !== null) slot = item.at + 1;
    else if (item.made !== null) {
      const before = following[at] ?? -1;
      if (!isSame) slot = before === -1 ? Math.max(slot, seen) : before;
      const there = slots.get(slot);
      if (there === undefined) slots.set(slot, [item.made]);
      else there.push(item.made);
    }
  });
  const groups = new Map<number, number>();
  const all: Part[] = [];
  for (let at = 0; at <= parts.length; at += 1) {
    const part = parts[at];
    all.push(...(slots.get(at) ?? []), ...(part === undefined ? [] : [part]));
  }
  return all.map((part, key) => {
    const group = groups.get(part.group) ?? groups.size;
    groups.set(part.group, group);
    return { ...part, key, group };
  });
}
