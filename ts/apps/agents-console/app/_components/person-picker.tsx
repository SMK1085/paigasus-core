// SPDX-License-Identifier: Apache-2.0
'use client';

// The search for one person of the organization (SMA-1073). The rules are those of the user picker of the
// IAM console: a search starts after a pause, it needs two characters, and a late answer goes nowhere. The
// browser never calls IAM: `search` is a Server Action.
import { useEffect, useRef, useState, type ReactElement } from 'react';
import { Combobox } from '@paigasus/ui';
import type { Person } from '../(console)/orgs/[org]/agents/external/access/access-state';
import type { searchPeopleAction } from '../(console)/orgs/[org]/agents/external/access/actions';
import { ACCESS_FORM_COPY } from './agent-access-copy';
import { PRESENTATION_COPY } from './error-copy';
import { withoutBidi } from './untrusted';

const MIN_CHARS = 2;
const DEBOUNCE_MS = 250;

/** `Ann Lee <ann@example.com>`, or the one text that IAM has. */
export function personLabel(person: Person): string {
  const name = withoutBidi(person.name).trim();
  const email = withoutBidi(person.email).trim();
  if (name === '' || name === email) return email === '' ? person.prn : email;
  return email === '' ? name : `${name} <${email}>`;
}

export type PersonPickerProps = {
  readonly orgId: string;
  readonly search: typeof searchPeopleAction;
  readonly chosen: Person | null;
  readonly onChoose: (person: Person | null) => void;
};

export function PersonPicker({ orgId, search, chosen, onChoose }: PersonPickerProps): ReactElement {
  const [text, setText] = useState(() => (chosen === null ? '' : personLabel(chosen)));
  const [people, setPeople] = useState<readonly Person[]>(chosen === null ? [] : [chosen]);
  /** The text in the empty list. */
  const [hint, setHint] = useState<string>(ACCESS_FORM_COPY.searchShort);
  const [problem, setProblem] = useState<string | null>(null);
  /** Each typed text and each choice takes the next number. An answer with an older number is dropped. */
  const sequenceRef = useRef(0);
  const timerRef = useRef<ReturnType<typeof setTimeout> | undefined>(undefined);

  useEffect(
    () => () => {
      sequenceRef.current += 1;
      clearTimeout(timerRef.current);
    },
    [],
  );

  const show = (found: readonly Person[], nextHint: string, nextProblem: string | null): void => {
    setPeople(found);
    setHint(nextHint);
    setProblem(nextProblem);
  };

  const change = (next: string): void => {
    setText(next);
    // The old choice is not the text any more, so the form cannot send it.
    onChoose(null);
    clearTimeout(timerRef.current);
    const mine = ++sequenceRef.current;
    const query = next.trim();
    if (query.length < MIN_CHARS) {
      show([], ACCESS_FORM_COPY.searchShort, null);
      return;
    }
    show([], ACCESS_FORM_COPY.searching, null);
    timerRef.current = setTimeout(() => {
      search({ orgId, text: query }).then(
        (answer) => {
          if (sequenceRef.current !== mine) return;
          if (answer.kind === 'ok') show(answer.people, ACCESS_FORM_COPY.searchEmpty, null);
          else if (answer.kind === 'relogin') show([], PRESENTATION_COPY.relogin.title, `${PRESENTATION_COPY.relogin.title}. ${PRESENTATION_COPY.relogin.body}`);
          else {
            const failed = answer.kind === 'forbidden' ? ACCESS_FORM_COPY.searchForbidden : ACCESS_FORM_COPY.searchFailed;
            show([], failed, failed);
          }
        },
        () => {
          if (sequenceRef.current === mine) show([], ACCESS_FORM_COPY.searchFailed, ACCESS_FORM_COPY.searchFailed);
        },
      );
    }, DEBOUNCE_MS);
  };

  return (
    <div className="flex flex-col gap-1">
      <Combobox
        items={people.map((person) => ({ value: person.prn, label: personLabel(person) }))}
        value={chosen?.prn ?? ''}
        search={text}
        filter={false}
        label={ACCESS_FORM_COPY.personField}
        placeholder={ACCESS_FORM_COPY.personPlaceholder}
        emptyMessage={hint}
        onSearchChange={change}
        onValueChange={(prn) => {
          const person = people.find((entry) => entry.prn === prn);
          if (person === undefined) return;
          clearTimeout(timerRef.current);
          sequenceRef.current += 1;
          setText(personLabel(person));
          onChoose(person);
        }}
      />
      <p className="text-muted-foreground text-sm">{ACCESS_FORM_COPY.personHint}</p>
      <div role="status" className="text-sm">
        {problem === null ? null : <p>{problem}</p>}
      </div>
    </div>
  );
}
