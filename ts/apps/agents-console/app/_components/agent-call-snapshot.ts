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
// A text that came after the snapshot is not in it, so it does not count. When it has the words of a text of the
// snapshot, it can be the same message or a new one, so that is no guess either.
import type { SnapshotMessage } from './agui-stream';
import type { HistoryMessage, Part, ToolPart } from './agent-call-model';

/** A snapshot, and the parts that the run had when it came. */
export type HeldSnapshot = { readonly messages: readonly SnapshotMessage[] | null; readonly seen: readonly Part[] };

type Answer = Extract<SnapshotMessage, { role: 'assistant' }>;
type Merged = { readonly parts: readonly Part[]; readonly unassigned: boolean };

/** The index of the question of this run, or -1. */
function questionIndex(messages: readonly SnapshotMessage[], request: readonly HistoryMessage[], leftOut: readonly HistoryMessage[]): number {
  const known = [...leftOut, ...request];
  let at = messages.length - 1;
  while (at >= 0 && messages[at]?.role !== 'user') at -= 1;
  const asked = messages[at];
  const question = request.at(-1);
  if (asked === undefined || question === undefined) return -1;
  if (asked.id === question.id) return at;
  if (asked.content !== question.content || (asked.id !== null && known.some((message) => message.id === asked.id))) return -1;
  // The person can send the same text again. A snapshot from before the question then ends with the older one.
  const count = (list: readonly { readonly role: string; readonly content?: string }[]): number => list.filter((message) => message.role === 'user' && message.content === question.content).length;
  return count(messages) >= count(known) ? at : -1;
}

/** `more` is the text that the snapshot has after the streamed one. */
type FoundText = { readonly at: number; readonly more: string; readonly differs: boolean };

/**
 * The streamed part of each text of the snapshot. `open` holds the streamed texts that have no partner: the index
 * of the part, and its text. `unclear` holds the texts whose words came again after the snapshot. When the partner is only the start of a part, the rest of that part stays open.
 */
function matchTexts(
  parts: readonly Part[],
  answers: readonly Answer[],
  seen: readonly Part[],
): { readonly found: ReadonlyMap<Answer, FoundText>; readonly open: ReadonlyMap<number, string>; readonly unclear: ReadonlySet<Answer> } {
  const found = new Map<Answer, FoundText>();
  const open = new Map<number, string>();
  const unclear = new Set<Answer>();
  const byId = new Map<string, { readonly at: number[]; next: number; readonly words: Map<string, number[]> }>();
  parts.forEach((part, at) => {
    if (part.kind !== 'text' || part.text === '') return;
    open.set(at, part.text);
    if (part.messageId === null) return;
    const known = byId.get(part.messageId) ?? { at: [], next: 0, words: new Map<string, number[]>() };
    byId.set(part.messageId, known);
    known.at.push(at);
    const same = known.words.get(part.text.trim());
    if (same === undefined) known.words.set(part.text.trim(), [at]);
    else same.push(at);
  });
  const texts = answers.filter((answer) => answer.content !== '');
  for (const answer of texts) {
    const known = answer.id === null ? undefined : byId.get(answer.id);
    if (known === undefined) continue;
    // The last one stays: a snapshot can have a message two times.
    const same = known.words.get(answer.content.trim());
    const whole = same !== undefined && same.length > 1 ? same.shift() : same?.[0];
    if (whole !== undefined) {
      open.delete(whole);
      found.set(answer, { at: whole, more: '', differs: false });
      continue;
    }
    // Follow the message through the open parts with its id.
    const last = known.at.at(-1) ?? 0;
    const { content } = answer;
    let end = 0;
    let match: FoundText | null = null;
    let index = known.next;
    for (; index < known.at.length && match === null; index += 1) {
      const at = known.at[index] ?? last;
      const text = open.get(at);
      if (text === undefined) continue;
      if (content.startsWith(text, end)) {
        end += text.length;
        open.delete(at);
        if (end === content.length) match = { at, more: '', differs: false };
        continue;
      }
      const isStart = text.startsWith(content.slice(end));
      if (isStart) open.set(at, text.slice(content.length - end));
      match = { at, more: '', differs: !isStart };
      break;
    }
    // A form of its own: no other text can be the partner of these parts.
    if (match?.differs === true) for (; index < known.at.length; index += 1) open.delete(known.at[index] ?? last);
    known.next = index;
    found.set(answer, match ?? (end > 0 ? { at: last, more: content.slice(end), differs: false } : { at: last, more: '', differs: true }));
  }
  // From here on, only the text that came before the snapshot counts.
  const later = new Set<string>();
  for (const [at, text] of open) {
    const full = parts[at];
    const before = seen[at];
    if (before === undefined) later.add(text.trim());
    const added = (full?.kind === 'text' ? full.text.length : 0) - (before?.kind === 'text' ? before.text.length : 0);
    const old = text.slice(0, Math.max(0, text.length - added));
    if (old.trim() === '') open.delete(at);
    else open.set(at, old);
  }
  const byText = new Map<string, number[]>();
  // From the end, so that `pop` gives the first one.
  for (const [at, text] of [...open].reverse()) {
    const same = byText.get(text.trim());
    if (same === undefined) byText.set(text.trim(), [at]);
    else same.push(at);
  }
  for (const answer of texts) {
    if (found.has(answer)) continue;
    const at = byText.get(answer.content.trim())?.pop();
    if (at === undefined) {
      if (later.has(answer.content.trim())) unclear.add(answer);
      continue;
    }
    open.delete(at);
    found.set(answer, { at, more: '', differs: false });
  }
  return { found, open, unclear };
}

/** The snapshot does not have the question of this run, so nothing in it can show as new. */
function withoutQuestion(parts: readonly Part[], messages: readonly SnapshotMessage[], request: readonly HistoryMessage[]): Merged {
  const answers = messages.filter((message) => message.role === 'assistant').filter((answer) => answer.content !== '');
  if (!parts.some((part) => part.kind === 'text' && part.text !== '')) return { parts, unassigned: answers.length > 0 };
  // The agent streamed an answer. The page says that a part can be missing only for a text that it does not know.
  const { found } = matchTexts(parts, answers, parts);
  const ids = new Set(request.map((message) => message.id));
  const texts = new Set(request.map((message) => message.content?.trim()));
  return { parts, unassigned: answers.some((answer) => !found.has(answer) && !(answer.id !== null && ids.has(answer.id)) && !texts.has(answer.content.trim())) };
}

type Call = Answer['calls'][number];
/** `at` is the streamed part of a call. `isClear` is false when the page cannot tell which one is streamed. */
type CallPair = { readonly at: number | null; readonly result: LooseResult | null; readonly isClear: boolean };
const NO_PAIR: CallPair = { at: null, result: null, isClear: true };

/** The streamed part and the result of each call of the snapshot. An agent can use one id for more calls: then the order counts. */
function pairCalls(parts: readonly Part[], messages: readonly SnapshotMessage[], streamedResults: ReadonlyMap<string, LooseResult>): ReadonlyMap<Call, CallPair> {
  const streamed = new Map<string, number[]>();
  parts.forEach((part, at) => {
    if (part.kind !== 'tool') return;
    const same = streamed.get(part.callId);
    if (same === undefined) streamed.set(part.callId, [at]);
    else same.push(at);
  });
  const made = new Map<string, { readonly call: Call; result: LooseResult | null }[]>();
  for (const message of messages) {
    // A result belongs to the call before it, so the id of its message does not matter.
    if (message.role === 'tool') {
      const last = made.get(message.callId)?.at(-1);
      if (last !== undefined) last.result ??= message;
    } else if (message.role === 'assistant')
      for (const call of message.calls) {
        const same = made.get(call.id);
        if (same === undefined) made.set(call.id, [{ call, result: null }]);
        else same.push({ call, result: null });
      }
  }
  const pairs = new Map<Call, CallPair>();
  for (const [id, same] of made) {
    const last = same.at(-1);
    if (last !== undefined) last.result = streamedResults.get(id) ?? last.result;
    const at = streamed.get(id) ?? [];
    same.forEach(({ call, result }, index) => pairs.set(call, { at: at[index] ?? null, result, isClear: at.length === 0 }));
  }
  return pairs;
}

/** One text or one call of the snapshot. `at` is its streamed part, and `made` is a new part. */
type Item = { readonly message: number; readonly at: number | null; readonly made: Part | null };

/** What `mergeSnapshot` needs of a run. */
export type SnapshotOf = {
  readonly request: readonly HistoryMessage[];
  /** The questions before this run that the request does not hold. The agent can have them. */
  readonly leftOut: readonly HistoryMessage[];
  /** The streamed results whose call was not streamed. */
  readonly results: ReadonlyMap<string, LooseResult>;
};
export type LooseResult = { readonly content: string; readonly id: string | null };

export function mergeSnapshot(parts: readonly Part[], { messages, seen }: HeldSnapshot, { request, leftOut, results: streamedResults }: SnapshotOf): Merged {
  if (messages === null) return { parts, unassigned: true };
  const question = questionIndex(messages, request, leftOut);
  if (question === -1) return withoutQuestion(parts, messages, request);

  const sent = new Set(request.map((message) => message.id));
  const isSent = (id: string | null): boolean => id !== null && sent.has(id);
  const after = messages.slice(question + 1);
  const answers = after.filter((message) => message.role === 'assistant');
  const { found, open, unclear } = matchTexts(parts, answers, seen);
  const calls = pairCalls(parts, after, streamedResults);
  const inSnapshot = new Set(answers.flatMap((answer) => answer.calls.map((call) => call.id)));
  const textIsOpen = open.size > 0;
  const callIsOpen = parts.some((part, at) => at < seen.length && part.kind === 'tool' && !inSnapshot.has(part.callId));

  let unassigned = false;
  const next = [...parts];
  const items: Item[] = [];
  /** The message of the snapshot that a streamed group belongs to. */
  const owners = new Map<number, number>();
  answers.forEach((answer, message) => {
    const text = found.get(answer);
    const group = text === undefined ? undefined : parts[text.at]?.group;
    if (group !== undefined && !owners.has(group)) owners.set(group, message);
  });
  answers.forEach((answer, message) => {
    const { id: messageId, content } = answer;
    const text = found.get(answer);
    const isNewText = text === undefined && content !== '' && !textIsOpen && !unclear.has(answer) && !isSent(messageId);
    // The parts of one message are one group. A negative number is a group that the stream does not have.
    const own = -1 - message;
    let home = text === undefined ? null : (parts[text.at]?.group ?? null);
    if (isNewText) home = own;
    if (text !== undefined) {
      if (text.more !== '' && !textIsOpen) {
        const streamed = next[text.at];
        if (streamed?.kind === 'text') next[text.at] = { ...streamed, text: streamed.text + text.more };
      } else if (text.more !== '' || text.differs) unassigned = true;
      items.push({ message, at: text.at, made: null });
    } else if (isNewText) items.push({ message, at: null, made: { kind: 'text', key: 0, group: own, messageId, text: content } });
    else if (content !== '') unassigned = true;

    // First the streamed calls, because they can give the group of the new ones.
    for (const call of answer.calls) {
      const { at, result } = calls.get(call) ?? NO_PAIR;
      const streamed = at === null ? undefined : next[at];
      if (at === null || streamed?.kind !== 'tool') continue;
      const { group } = streamed;
      const owner = owners.get(group);
      // The stream can put the calls of two messages into one group. The snapshot keeps them apart.
      const moves = group !== home && (isNewText || (owner !== undefined && owner !== message));
      if (!moves) owners.set(group, message);
      home ??= moves ? own : group;
      const whole: ToolPart = { ...streamed, args: streamed.args === '' ? call.args : streamed.args, ...(moves ? { group: home, messageId: messageId ?? streamed.messageId } : {}) };
      next[at] = result === null || streamed.result !== null ? whole : { ...whole, result: result.content, resultId: result.id };
    }
    for (const call of answer.calls) {
      const { at, result, isClear } = calls.get(call) ?? NO_PAIR;
      if (at !== null) items.push({ message, at, made: null });
      else if (!isClear || callIsOpen || isSent(messageId)) unassigned = true;
      else {
        home ??= own;
        items.push({
          message,
          at: null,
          made: { kind: 'tool', key: 0, group: home, messageId, callId: call.id, name: call.name, args: call.args, result: result?.content ?? null, resultId: result?.id ?? null },
        });
      }
    }
  });
  return { parts: inOrder(next, items, seen.length), unassigned };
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
