// SPDX-License-Identifier: Apache-2.0
// @vitest-environment jsdom
//
// Each form of this console that runs an action shows a refusal in the commit that ends the pending state
// (SMA-1114). A second try clears the old refusal at once, so a screen reader announces the next answer.
import { act, cleanup, fireEvent, render, screen, waitFor } from '@testing-library/react';
import type { ReactNode } from 'react';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { ZoneProvider } from '@paigasus/app-shell';
import { ToastProvider } from '@paigasus/ui';
import { CreateAgentForm } from '../../app/_components/create-agent-form';
import { MESSAGE_ID } from '../../app/_components/create-agent-submit';
import { EditExternalAgentForm, RegisterExternalAgentForm } from '../../app/_components/external-agent-form';
import { EXTERNAL_MESSAGE_ID } from '../../app/_components/external-agent-submit';

vi.mock('next/navigation', () => ({ useRouter: () => ({ refresh: vi.fn(), push: vi.fn(), replace: vi.fn() }), usePathname: () => '/agents' }));
vi.mock('next/link', () => ({ default: ({ href, children }: { href: string; children?: ReactNode }) => <a href={href}>{children}</a> }));

/** Ends the held calls. An action that never ends keeps each later transition of the file pending. */
let release: () => void = () => undefined;

const endHeldCalls = () =>
  act(async () => {
    release();
    await Promise.resolve();
  });

afterEach(async () => {
  await endHeldCalls();
  cleanup();
});

const FAILURE = { kind: 'failure' as const, failure: 'unknown' as const, presentation: 'degraded' as const, correlationId: 'corr-form' };

/** The two ways an action can fail. */
const REFUSED = [
  ['a refusal', () => Promise.resolve(FAILURE)],
  ['a rejected action', () => Promise.reject<typeof FAILURE>(new Error('network'))],
] as const;

type Action = () => Promise<typeof FAILURE>;

const links = { backHref: '/agents/orgs/o/agents', returnTo: '/agents/orgs/o' };

/** Each form: its submit button, its message element, and a field that is read only while the action runs. */
const FORMS = [
  {
    form: 'Create agent',
    submit: 'Create agent',
    message: MESSAGE_ID,
    field: 'Name',
    render: (action: Action) => <CreateAgentForm action={action} orgId="o" agentsHref="/agents/orgs/o/agents" returnTo="/agents/orgs/o" models={['m1']} tools={[]} egressAllowDomains={[]} />,
  },
  {
    form: 'Register agent',
    submit: 'Register agent',
    message: EXTERNAL_MESSAGE_ID,
    field: 'Label',
    render: (action: Action) => <RegisterExternalAgentForm {...links} action={action} orgId="o" canSetCredential={false} />,
  },
  {
    form: 'Save changes',
    submit: 'Save changes',
    message: EXTERNAL_MESSAGE_ID,
    field: 'URL',
    render: (action: Action) => (
      <EditExternalAgentForm
        {...links}
        action={action}
        orgId="o"
        agentId="a"
        agentPrn="prn:pgs:agents::o:agent/a"
        version="1"
        initial={{ description: '', url: 'https://agent.example.com/run', healthPath: '', entryPaths: [], allowSystemMessages: false }}
        canSetCredential={false}
        credentialSet={false}
      />
    ),
  },
] as const;

function mount(node: ReactNode): void {
  render(
    <ZoneProvider zone="agents" zones={{ agents: '/agents' }}>
      <ToastProvider>{node}</ToastProvider>
    </ZoneProvider>,
  );
}

const textOf = (id: string): string => document.getElementById(id)?.textContent ?? '';

/** Changes a value, so the edit form has a change to send. */
function prepare(field: string): void {
  if (field === 'URL') fireEvent.change(screen.getByLabelText(field), { target: { value: 'https://agent.example.com/next' } });
}

const press = (name: string): void => {
  fireEvent.click(screen.getByRole('button', { name }));
};

const shows = (id: string) =>
  waitFor(() => {
    expect(textOf(id)).not.toBe('');
  });

describe.each(FORMS)('the form "$form"', ({ submit, message, field, render: form }) => {
  it.each(REFUSED)('can take input when it shows %s', async (_label, action) => {
    mount(form(action));
    prepare(field);
    // What the field is at the first DOM state that has a message.
    let readOnly: boolean | undefined;
    const observer = new MutationObserver(() => {
      if (textOf(message) === '') return;
      observer.disconnect();
      readOnly = screen.getByLabelText<HTMLInputElement>(field, { exact: false }).readOnly;
    });
    observer.observe(document.body, { childList: true, subtree: true, characterData: true });
    press(submit);
    await shows(message);
    expect(readOnly).toBe(false);
  });

  it('clears the old refusal at once on a second try', async () => {
    let calls = 0;
    mount(
      form(() => {
        calls += 1;
        if (calls === 1) return Promise.resolve(FAILURE);
        return new Promise((resolve) => {
          release = () => resolve(FAILURE);
        });
      }),
    );
    prepare(field);
    press(submit);
    await shows(message);
    press(submit);
    expect(textOf(message)).toBe('');
    await endHeldCalls();
    await shows(message);
  });
});

describe('a lost answer of a registration with a credential', () => {
  const MAY_EXIST = 'The agent may exist.';
  const credential = () => screen.getByLabelText<HTMLInputElement>('Credential', { exact: false });

  it('keeps its warning and its link while the credential is owed, and after a later refusal', async () => {
    const taken = { ...FAILURE, failure: 'name-taken' as const, presentation: 'conflict' as const };
    const answers = [FAILURE, { kind: 'invalid' as const, field: 'url' as const }];
    const action = vi.fn(() => Promise.resolve(answers.shift() ?? taken));
    mount(<RegisterExternalAgentForm {...links} action={action} orgId="o" canSetCredential />);
    fireEvent.input(credential(), { target: { value: 'first-credential-1' } });
    press('Register agent');
    await shows(EXTERNAL_MESSAGE_ID);

    press('Register agent');
    await waitFor(() => {
      expect(document.activeElement).toBe(credential());
    });
    expect(action).toHaveBeenCalledTimes(1);
    expect(textOf(EXTERNAL_MESSAGE_ID)).toContain('The credential field is empty.');
    expect(textOf(EXTERNAL_MESSAGE_ID)).toContain(MAY_EXIST);
    expect(screen.getByRole('link', { name: 'Show the agents' })).toBeDefined();

    // The user types: the warning stays, and it does not take the focus.
    fireEvent.input(credential(), { target: { value: 'second-credential-2' } });
    expect(textOf(EXTERNAL_MESSAGE_ID)).not.toContain('The credential field is empty.');
    expect(textOf(EXTERNAL_MESSAGE_ID)).toContain(MAY_EXIST);
    expect(document.activeElement).toBe(credential());

    press('Register agent');
    await waitFor(() => {
      expect(document.activeElement).toBe(screen.getByLabelText('URL'));
    });
    expect(textOf(EXTERNAL_MESSAGE_ID)).not.toContain(MAY_EXIST);

    // That refusal says nothing about the first registration, so the warning comes back with the next change.
    fireEvent.change(screen.getByLabelText('URL'), { target: { value: 'https://agent.example.com/run' } });
    expect(textOf(EXTERNAL_MESSAGE_ID)).toContain(MAY_EXIST);
    fireEvent.input(credential(), { target: { value: 'third-credential-3' } });
    press('Register agent');
    await waitFor(() => {
      expect(textOf(EXTERNAL_MESSAGE_ID)).toContain('has this name');
    });
    fireEvent.change(screen.getByLabelText('Label', { exact: false }), { target: { value: 'other' } });
    expect(textOf(EXTERNAL_MESSAGE_ID)).toContain(MAY_EXIST);
  });
});
