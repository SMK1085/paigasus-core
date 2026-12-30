// SPDX-License-Identifier: Apache-2.0
//
// The bulk-replay form of /iam/dead-letters (SMA-661 spec § 6.2–§ 6.4). CLIENT component. It sits
// under the filter form, and it is BOUND to the filter (D1): it shows the scope as read-only text and
// posts it as three hidden fields, so the operator cannot type a second, unseen scope. The operator
// types only the row budget. The binding is a user-interface convention, not a server-enforced
// property (R7): a Root caller can post any scope.
//
// The budget and the hidden scope are inside ONE <form>: the confirm dialog reads its FormData. The
// budget is CONTROLLED state, because the confirmation names it (AC 2), and the button stays disabled
// until it is a whole number from 1 to the ceiling. The dialog stays open until the answer arrives,
// and the answer shows in the frame's result region. The form hands its FormData to the frame's runner, as every row
// control does; it never uses useActionState, because the frame owns the only result region.
'use client';

import { useRef, useState, type ReactElement } from 'react';
import { Button, ConfirmDialog, Field, Input } from '@paigasus/ui';
import { useRunner } from './dead-letters-frame';
import { MAX_ROWS_PATTERN } from './max-rows';

/** The scope of a bulk replay: the list filter as CANONICAL values. '' is no filter. */
export type BulkReplayScope = { readonly eventType: string; readonly parkedFrom: string; readonly parkedTo: string };

/** § 6.4 point 3. `50` is lib/paging.ts's PAGE_SIZE, which a client module cannot import; a unit test holds the two equal. */
const BEYOND_THE_PAGE = 'The scope can hold events this page does not show. A page holds 50 events, and the budget can be larger.';

/** § 6.4 point 4: the two risks (R1, R2). */
const BULK_RISKS =
  'A replay can publish an event a second time when the broker deduplication window has passed. A cancelled or timed-out request can leave an unknown number of events already replayed; running it again is safe, because a replayed event is no longer parked.';

/** § 6.4 point 5 (fact 7): a row with no parked_at never satisfies a time bound. */
const NO_PARKED_TIME = 'An event with no parked time is not in this scope.';

/** § 6.4 point 2 and D5: an empty scope is allowed, and it is named in words. */
const EVERY_PARKED_EVENT = 'The scope is EVERY parked event: no event type and no parked-time window.';

function eventWords(eventType: string): string {
  return eventType === '' ? 'any event type' : `event type ${eventType}`;
}

/** The window in words. Both bounds are inclusive (fact 8); an absent bound is named as absent. */
function windowWords(scope: BulkReplayScope): string {
  if (scope.parkedFrom !== '' && scope.parkedTo !== '') return `parked from ${scope.parkedFrom} to ${scope.parkedTo}, both bounds included`;
  if (scope.parkedFrom !== '') return `parked from ${scope.parkedFrom}, the bound included, with no end`;
  if (scope.parkedTo !== '') return `parked up to ${scope.parkedTo}, the bound included, with no start`;
  return 'any parked time';
}

/** § 6.3: the read-only scope line above the budget. */
export function bulkReplayScopeText(scope: BulkReplayScope): string {
  if (scope.parkedFrom === '' && scope.parkedTo === '') return `Scope: ${eventWords(scope.eventType)}, any parked time`;
  return `Scope: ${eventWords(scope.eventType)}, parked ${scope.parkedFrom === '' ? '(no start)' : scope.parkedFrom} → ${scope.parkedTo === '' ? '(no end)' : scope.parkedTo}`;
}

/**
 * § 6.4: the confirmation. It names the budget EXACTLY (AC 2): the form refused every value IAM would
 * clamp. Then the scope in words, that the scope reaches past the page, the two risks, and the NULL
 * blind spot when either bound is set.
 */
export function bulkReplayConfirmation(input: BulkReplayScope & { readonly maxRows: number }): string {
  const windowed = input.parkedFrom !== '' || input.parkedTo !== '';
  const budget = `Replay up to ${String(input.maxRows)} parked ${input.maxRows === 1 ? 'event' : 'events'}.`;
  const scope = input.eventType === '' && !windowed ? EVERY_PARKED_EVENT : `Scope: ${eventWords(input.eventType)}, ${windowWords(input)}.`;
  return [budget, scope, BEYOND_THE_PAGE, BULK_RISKS, ...(windowed ? [NO_PARKED_TIME] : [])].join(' ');
}

/** The budget the operator typed, or null while the first button must stay disabled (§ 6.4). */
export function maxRowsOf(raw: string, ceiling: number): number | null {
  const value = raw.trim();
  if (!MAX_ROWS_PATTERN.test(value)) return null;
  const rows = Number(value);
  return rows >= 1 && rows <= ceiling ? rows : null;
}

/** `ceiling` is MAX_BULK_REPLAY_ROWS: the page passes it, because @paigasus/console-core is server-only. */
export function BulkReplayForm({ scope, ceiling }: { readonly scope: BulkReplayScope; readonly ceiling: number }): ReactElement {
  const runner = useRunner();
  const [maxRows, setMaxRows] = useState('');
  const [open, setOpen] = useState(false);
  const formRef = useRef<HTMLFormElement>(null);
  const rows = maxRowsOf(maxRows, ceiling);

  function confirm(): void {
    if (formRef.current === null) return;
    runner.runBulk(new FormData(formRef.current), () => setOpen(false));
  }

  return (
    <section aria-labelledby="dead-letters-bulk-heading" className="bg-card rounded-pgs flex flex-col gap-2 border p-4">
      <h2 id="dead-letters-bulk-heading" className="text-lg font-semibold">
        Bulk replay
      </h2>
      <p className="text-sm">{bulkReplayScopeText(scope)}</p>
      {/* Enter in the budget input submits a form with one text input. Only the dialog may run the action. */}
      <form ref={formRef} aria-label="Bulk replay" className="flex flex-col gap-2" onSubmit={(event) => event.preventDefault()}>
        <input type="hidden" name="eventType" value={scope.eventType} />
        <input type="hidden" name="parkedFrom" value={scope.parkedFrom} />
        <input type="hidden" name="parkedTo" value={scope.parkedTo} />
        <Field label="Max rows" htmlFor="dead-letters-max-rows" description={`Enter a whole number from 1 to ${String(ceiling)}.`}>
          <Input
            required
            name="maxRows"
            value={maxRows}
            inputMode="numeric"
            autoComplete="off"
            onChange={(event) => {
              setMaxRows(event.target.value);
            }}
          />
        </Field>
      </form>
      <ConfirmDialog
        open={open}
        onOpenChange={setOpen}
        trigger={<Button disabled={runner.busy || rows === null}>Bulk replay…</Button>}
        title="Bulk replay"
        description={rows === null ? '' : bulkReplayConfirmation({ ...scope, maxRows: rows })}
        confirmLabel="Confirm bulk replay"
        tone="primary"
        pending={runner.busy}
        onConfirm={confirm}
      />
    </section>
  );
}
