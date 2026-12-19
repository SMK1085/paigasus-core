// SPDX-License-Identifier: Apache-2.0
'use client';

// The user picker of "Add member" (SMA-928 spec § 6.2). The browser never calls IAM: `search` and
// `lookup` are the two Server Actions. The form still posts `principalPrn`, from a hidden input
// here, so the attach action and IAM's AttachMembership do not change. SMA-930: after a lookup miss, a picker
// with `canInvite` offers the invite. It then posts the hidden `inviteEmail` and NOT `principalPrn`. The
// invite is only ever the email of that miss: any edit, any choice and any mode change drops it.
import { useEffect, useRef, useState, type ReactElement } from 'react';
import { Combobox, Input } from '@paigasus/ui';
import { ErrorReason } from '@paigasus/sdk/errors/types';
import type { lookupUserAction, searchUsersAction } from '../(console)/orgs/actions';
import type { PickerUser } from '../(console)/orgs/commands';
import { formMessage } from './error-copy';

export type UserPickerProps = {
  readonly nodePrn: string;
  readonly canSearchAll: boolean;
  readonly search: typeof searchUsersAction;
  readonly lookup: typeof lookupUserAction;
  /** The id of the PRN text field. The search field is named by its own label (see Combobox). */
  readonly inputId: string;
  /** Called with `true` when the form has a value to post: a chosen user, or the PRN field. */
  readonly onReadyChange?: (ready: boolean) => void;
  /** Default false: a lookup miss shows the plain text and nothing is offered. */
  readonly canInvite?: boolean;
  /** Called with the email that the form posts as an invite, or `null` when there is no invite. */
  readonly onInviteChange?: (email: string | null) => void;
  /** Called with what the form would post now: the invite email, the chosen PRN, the typed PRN, or `''`. */
  readonly onSelectionChange?: (key: string) => void;
};

const EMAIL = /^[^\s@]+@[^\s@]+$/;
const MIN_CHARS = 2;
const DEBOUNCE_MS = 250;
const SEARCH_FAILED = 'The search failed. Try again.';
const FIND_PREFIX = 'find:';
// IAM answers NOT_FOUND for a missing user AND for a node that does not exist. The two answers carry the
// same reason and the same details, so the console cannot tell them apart. The text names both causes.
const NOT_FOUND_TEXT = 'No user has this email, or this organization, team or project no longer exists.';
// With the invite offered, a miss does not claim that the node may be gone: `CreateInvitation` gives the real error then.
const NO_USER_TEXT = 'No user has this email.';

/** The answer to one search. `users` is empty for a refused search: no results, and the email path stays. */
type Answer = { readonly text: string; readonly users: readonly PickerUser[] };

const labelOf = (user: PickerUser): string => `${user.displayName} <${user.email}>`;

export function UserPicker({ nodePrn, canSearchAll, search, lookup, inputId, onReadyChange, canInvite = false, onInviteChange, onSelectionChange }: UserPickerProps): ReactElement {
  const [mode, setMode] = useState<'search' | 'prn'>('search');
  const [chosen, setChosen] = useState<PickerUser | null>(null);
  const [text, setText] = useState('');
  // The raw text of the box, as typed. `text` is the trimmed copy that the search uses.
  const [inputText, setInputText] = useState('');
  const [answer, setAnswer] = useState<Answer | null>(null);
  const [message, setMessage] = useState<string | null>(null);
  // The email of a lookup miss that the form can post as an invite. It is the trimmed text that the admin saw.
  const [invite, setInvite] = useState<string | null>(null);
  // The PRN field is uncontrolled. This copy only feeds `onSelectionChange`.
  const [prnText, setPrnText] = useState('');
  // Each typed draft takes the next number. An answer whose number is not the latest is dropped.
  const sequenceRef = useRef(0);
  // Each typed draft, each selection and each mode change takes the next number. A lookup answer whose
  // number is not the latest is dropped, so a late lookup cannot replace a later choice.
  const intentRef = useRef(0);
  const timerRef = useRef<ReturnType<typeof setTimeout> | null>(null);

  useEffect(
    () => () => {
      if (timerRef.current !== null) clearTimeout(timerRef.current);
    },
    [],
  );

  // Invites went away (a refresh lost the role read): drop the invite, so no hidden `inviteEmail` and no ready state stay.
  if (!canInvite && invite !== null) setInvite(null);
  // The form posts a value only for a chosen user, an invite, or in PRN mode (the PRN field is `required`).
  const ready = mode === 'prn' || chosen !== null || invite !== null;
  useEffect(() => {
    onReadyChange?.(ready);
  }, [ready, onReadyChange]);
  useEffect(() => {
    onInviteChange?.(invite);
  }, [invite, onInviteChange]);
  const selectionKey = mode === 'prn' ? prnText : (invite ?? chosen?.prn ?? '');
  useEffect(() => {
    onSelectionChange?.(selectionKey);
  }, [selectionKey, onSelectionChange]);

  // A choice ends the search: a pending debounce never fires, and a search in flight is dropped.
  function cancelPendingSearch(): void {
    sequenceRef.current += 1;
    if (timerRef.current !== null) {
      clearTimeout(timerRef.current);
      timerRef.current = null;
    }
  }

  function onSearchChange(next: string): void {
    const trimmed = next.trim();
    setInputText(next);
    setText(trimmed);
    setMessage(null);
    setInvite(null);
    // A draft that no longer equals the chosen user's label drops the choice, so the hidden
    // `principalPrn` cannot post the old user. The label itself (set on a selection) keeps it.
    setChosen((current) => (current !== null && labelOf(current) !== trimmed ? null : current));
    sequenceRef.current += 1;
    intentRef.current += 1;
    const mine = sequenceRef.current;
    if (timerRef.current !== null) clearTimeout(timerRef.current);
    if (trimmed.length < MIN_CHARS) {
      setAnswer(null);
      return;
    }
    timerRef.current = setTimeout(() => {
      search(nodePrn, trimmed, canSearchAll).then(
        (result) => {
          if (sequenceRef.current !== mine) return;
          if (result.ok) {
            setAnswer({ text: trimmed, users: result.value });
            return;
          }
          setAnswer({ text: trimmed, users: [] });
          // A refused search is not an error for the user: the picker offers the exact-email entry.
          if (result.error.presentation !== 'forbidden') setMessage(formMessage(result.error));
        },
        () => {
          // The call itself failed (network, or a throw). Say so, and do not claim "No results".
          if (sequenceRef.current !== mine) return;
          setAnswer({ text: trimmed, users: [] });
          setMessage(SEARCH_FAILED);
        },
      );
    }, DEBOUNCE_MS);
  }

  function onValueChange(value: string): void {
    intentRef.current += 1;
    const intent = intentRef.current;
    if (value.startsWith(FIND_PREFIX)) {
      const email = value.slice(FIND_PREFIX.length);
      setMessage(null);
      setInvite(null);
      lookup(nodePrn, email).then(
        (result) => {
          if (intentRef.current !== intent) return;
          if (result.ok) {
            cancelPendingSearch();
            setChosen(result.value);
            setInputText(labelOf(result.value));
            setAnswer(null);
          } else if (result.error.reason === ErrorReason.NOT_FOUND || result.error.presentation === 'not-found') {
            if (canInvite) setInvite(email);
            else setMessage(NOT_FOUND_TEXT);
          } else {
            setMessage(formMessage(result.error));
          }
        },
        () => {
          if (intentRef.current !== intent) return;
          setMessage('The lookup failed. Try again.');
        },
      );
      return;
    }
    const picked = answer?.users.find((user) => user.prn === value);
    if (picked !== undefined) {
      cancelPendingSearch();
      setMessage(null);
      setInvite(null);
      setChosen(picked);
      setInputText(labelOf(picked));
    }
  }

  if (mode === 'prn') {
    return (
      <div className="flex flex-col gap-1">
        <Input id={inputId} name="principalPrn" required autoComplete="off" onChange={(event) => setPrnText(event.target.value)} />
        <button
          type="button"
          className="self-start text-sm underline"
          onClick={() => {
            intentRef.current += 1;
            setMode('search');
          }}
        >
          Search for a user
        </button>
      </div>
    );
  }

  const users = answer?.users ?? [];
  const items = users.map((user) => ({ value: user.prn, label: labelOf(user) }));
  if (chosen !== null && !items.some((item) => item.value === chosen.prn)) items.push({ value: chosen.prn, label: labelOf(chosen) });
  if (answer !== null && answer.text === text && EMAIL.test(text) && !users.some((user) => user.email.toLowerCase() === text.toLowerCase()))
    items.push({ value: `${FIND_PREFIX}${text}`, label: `Find ${text}` });

  return (
    <div className="flex flex-col gap-1">
      {/* An invite posts the email and no principal: the two hidden fields are never in the form together. */}
      {invite === null ? <input type="hidden" name="principalPrn" value={chosen?.prn ?? ''} /> : <input type="hidden" name="inviteEmail" value={invite} />}
      <Combobox
        items={items}
        value={chosen?.prn ?? ''}
        search={inputText}
        onValueChange={onValueChange}
        onSearchChange={onSearchChange}
        filter={false}
        label="User"
        placeholder="Search by name or email"
        emptyMessage={text.length < MIN_CHARS ? 'Type at least 2 characters.' : message === SEARCH_FAILED ? 'No results to show.' : 'No results found.'}
      />
      {message === null ? null : (
        <p role="alert" className="text-destructive text-sm">
          {message}
        </p>
      )}
      {invite === null ? null : (
        <>
          <p role="status" className="text-sm">
            {NO_USER_TEXT}
          </p>
          <label className="flex items-center gap-2 text-sm">
            <input type="radio" checked readOnly />
            Invite {invite}
          </label>
        </>
      )}
      <button
        type="button"
        className="self-start text-sm underline"
        onClick={() => {
          intentRef.current += 1;
          setInvite(null);
          setMode('prn');
        }}
      >
        Enter a PRN
      </button>
    </div>
  );
}
