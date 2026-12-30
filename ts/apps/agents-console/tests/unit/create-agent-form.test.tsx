// SPDX-License-Identifier: Apache-2.0
//
// The create form (SMA-1001). This file uses no jsdom, so the view renders as static markup, and the
// submit rules run with plain stubs (create-agent-submit.ts). A real click and the focus have browser
// tests.
import { renderToStaticMarkup } from 'react-dom/server';
import { describe, expect, it, vi } from 'vitest';
import { ZoneProvider } from '@paigasus/app-shell';
import type { CreateAgentResult } from '../../app/(console)/orgs/[org]/agents/setup-state';
import { CreateAgentView, type CreateAgentViewProps } from '../../app/_components/create-agent-view';
import { FIELD_IDS, focusTarget, outcomeAfterChange, submitCreate, type CreateDeps } from '../../app/_components/create-agent-submit';

const ORG = '0190a100-0000-7000-8000-000000000001';
const INPUT = { orgId: ORG, name: 'Triage', model: 'm1', instructions: 'Do it.', tools: ['memory'], egressText: 'a.example.com' };

const PROPS: CreateAgentViewProps = {
  agentsHref: `/agents/orgs/${ORG}/agents`,
  returnTo: `/agents/orgs/${ORG}/agents/new`,
  models: ['m1', 'm2'],
  tools: ['memory', 'Bash'],
  egressAllowDomains: ['*.example.com'],
  values: { name: 'Typed name', model: 'm2', instructions: 'Typed text', tools: ['Bash'], egressText: 'typed.example.com' },
  outcome: null,
  busy: false,
  hydrated: true,
  onChange: () => undefined,
  onSubmit: () => undefined,
};

const view = (over: Partial<CreateAgentViewProps> = {}): string =>
  renderToStaticMarkup(
    <ZoneProvider zone="agents" zones={{ agents: '/agents' }}>
      <CreateAgentView {...PROPS} {...over} />
    </ZoneProvider>,
  );

const expectTypedValues = (html: string): void => {
  expect(html).toContain('value="Typed name"');
  expect(html).toMatch(/<option value="m2" selected="">m2<\/option>/);
  expect(html).toContain('>Typed text</textarea>');
  expect(html).toContain('>typed.example.com</textarea>');
  expect(html.match(/checked=""/g)).toHaveLength(1);
};

const failure = (name: Extract<CreateAgentResult, { kind: 'failure' }>['failure'], over: Record<string, unknown> = {}) =>
  ({ kind: 'failure', failure: name, presentation: 'generic', correlationId: null, ...over }) as const;

describe('CreateAgentView', () => {
  it('gives each control a label, and the form no action', () => {
    const html = view();
    for (const id of [FIELD_IDS.name, FIELD_IDS.model, FIELD_IDS.instructions, FIELD_IDS.egressDomains]) expect(html).toContain(`for="${id}"`);
    expect(html).not.toContain('action=');
    expect(html).not.toContain('name="');
    expect(html).toContain(`href="/agents/orgs/${ORG}/agents"`);
  });

  it('marks the required controls for a screen reader, with no browser validation', () => {
    const html = view();
    const control = (id: string): string => html.match(new RegExp(`<(input|select|textarea)[^>]*id="${id}"[^>]*>`))?.[0] ?? '';
    for (const id of [FIELD_IDS.name, FIELD_IDS.model, FIELD_IDS.instructions]) expect(control(id)).toContain('aria-required="true"');
    expect(control(FIELD_IDS.egressDomains)).not.toBe('');
    expect(control(FIELD_IDS.egressDomains)).not.toContain('aria-required');
    expect(html).not.toMatch(/\srequired(=|\s|\/|>)/);
    expect(html.match(/aria-required/g)).toHaveLength(3);
  });

  it('disables the button before hydration and while a create runs', () => {
    const button = /<button[^>]*type="submit"[^>]*>/;
    expect(view().match(button)?.[0]).not.toContain('disabled=""');
    expect(view({ busy: true }).match(button)?.[0]).toContain('disabled=""');
    expect(view({ hydrated: false }).match(button)?.[0]).toContain('disabled=""');
  });

  it.each([
    ['name-taken', 'An active agent of this organization, hosted or external, has this name.'],
    ['options-changed', 'The options of the host changed. Reload the page.'],
    ['model-api-unsupported', 'This agent host does not support models that support only the Responses API. Choose another model, or ask an admin to update the agent host.'],
    ['gateway-org-taken', 'Another organization already uses the models of this host.'],
    ['forbidden', 'You need the role Agent admin on this organization.'],
    ['unknown', 'The agent may exist. Check the list before you try again.'],
  ] as const)('shows the text of %s, and keeps the typed values', (name, text) => {
    const html = view({ outcome: failure(name) });
    expect(html).toMatch(new RegExp(`id="create-agent-message"[^>]*>.*${text.replaceAll('.', '\\.')}`));
    expectTypedValues(html);
  });

  it('links to the list only for a lost answer', () => {
    expect(view({ outcome: failure('unknown') })).toContain('Show the agents');
    expect(view({ outcome: failure('name-taken') })).not.toContain('Show the agents');
  });

  it('shows the present copy of the zone and the reference for another error', () => {
    const html = view({ outcome: failure('other', { presentation: 'degraded', correlationId: 'corr-1' }) });
    expect(html).toContain('The service is not available');
    expect(html).toContain('corr-1');
    expectTypedValues(html);
  });

  it('offers a sign-in in a new tab for relogin, and keeps the typed values', () => {
    const html = view({ outcome: { kind: 'relogin' } });
    expect(html).toContain('Your session has ended');
    expect(html).toContain('Sign in again');
    expect(html).toContain('target="_blank"');
    expectTypedValues(html);
  });

  it('links a field error to its input, and announces it', () => {
    const html = view({ outcome: { kind: 'invalid', field: 'egressDomains' } });
    const text = 'A domain is not valid, this host does not permit it, or there are more than 64.';
    expect(html).toMatch(new RegExp(`id="${FIELD_IDS.egressDomains}"[^>]*aria-invalid="true"`));
    expect(html).toContain(`aria-describedby="${FIELD_IDS.egressDomains}-description ${FIELD_IDS.egressDomains}-error"`);
    expect(html).toMatch(new RegExp(`role="alert"[^>]*><p class="sr-only">${text}`));
    expectTypedValues(html);
  });

  it('links the name-taken error to the Name field, and announces it', () => {
    const html = view({ outcome: failure('name-taken') });
    expect(html).toMatch(new RegExp(`id="${FIELD_IDS.name}"[^>]*aria-invalid="true"`));
    expect(html).toContain(`aria-describedby="${FIELD_IDS.name}-error"`);
    expect(html).toMatch(/role="alert"[^>]*><p class="sr-only">An active agent of this organization, hosted or external, has this name\./);
    expectTypedValues(html);
  });

  it('links the model-api-unsupported error to the Model field, and announces it', () => {
    const html = view({ outcome: failure('model-api-unsupported') });
    expect(html).toMatch(new RegExp(`<select[^>]*id="${FIELD_IDS.model}"[^>]*aria-invalid="true"`));
    expect(html).toContain(`aria-describedby="${FIELD_IDS.model}-error"`);
    expect(html).toMatch(/role="alert"[^>]*><p class="sr-only">This agent host does not support models that support only the Responses API\./);
    expectTypedValues(html);
  });

  it('says the limit of the instructions with no byte count', () => {
    const html = view({ outcome: { kind: 'invalid', field: 'instructions' } });
    expect(html).toContain('The limit is 32,768 characters. Some characters, for example accented letters and emoji, count as two or more.');
    expect(html).not.toContain('bytes');
  });

  it('links the tools error to each checkbox', () => {
    const html = view({ outcome: { kind: 'invalid', field: 'tools' } });
    expect(html.match(/aria-describedby="create-agent-tools-error"/g)).toHaveLength(2);
    expect(html).toContain('id="create-agent-tools-error"');
  });

  const RULE = 'To use schedule_follow_up or create_schedule, also select list_timers and cancel_timer.';

  it('shows the rule of the timer tools only when such a tool is offered, and links it to each checkbox', () => {
    expect(view()).not.toContain(RULE);
    const html = view({ tools: ['memory', 'create_schedule'] });
    expect(html).toContain(`<p id="create-agent-tools-hint" class="text-muted-foreground text-sm">${RULE}</p>`);
    expect(html.match(/type="checkbox" aria-describedby="create-agent-tools-hint"/g)).toHaveLength(2);
    expect(html).not.toContain('aria-invalid');
  });

  it('keeps the rule next to a tools error, and the error names the rule', () => {
    const html = view({ tools: ['memory', 'create_schedule'], outcome: { kind: 'invalid', field: 'tools' } });
    expect(html.match(/aria-describedby="create-agent-tools-hint create-agent-tools-error"/g)).toHaveLength(2);
    expect(html).toContain('Also select list_timers and cancel_timer, or clear schedule_follow_up and create_schedule.');
  });

  it('shows a message for input that the action does not accept', () => {
    expect(view({ outcome: { kind: 'invalid', field: null } })).toContain('The request was not valid');
  });

  it('has no message and no error at the start', () => {
    const html = view();
    expect(html).toContain('role="alert"></div>');
    expect(html).not.toContain('aria-invalid');
  });
});

describe('focusTarget', () => {
  it('is the wrong field, else the message, else nothing', () => {
    expect(focusTarget({ kind: 'invalid', field: 'name' })).toBe(FIELD_IDS.name);
    expect(focusTarget({ kind: 'invalid', field: 'tools' })).toBe(FIELD_IDS.tools);
    expect(focusTarget({ kind: 'invalid', field: null })).toBe('create-agent-message');
    expect(focusTarget({ kind: 'relogin' })).toBe('create-agent-message');
    expect(focusTarget(failure('other'))).toBe('create-agent-message');
    expect(focusTarget({ kind: 'created', agentId: 'a' })).toBeNull();
    expect(focusTarget(null)).toBeNull();
  });

  it('is the Model field for a refused model', () => {
    expect(focusTarget(failure('model-api-unsupported'))).toBe(FIELD_IDS.model);
  });

  it('is the Name field for a taken name', () => {
    expect(focusTarget(failure('name-taken'))).toBe(FIELD_IDS.name);
  });
});

describe('outcomeAfterChange', () => {
  it('keeps the name while a create runs, so a late name-taken error is about the shown name', () => {
    const name = new RegExp(`<input[^>]*id="${FIELD_IDS.name}"[^>]*>`);
    expect(view({ busy: true }).match(name)?.[0]).toContain('readOnly=""');
    expect(view().match(name)?.[0]).not.toContain('readOnly');
  });

  it('drops the model-api-unsupported error when the user changes the model, and only then', () => {
    expect(outcomeAfterChange(failure('model-api-unsupported'), { model: 'm2' })).toBeNull();
    expect(outcomeAfterChange(failure('model-api-unsupported'), { name: 'x' })).toEqual(failure('model-api-unsupported'));
  });

  it('marks the model as fixed while a create runs, and keeps the select focusable', () => {
    const model = new RegExp(`<select[^>]*id="${FIELD_IDS.model}"[^>]*>`);
    expect(view({ busy: true }).match(model)?.[0]).toContain('aria-disabled="true"');
    expect(view({ busy: true }).match(model)?.[0]).not.toContain('disabled=""');
    expect(view().match(model)?.[0]).not.toContain('aria-disabled="');
  });

  it('drops the name-taken error when the user changes the name, and only then', () => {
    expect(outcomeAfterChange(failure('name-taken'), { name: 'Other' })).toBeNull();
    expect(outcomeAfterChange(failure('name-taken'), { instructions: 'x' })).toEqual(failure('name-taken'));
    expect(outcomeAfterChange(failure('unknown'), { name: 'Other' })).toEqual(failure('unknown'));
    expect(outcomeAfterChange(null, { name: 'Other' })).toBeNull();
  });
});

/** The stubs of one mounted form. `run` collects the started work, as a transition would run it. */
function harness(answer: () => Promise<CreateAgentResult>) {
  const work: Promise<void>[] = [];
  const action = vi.fn(answer);
  const push = vi.fn<(path: string) => void>();
  const show = vi.fn<(outcome: CreateAgentResult | null) => void>();
  const deps: CreateDeps = { action, push, show, run: (task) => void work.push(task()) };
  return { deps, action, push, show, lock: { current: false }, done: () => Promise.all(work) };
}

describe('submitCreate', () => {
  it('calls the action one time for two fast submits', async () => {
    const h = harness(() => Promise.resolve({ kind: 'invalid', field: 'name' }));
    submitCreate(h.lock, INPUT, h.deps);
    submitCreate(h.lock, INPUT, h.deps);
    await h.done();
    expect(h.action).toHaveBeenCalledTimes(1);
    expect(h.action).toHaveBeenCalledWith(INPUT);
  });

  it('goes to the agent page with no base path, and does not create a second time', async () => {
    const h = harness(() => Promise.resolve({ kind: 'created', agentId: 'agent-1' }));
    submitCreate(h.lock, INPUT, h.deps);
    await h.done();
    submitCreate(h.lock, INPUT, h.deps);
    expect(h.push).toHaveBeenCalledWith(`/orgs/${ORG}/agents/agent-1`);
    expect(h.action).toHaveBeenCalledTimes(1);
    // The form stays busy while the next page loads.
    expect(h.show).toHaveBeenLastCalledWith({ kind: 'created', agentId: 'agent-1' });
  });

  it('shows an error, goes nowhere, and permits the next submit', async () => {
    const h = harness(() => Promise.resolve({ kind: 'relogin' }));
    submitCreate(h.lock, INPUT, h.deps);
    await h.done();
    expect(h.show.mock.calls).toEqual([[null], [{ kind: 'relogin' }]]);
    expect(h.push).not.toHaveBeenCalled();
    submitCreate(h.lock, INPUT, h.deps);
    expect(h.action).toHaveBeenCalledTimes(2);
  });

  it('gives `unknown` when the answer of the action is lost', async () => {
    const h = harness(() => Promise.reject(new Error('network')));
    submitCreate(h.lock, INPUT, h.deps);
    await h.done();
    expect(h.show).toHaveBeenLastCalledWith(expect.objectContaining({ kind: 'failure', failure: 'unknown' }));
  });
});
