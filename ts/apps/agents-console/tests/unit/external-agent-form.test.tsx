// SPDX-License-Identifier: Apache-2.0
//
// The forms and the dialogs of an external agent (SMA-1041) as static markup, and the rules of a submit
// with stubs. The mounted wiring is in tests/e2e/external-agents.spec.ts.
import type { ReactNode } from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import { describe, expect, it, vi } from 'vitest';
import { ZoneProvider } from '@paigasus/app-shell';
import {
  canEnterAgain,
  changedFields,
  credentialIntent,
  outcomeAfterChange,
  EXTERNAL_FIELD_IDS,
  EXTERNAL_MESSAGE_ID,
  externalFocusTarget,
  isNewUrl,
  isPlainHttp,
  LOST,
  markEmptyCredential,
  needsCredentialChoice,
  owedAfter,
  refuseOwed,
  submitOnce,
  takeCredential,
  type ExternalFormResult,
} from '../../app/_components/external-agent-submit';
import { ExternalAgentFormView, type CredentialPart, type ExternalAgentFormViewProps } from '../../app/_components/external-agent-view';
import { ExternalChangeOutcome } from '../../app/_components/external-agent-change-view';
import { ExternalCredentialField } from '../../app/_components/external-credential-field';
import { PRESENTATION_COPY } from '../../app/_components/error-copy';
import {
  EXTERNAL_CHANGE_COPY,
  EXTERNAL_CREDENTIAL_CHANGE_COPY,
  EXTERNAL_CREDENTIAL_COPY,
  EXTERNAL_FAILURE_COPY,
  EXTERNAL_FIELD_COPY,
  EXTERNAL_FORM_COPY,
  staleText,
} from '../../app/_components/external-copy';
import type { ExternalAgentFields, ExternalFailure, ExternalRefusal } from '../../app/(console)/orgs/[org]/agents/external/external-state';

const VALUES = { label: 'planner', url: 'https://agent.example.com/run', description: '', entryPaths: [], allowSystemMessages: false, healthPath: '' } as const;
const failure = (name: ExternalFailure['failure']): ExternalFailure => ({ kind: 'failure', failure: name, presentation: 'conflict', correlationId: 'corr-1' });

const markup = (node: ReactNode): string =>
  renderToStaticMarkup(
    <ZoneProvider zone="agents" zones={{ agents: '/agents' }}>
      {node}
    </ZoneProvider>,
  );

function render(over: Partial<ExternalAgentFormViewProps> = {}): string {
  return markup(
    <ExternalAgentFormView
      mode="register"
      backHref="/agents/orgs/o/agents"
      returnTo="/agents/orgs/o/agents/external/new"
      values={{ ...VALUES, entryPaths: [] }}
      outcome={null}
      busy={false}
      hydrated
      urlChange={false}
      credential={{ kind: 'none' }}
      enterAgain={false}
      onChange={vi.fn()}
      onChoice={vi.fn()}
      onCredentialInput={vi.fn()}
      onRegisterWithout={vi.fn()}
      onSubmit={vi.fn()}
      {...over}
    />,
  );
}

const FIELD: CredentialPart = { kind: 'field' };
const choiceOf = (over: Partial<Extract<CredentialPart, { kind: 'choice' }>> = {}): CredentialPart => ({ kind: 'choice', choice: null, canSet: true, ...over });

describe('ExternalAgentFormView', () => {
  it('has no default entry path, and says what that means', () => {
    const html = render();
    expect(html).toContain('With no entry path, the gateway permits no call to this agent.');
    expect(html).not.toContain('checked=""');
    // The first version offers only `interactive`.
    expect(html.match(/type="checkbox"/g)).toHaveLength(2);
  });

  it('puts no value into a form field with a name, and blocks a submit before hydration', () => {
    expect(render()).not.toMatch(/ name="/);
    expect(render({ hydrated: false })).toMatch(/<button type="submit"[^>]*disabled=""/);
  });

  it('locks each control while a submit runs, and keeps the checkboxes focusable', () => {
    const html = render({ busy: true });
    expect(html.match(/readOnly=""/g)).toHaveLength(4);
    expect(render({ busy: true, credential: FIELD }).match(/readOnly=""/g)).toHaveLength(5);
    expect(html.match(/type="checkbox"[^>]*aria-disabled="true"/g)).toHaveLength(2);
    expect(html).not.toMatch(/type="checkbox"[^>]* disabled=""/);
    expect(render()).not.toContain('aria-disabled="true"');
  });

  it('has no label field in the edit form', () => {
    const html = render({ mode: 'edit' });
    expect(html).not.toContain(`id="${EXTERNAL_FIELD_IDS.label}"`);
    expect(html).toContain('Save changes');
  });

  it('locks the radio buttons while a submit runs, and keeps them focusable', () => {
    const html = render({ mode: 'edit', busy: true, credential: choiceOf() });
    expect(html.match(/type="radio"[^>]*aria-disabled="true"/g)).toHaveLength(2);
    expect(html).not.toMatch(/type="radio"[^>]* disabled=""/);
  });

  it.each(['label', 'url', 'description', 'entryPaths', 'healthPath', 'credential', 'credentialChoice'] as const)('shows the error of the field %s at the field', (field) => {
    const html = render({ outcome: { kind: 'invalid', field }, credential: field === 'credentialChoice' ? choiceOf() : FIELD });
    expect(html).toMatch(/aria-invalid="true"/);
    // At the field, and in the live region for a screen reader.
    expect(html.split(EXTERNAL_FIELD_COPY[field])).toHaveLength(3);
  });

  it('shows a taken label at the label field', () => {
    const html = render({ outcome: failure('name-taken') });
    expect(html).toContain(`id="${EXTERNAL_FIELD_IDS.label}-error"`);
    expect(html).toContain('hosted or external, has this name.');
  });

  it.each(['limit-reached', 'version-mismatch', 'archived', 'forbidden', 'credential-decision-required', 'credential-not-configured', 'credential-sealing-failed', 'credential-changed'] as const)(
    'shows the text and the reference of %s',
    (name) => {
      const html = render({ outcome: failure(name) });
      expect(html).toContain(EXTERNAL_FAILURE_COPY[name]);
      expect(html).toContain('corr-1');
    },
  );

  it('links to the list after a lost answer, and to a new tab for a sign-in', () => {
    expect(render({ outcome: failure('unknown') })).toMatch(/href="\/agents\/orgs\/o\/agents"[^>]*>Show the agents</);
    expect(render({ outcome: { kind: 'relogin' } })).toContain('target="_blank"');
  });

  it('asks for the credential only after hydration', () => {
    expect(render({ credential: FIELD, hydrated: false })).not.toContain('type="password"');
    const html = render({ credential: FIELD });
    const input = /<input[^>]*type="password"[^>]*>/.exec(html)?.[0] ?? '';
    expect(input).not.toBe('');
    expect(input).not.toMatch(/ (name|value)="/);
    expect(input).not.toContain('aria-required');
    expect(html).toContain('Credential (optional)');
    // Directly after the URL.
    expect(html.indexOf(EXTERNAL_FIELD_IDS.url)).toBeLessThan(html.indexOf('type="password"'));
    expect(html.indexOf('type="password"')).toBeLessThan(html.indexOf(`id="${EXTERNAL_FIELD_IDS.description}"`));
  });

  it('says that credentials are not set up, with no field', () => {
    const html = render({ credential: { kind: 'not-configured' } });
    expect(html).toContain(EXTERNAL_CREDENTIAL_COPY.notConfigured);
    expect(html).not.toContain('type="password"');
  });

  it('gives no default choice', () => {
    const html = render({ mode: 'edit', credential: choiceOf() });
    expect(html.match(/type="radio"/g)).toHaveLength(2);
    expect(html).not.toContain('checked=""');
    expect(html).not.toContain('type="password"');
    expect(html).toContain('The stored credential does not move to a new URL. Select what happens to it.');
    expect(html).toMatch(/<fieldset[^>]*role="radiogroup"/);
    // The first radio button has the id that gets the focus, and no radio button has a name.
    expect(html.indexOf(`id="${EXTERNAL_FIELD_IDS.credentialChoice}"`)).toBeLessThan(html.indexOf('Enter a new credential'));
    expect(html).not.toMatch(/ name="/);
  });

  it('shows the field only for a new credential', () => {
    const html = render({ mode: 'edit', credential: choiceOf({ choice: 'new' }) });
    expect(html.match(/checked=""/g)).toHaveLength(1);
    expect(html).toMatch(/<input[^>]*type="password"[^>]*aria-required="true"/);
    expect(html).toContain('New credential');
    expect(render({ mode: 'edit', credential: choiceOf({ choice: 'new' }), hydrated: false })).not.toContain('type="password"');
    expect(render({ mode: 'edit', credential: choiceOf({ choice: 'remove' }) })).not.toContain('type="password"');
  });

  it('says at the URL field that a new URL ends the open runs', () => {
    const text = 'A new URL ends the open runs of this agent. The change takes effect after at most 30 seconds. If the gateway cannot load its routes, it can take 300 seconds.';
    const description = (html: string): string => new RegExp(`<[^>]*id="${EXTERNAL_FIELD_IDS.url}-description"[^>]*>([^<]*)<`).exec(html)?.[1] ?? '';
    const changed = description(render({ mode: 'edit', urlChange: true }));
    expect(changed).toContain(text);
    expect(changed).toContain(EXTERNAL_FORM_COPY.urlHint);
    expect(description(render({ mode: 'edit' }))).toBe(EXTERNAL_FORM_COPY.urlHint);
  });

  it('says what a removal does, only for the choice of a removal', () => {
    const text = 'The gateway then calls this agent with no credential. To revoke the credential, revoke it at the agent.';
    const html = render({ mode: 'edit', credential: choiceOf({ choice: 'remove' }) });
    expect(html.indexOf(text)).toBeGreaterThan(html.lastIndexOf('type="radio"'));
    for (const choice of [null, 'new'] as const) expect(render({ mode: 'edit', credential: choiceOf({ choice }) })).not.toContain(text);
  });

  it('offers only the removal with no capability', () => {
    const html = render({ mode: 'edit', credential: choiceOf({ canSet: false }) });
    expect(html.match(/type="radio"/g)).toHaveLength(1);
    expect(html).toContain('Remove the credential');
    expect(html).toContain(`id="${EXTERNAL_FIELD_IDS.credentialChoice}"`);
    expect(html).toContain(EXTERNAL_CREDENTIAL_COPY.notConfigured);
  });

  it.each<[string, CredentialPart]>([
    ['field', FIELD],
    ['choice: new', choiceOf({ choice: 'new' })],
  ])('shows the http text only for an http URL: %s', (_name, credential) => {
    const withUrl = (url: string): string => render({ credential, values: { ...VALUES, entryPaths: [], url } });
    expect(withUrl('http://agent.example.com/run')).toContain(EXTERNAL_CREDENTIAL_COPY.plainHttp);
    expect(withUrl('https://agent.example.com/run')).not.toContain(EXTERNAL_CREDENTIAL_COPY.plainHttp);
  });

  it('shows an owed credential at the field, with the button to register without it', () => {
    const text = 'The credential field is empty. Enter the credential again, or select Register with no credential.';
    const button = /<button[^>]*data-testid="external-register-without-credential"[^>]*>Register with no credential</;
    const html = render({ credential: FIELD, outcome: { kind: 'credential-owed' } });
    // At the field, and in the live region for a screen reader.
    expect(html.split(text)).toHaveLength(3);
    expect(html).toMatch(/<input[^>]*type="password"[^>]*aria-invalid="true"/);
    expect(button.exec(html)?.[0]).toContain('type="button"');
    expect(render({ credential: FIELD, outcome: { kind: 'credential-owed' }, busy: true })).toMatch(
      /<button[^>]*data-testid="external-register-without-credential"[^>]*disabled=""|<button[^>]*disabled=""[^>]*data-testid="external-register-without-credential"/,
    );
    for (const outcome of [null, failure('name-taken'), { kind: 'invalid', field: 'credential' }] as const) expect(render({ credential: FIELD, outcome, enterAgain: true })).not.toMatch(button);
  });

  it('asks for the credential again', () => {
    const text = 'The credential field is empty. Enter the credential again.';
    const outcome = failure('name-taken');
    const html = render({ credential: FIELD, outcome, enterAgain: true });
    // At the field, one time, and not at the end of the form. It is no error.
    expect(description(html)).toContain(text);
    expect(html.split(text)).toHaveLength(2);
    expect(html.slice(html.indexOf(`id="${EXTERNAL_MESSAGE_ID}"`))).not.toContain(text);
    expect(/<input[^>]*type="password"[^>]*>/.exec(html)?.[0]).not.toContain('aria-invalid');
    expect(render({ credential: FIELD, outcome })).not.toContain(text);
    // The user corrected the label, so the outcome is gone. The field is still empty.
    expect(render({ credential: FIELD, enterAgain: true })).toContain(text);
  });
});

/** The markup of the description of the credential field. */
const description = (html: string): string => new RegExp(`<p id="${EXTERNAL_FIELD_IDS.credential}-description"[^>]*>(.*?)</p>`).exec(html)?.[1] ?? '';

describe('ExternalCredentialField', () => {
  const HTTP = 'This URL starts with http. The credential goes over the network with no encryption.';
  const field = (over: Partial<Parameters<typeof ExternalCredentialField>[0]> = {}): string => markup(<ExternalCredentialField label="Credential" required busy={false} plainHttp={false} {...over} />);

  it('is a password field with no name and no value, and asks for no saved password', () => {
    const html = field();
    expect(html).toContain('type="password"');
    // A browser ignores "off" on a password field, and it fills a saved password of this origin.
    expect(html).toContain('autoComplete="new-password"');
    for (const optOut of ['data-1p-ignore="true"', 'data-lpignore="true"', 'data-bwignore="true"']) expect(html).toContain(optOut);
    expect(html).toContain('spellCheck="false"');
    expect(html).toContain(`id="${EXTERNAL_FIELD_IDS.credential}"`);
    expect(html).not.toMatch(/ name="/);
    expect(html).not.toMatch(/ value="/);
  });

  it('has the hint, and the http text only for an http URL', () => {
    expect(field()).toContain('The console never shows it again.');
    expect(field()).not.toContain(HTTP);
    expect(field({ plainHttp: true })).toContain('The console never shows it again.');
    expect(field({ plainHttp: true })).toContain(HTTP);
  });

  it('shows the http text and the request to enter the credential again as own lines of the description', () => {
    const again = 'The credential field is empty. Enter the credential again.';
    const both = description(field({ plainHttp: true, enterAgain: true, error: EXTERNAL_FIELD_COPY.credential }));
    expect(both).toMatch(new RegExp(`<span class="[^"]*block text-amber-700[^"]*">${HTTP}</span>`));
    expect(both).toMatch(new RegExp(`<span class="[^"]*block[^"]*">${again}</span>`));
    expect(description(field({ plainHttp: true }))).not.toContain(again);
    expect(description(field())).not.toContain('<span');
  });

  it('says if it is required, busy or wrong', () => {
    expect(field()).toContain('aria-required="true"');
    expect(field({ required: false })).not.toContain('aria-required');
    expect(field()).not.toContain('readOnly');
    expect(field({ busy: true })).toContain('readOnly=""');
    expect(field()).not.toContain('aria-invalid');
    const wrong = field({ error: EXTERNAL_FIELD_COPY.credential });
    expect(wrong).toContain('aria-invalid="true"');
    expect(wrong).toContain(`id="${EXTERNAL_FIELD_IDS.credential}-error"`);
  });
});

describe('the dialogs', () => {
  it('say that a disable and an archive do not stop a tool that runs', () => {
    expect(EXTERNAL_CHANGE_COPY.disable.body).toContain('It does not stop a tool that runs now.');
    expect(EXTERNAL_CHANGE_COPY.archive.body).toContain('It does not stop a tool that runs now.');
    expect(EXTERNAL_CHANGE_COPY.archive.body).toContain('You cannot restore an archived agent.');
  });

  it('say when a change of the credential takes effect, and what the admin prepares', () => {
    const { set, replace, remove } = EXTERNAL_CREDENTIAL_CHANGE_COPY;
    const time = 'The change takes effect after at most 30 seconds. If the gateway cannot load its routes, it can take 300 seconds.';
    for (const { body } of [set, replace, remove]) {
      expect(body).toContain(time);
      expect(body).not.toContain('can need 30 seconds');
    }
    expect(set.body).toContain(`${time} Until then, calls can have no credential.`);
    expect(replace.body).toContain('Before you continue, set up the agent to accept the old and the new credential. Keep both for at least 300 seconds.');
  });

  it('show each refusal', () => {
    expect(markup(<ExternalChangeOutcome outcome={failure('version-mismatch')} returnTo="/x" />)).toContain(EXTERNAL_FAILURE_COPY['version-mismatch']);
    expect(markup(<ExternalChangeOutcome outcome={{ kind: 'relogin' }} returnTo="/x" />)).toContain('Sign in again');
    expect(markup(<ExternalChangeOutcome outcome={{ kind: 'done' }} returnTo="/x" />)).toBe('');
  });

  it('show the text of a wrong field, and the general text with no field', () => {
    expect(markup(<ExternalChangeOutcome outcome={{ kind: 'invalid', field: 'credential' }} returnTo="/x" />)).toContain(EXTERNAL_FIELD_COPY.credential);
    expect(markup(<ExternalChangeOutcome outcome={{ kind: 'invalid', field: null }} returnTo="/x" />)).toContain(PRESENTATION_COPY['invalid-input'].title);
  });
});

describe('an empty credential', () => {
  const EMPTY = 'Enter the credential.';
  const wrong = { kind: 'invalid', field: 'credential' } as const;

  it('has its own text at the field and in the messages, and a wrong value keeps the text of the format', () => {
    const credential = choiceOf({ choice: 'new' });
    const html = render({ mode: 'edit', credential, outcome: { ...wrong, empty: true } });
    // At the field, and in the live region for a screen reader.
    expect(html.split(EMPTY)).toHaveLength(3);
    expect(html).toMatch(/<input[^>]*type="password"[^>]*aria-invalid="true"/);
    expect(html).not.toContain(EXTERNAL_FIELD_COPY.credential);
    expect(render({ mode: 'edit', credential, outcome: wrong })).not.toContain(EMPTY);
    expect(markup(<ExternalChangeOutcome outcome={{ ...wrong, empty: true }} returnTo="/x" />)).toBe(`<p>${EMPTY}</p>`);
  });

  it('is marked only in a refusal of the credential', () => {
    expect(markEmptyCredential(wrong)).toEqual({ ...wrong, empty: true });
    for (const other of [{ kind: 'invalid', field: 'url' }, { kind: 'credential-owed' }, failure('name-taken')] as const) expect(markEmptyCredential(other)).toBe(other);
  });
});

describe('staleText', () => {
  it('has a text only for an answer that says that the page is old', () => {
    expect(staleText(failure('archived'))).toBe(EXTERNAL_FAILURE_COPY.archived);
    expect(staleText(failure('version-mismatch'))).toContain('This page now shows its current state.');
    for (const other of [null, { kind: 'done' }, { kind: 'relogin' }, failure('forbidden'), failure('unknown')] as const) expect(staleText(other)).toBeNull();
  });
});

describe('changedFields', () => {
  const initial: ExternalAgentFields = { description: 'a', url: 'https://a.example.com/run', entryPaths: ['interactive'], allowSystemMessages: false, healthPath: '/ping' };

  it('gives nothing for the same values, also with spaces around them', () => {
    expect(changedFields(initial, { ...initial, url: ' https://a.example.com/run ' })).toEqual({});
  });

  it('gives only the changed fields, and an empty value for a cleared one', () => {
    expect(changedFields(initial, { ...initial, healthPath: '', entryPaths: [] })).toEqual({ healthPath: '', entryPaths: [] });
    expect(changedFields(initial, { ...initial, allowSystemMessages: true, description: 'b' })).toEqual({ allowSystemMessages: true, description: 'b' });
  });
});

describe('submitOnce', () => {
  const run = (work: () => Promise<void>): void => void work();

  it('makes one call for two submits, and unlocks after a refusal', async () => {
    const lock = { current: false };
    const call = vi.fn((): Promise<ExternalFormResult> => Promise.resolve({ kind: 'invalid', field: 'url' }));
    const settle = vi.fn(() => false);
    submitOnce(lock, call, { run, settle });
    submitOnce(lock, call, { run, settle });
    await vi.waitFor(() => {
      expect(settle).toHaveBeenCalledTimes(1);
    });
    expect(call).toHaveBeenCalledTimes(1);
    expect(lock.current).toBe(false);
  });

  it('keeps the lock when settle says so, and gives a lost answer as `unknown`', async () => {
    const lock = { current: false };
    const settle = vi.fn(() => true);
    submitOnce<ExternalFormResult>(lock, () => Promise.reject(new Error('network')), { run, settle });
    await vi.waitFor(() => {
      expect(settle).toHaveBeenCalledWith(LOST);
    });
    expect(lock.current).toBe(true);
  });

  it('does not run a locked call', () => {
    const lock = { current: true };
    const call = vi.fn((): Promise<ExternalFormResult> => Promise.resolve({ kind: 'invalid', field: 'url' }));
    submitOnce(lock, call, { run, settle: () => false });
    expect(call).not.toHaveBeenCalled();
    expect(lock.current).toBe(true);
  });
});

describe('isNewUrl', () => {
  it.each([
    ['https://a.example.com/run', false],
    [' https://a.example.com/run ', false],
    ['https://a.example.com/', true],
    ['', true],
  ])('compares the trimmed text %j', (typed, expected) => {
    expect(isNewUrl('https://a.example.com/run', typed)).toBe(expected);
  });
});

describe('takeCredential', () => {
  it('gives the trimmed value and empties the field', () => {
    const field = { value: ' a\n' };
    expect(takeCredential(field)).toBe('a');
    expect(field.value).toBe('');
  });

  it('gives an empty text for a missing field', () => {
    expect(takeCredential(null)).toBe('');
  });
});

describe('canEnterAgain', () => {
  it.each<[ExternalRefusal, boolean]>([
    [{ kind: 'invalid', field: 'credential' }, true],
    [{ kind: 'invalid', field: null }, true],
    [{ kind: 'relogin' }, true],
    [LOST, true],
    [failure('other'), true],
    [failure('name-taken'), true],
    [failure('limit-reached'), true],
    [failure('credential-decision-required'), true],
    [failure('credential-sealing-failed'), true],
    [failure('credential-changed'), true],
    [failure('version-mismatch'), false],
    [failure('archived'), false],
    [failure('forbidden'), false],
    [failure('credential-not-configured'), false],
  ])('%j -> %s', (outcome, expected) => {
    expect(canEnterAgain(outcome)).toBe(expected);
  });
});

describe('isPlainHttp', () => {
  it.each([
    ['http://a', true],
    [' HTTP://a', true],
    ['https://a', false],
    ['', false],
    ['http:a', false],
  ])('%j -> %s', (url, expected) => {
    expect(isPlainHttp(url)).toBe(expected);
  });
});

describe('needsCredentialChoice', () => {
  it.each([
    [true, ' https://a/x ', false],
    [true, 'https://b/x', true],
    [false, 'https://b/x', false],
  ])('credential set: %s, typed URL: %j -> %s', (credentialSet, typed, expected) => {
    expect(needsCredentialChoice(credentialSet, 'https://a/x', typed)).toBe(expected);
  });
});

describe('credentialIntent', () => {
  it('refuses a missing choice and an empty new credential', () => {
    expect(credentialIntent(null, 'x')).toEqual({ kind: 'invalid', field: 'credentialChoice' });
    expect(credentialIntent('new', '')).toEqual({ kind: 'invalid', field: 'credential' });
  });

  it('gives the change of a permitted choice', () => {
    expect(credentialIntent('new', 'x')).toEqual({ kind: 'set', value: 'x' });
    expect(credentialIntent('remove', '')).toEqual({ kind: 'remove' });
  });
});

describe('refuseOwed', () => {
  it.each([
    // owed, credential, without, refused
    [true, '', false, true],
    [true, 'x', false, false],
    [true, '', true, false],
    [false, '', false, false],
    [false, 'x', false, false],
  ])('owed: %s, credential: %j, without: %s -> refused: %s', (owed, credential, without, refused) => {
    expect(refuseOwed(owed, credential, without)).toEqual(refused ? { kind: 'credential-owed' } : null);
  });
});

describe('owedAfter', () => {
  it.each<[boolean, boolean, ExternalFormResult, boolean]>([
    [false, true, failure('name-taken'), true],
    [false, true, LOST, true],
    // Also when a second try with this page cannot work.
    [false, true, failure('forbidden'), true],
    [false, true, { kind: 'relogin' }, true],
    [false, true, { kind: 'invalid', field: 'credential' }, true],
    [false, false, failure('name-taken'), false],
    [true, false, { kind: 'credential-owed' }, true],
    [true, false, failure('name-taken'), true],
    [true, true, { kind: 'saved', path: '/x' }, false],
    [true, false, { kind: 'saved', path: '/x' }, false],
  ])('owed: %s, took a value: %s, %j -> %s', (owed, took, result, expected) => {
    expect(owedAfter(owed, took, result)).toBe(expected);
  });
});

describe('outcomeAfterChange', () => {
  it('clears an owed credential only when the user types it', () => {
    expect(outcomeAfterChange({ kind: 'credential-owed' }, { credential: null })).toBeNull();
    for (const change of [{ label: 'b' }, { url: 'https://b.example.com' }]) expect(outcomeAfterChange({ kind: 'credential-owed' }, change)).toEqual({ kind: 'credential-owed' });
  });

  it('clears the error of the field that changes', () => {
    expect(outcomeAfterChange({ kind: 'invalid', field: 'url' }, { url: 'https://b.example.com' })).toBeNull();
    expect(outcomeAfterChange(failure('name-taken'), { label: 'b' })).toBeNull();
  });

  it('clears the error of the choice when the choice changes, and both credential errors when the URL changes', () => {
    expect(outcomeAfterChange({ kind: 'invalid', field: 'credentialChoice' }, { credentialChoice: 'new' })).toBeNull();
    for (const field of ['credential', 'credentialChoice'] as const) expect(outcomeAfterChange({ kind: 'invalid', field }, { url: 'https://b.example.com' })).toBeNull();
  });

  it.each<[ExternalFormResult]>([
    [{ kind: 'invalid', field: 'credential' }],
    [{ kind: 'invalid', field: 'url' }],
    [{ kind: 'invalid', field: null }],
    [failure('name-taken')],
    [failure('version-mismatch')],
  ])('keeps %j when another field changes', (outcome) => {
    expect(outcomeAfterChange(outcome, { description: 'b' })).toBe(outcome);
  });
});

describe('externalFocusTarget', () => {
  it.each<[ExternalFormResult | null, string | null]>([
    [null, null],
    [{ kind: 'saved', path: '/x' }, null],
    [{ kind: 'invalid', field: 'url' }, EXTERNAL_FIELD_IDS.url],
    [{ kind: 'invalid', field: null }, EXTERNAL_MESSAGE_ID],
    [failure('name-taken'), EXTERNAL_FIELD_IDS.label],
    [failure('forbidden'), EXTERNAL_MESSAGE_ID],
    [{ kind: 'credential-owed' }, EXTERNAL_FIELD_IDS.credential],
  ])('%j -> %s', (result, expected) => {
    expect(externalFocusTarget(result)).toBe(expected);
  });
});
