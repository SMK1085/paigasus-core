// SPDX-License-Identifier: Apache-2.0
//
// The fields of the dialog "Give access" (SMA-1073): a person, a service account of the list, or a service
// account by its PRN. No state: agent-access.tsx owns the choice.
import { useId, type ReactElement, type ReactNode } from 'react';
import type { Person } from '../(console)/orgs/[org]/agents/external/access/access-state';
import type { searchPeopleAction } from '../(console)/orgs/[org]/agents/external/access/actions';
import type { ServiceAccountChoices } from '../(console)/orgs/[org]/agents/setup-state';
import { ACCESS_FORM_COPY } from './agent-access-copy';
import { PRESENTATION_COPY } from './error-copy';
import { PersonPicker, personLabel } from './person-picker';

export type AccessChoice = { readonly kind: 'person' | 'listed' | 'other'; readonly person: Person | null; readonly listed: string; readonly other: string };
export const NO_ACCESS_CHOICE: AccessChoice = { kind: 'person', person: null, listed: '', other: '' };

type Accounts = readonly { readonly prn: string; readonly name: string }[];
export const accountsOf = (choices: ServiceAccountChoices | null): Accounts => (choices?.kind === 'ok' ? choices.accounts : []);

/** The principal that the choice names, or null. */
export function chosenPrincipal(choice: AccessChoice, accounts: Accounts): { readonly prn: string; readonly name: string } | null {
  if (choice.kind === 'person') return choice.person === null ? null : { prn: choice.person.prn, name: personLabel(choice.person) };
  if (choice.kind === 'listed') return accounts.find((account) => account.prn === choice.listed) ?? null;
  const prn = choice.other.trim();
  return prn === '' ? null : { prn, name: accounts.find((account) => account.prn === prn)?.name ?? prn };
}

const CONTROL_CLASS = 'border-input bg-background text-foreground focus-visible:ring-ring rounded-pgs h-9 w-full border px-3 py-1 text-sm focus-visible:ring-1 focus-visible:outline-hidden';

function accountsNote(choices: ServiceAccountChoices | null): string | null {
  if (choices === null) return ACCESS_FORM_COPY.accountsLoading;
  if (choices.kind === 'ok') return choices.truncated ? ACCESS_FORM_COPY.accountsCut : null;
  if (choices.kind === 'relogin') return `${PRESENTATION_COPY.relogin.title}. ${PRESENTATION_COPY.relogin.body}`;
  return choices.kind === 'forbidden' ? ACCESS_FORM_COPY.accountsForbidden : ACCESS_FORM_COPY.accountsUnavailable;
}

export type AgentAccessFormProps = {
  readonly orgId: string;
  readonly search: typeof searchPeopleAction;
  readonly choice: AccessChoice;
  /** `null` while the list loads. */
  readonly choices: ServiceAccountChoices | null;
  readonly busy: boolean;
  readonly onChange: (change: Partial<AccessChoice>) => void;
};

export function AgentAccessForm({ orgId, search, choice, choices, busy, onChange }: AgentAccessFormProps): ReactElement {
  const id = useId();
  const accounts = accountsOf(choices);
  const note = accountsNote(choices);
  const radio = (kind: AccessChoice['kind'], label: string, select: () => void): ReactNode => (
    <label className="flex items-center gap-2 text-sm">
      <input type="radio" name={id} checked={choice.kind === kind} onChange={select} />
      {label}
    </label>
  );
  return (
    <fieldset className="flex min-w-0 flex-col gap-2" disabled={busy}>
      <legend className="mb-2 text-sm font-medium">{ACCESS_FORM_COPY.legend}</legend>
      {radio('person', ACCESS_FORM_COPY.person, () => {
        onChange({ kind: 'person' });
      })}
      {choice.kind === 'person' ? (
        <PersonPicker
          orgId={orgId}
          search={search}
          chosen={choice.person}
          onChoose={(person) => {
            onChange({ person });
          }}
        />
      ) : null}
      {accounts.length === 0
        ? null
        : radio('listed', ACCESS_FORM_COPY.listed, () => {
            onChange({ kind: 'listed', listed: choice.listed === '' ? (accounts[0]?.prn ?? '') : choice.listed });
          })}
      {choice.kind === 'listed' ? (
        <select
          className={CONTROL_CLASS}
          aria-label={ACCESS_FORM_COPY.listedField}
          value={choice.listed}
          onChange={(event) => {
            onChange({ listed: event.currentTarget.value });
          }}
        >
          {accounts.map((account) => (
            <option key={account.prn} value={account.prn}>
              {account.name}
            </option>
          ))}
        </select>
      ) : null}
      {radio('other', ACCESS_FORM_COPY.other, () => {
        onChange({ kind: 'other' });
      })}
      {choice.kind === 'other' ? (
        <div className="flex flex-col gap-1">
          <input
            className={CONTROL_CLASS}
            aria-label={ACCESS_FORM_COPY.otherField}
            value={choice.other}
            spellCheck={false}
            autoCapitalize="off"
            autoComplete="off"
            onChange={(event) => {
              onChange({ other: event.currentTarget.value });
            }}
          />
          <p className="text-muted-foreground text-sm">{ACCESS_FORM_COPY.otherHint}</p>
        </div>
      ) : null}
      <div role="status" className="text-sm">
        {note === null ? null : <p>{note}</p>}
      </div>
    </fieldset>
  );
}
