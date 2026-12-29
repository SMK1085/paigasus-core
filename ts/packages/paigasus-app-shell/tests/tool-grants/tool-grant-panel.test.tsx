// SPDX-License-Identifier: Apache-2.0
// @vitest-environment jsdom
//
// The shared Tools panel (SMA-917, SMA-1111). Each case renders the real panel with real
// useState and a real form submission against stub actions. It checks what the user sees and
// the FormData that the action receives, not the internal state.
import type { ReactNode } from 'react';
import { renderToString } from 'react-dom/server';
import { act, cleanup, render, screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, beforeEach, describe, expect, it, vi, type MockInstance } from 'vitest';
import { TOOLS_COPY, type ToolGrantNoun } from '../../src/tool-grants/copy';
import { ToolGrantPanel, type ToolGrantFormAction, type ToolGrantPanelActions, type ToolGrantPanelView, type ToolGrantResult } from '../../src/tool-grants/tool-grant-panel';
import { inZone } from '../support/providers';

let errorSpy: MockInstance<typeof console.error>;

beforeEach(() => {
  errorSpy = vi.spyOn(console, 'error').mockImplementation(() => undefined);
});

afterEach(() => {
  // Unmount first, so an unmount warning counts. No test may cause a React warning.
  cleanup();
  try {
    expect(errorSpy).not.toHaveBeenCalled();
  } finally {
    errorSpy.mockRestore();
  }
});

const TEAM_PRN = 'prn:pgs:iam::0190a100-0000-7000-8000-0000000000e1:team/0190a1b2-0000-7000-8000-0000000000e2';

// IAM stores the principal PRN as set_by (grant_rpcs.rs step 7), so the tests use a PRN.
const NOUN = 'team';
const PRINCIPAL_PRN = 'prn:pgs:iam:::principal/0190a1e5-0000-7000-8000-0000000000e0';

function view(overrides: Partial<ToolGrantPanelView> = {}): ToolGrantPanelView {
  return {
    subject: { kind: 'node', prn: TEAM_PRN },
    restricted: false,
    revision: '0',
    names: [],
    parentEffective: [
      { name: 'files.read', newNotSelected: false },
      { name: 'files.write', newNotSelected: false },
      { name: 'web.fetch', newNotSelected: false },
    ],
    setByLabel: null,
    setAtLevel: null,
    updatedAt: null,
    canManage: true,
    enforcement: 'enforced',
    ...overrides,
  };
}

function restrictedView(overrides: Partial<ToolGrantPanelView> = {}): ToolGrantPanelView {
  return view({
    restricted: true,
    revision: '3',
    names: [
      { name: 'files.read', state: 'effective', blockedAt: null },
      { name: 'web.fetch', state: 'effective', blockedAt: null },
    ],
    setByLabel: PRINCIPAL_PRN,
    setAtLevel: 'team',
    updatedAt: '2026-12-17',
    ...overrides,
  });
}

const CONFLICT_ERROR = 'conflict: the grant changed';

type Action = ToolGrantFormAction<string>;
type State = ToolGrantResult<string> | null;
type Stubs = { readonly save: ReturnType<typeof vi.fn<Action>>; readonly inherit: ReturnType<typeof vi.fn<Action>>; readonly actions: ToolGrantPanelActions<string> };

function stubs(save: State = { ok: true }, inherit: State = { ok: true }): Stubs {
  const s = vi.fn<Action>(() => Promise.resolve(save));
  const i = vi.fn<Action>(() => Promise.resolve(inherit));
  return { save: s, inherit: i, actions: { save: s, inherit: i } };
}

function panel(v: ToolGrantPanelView, actions: ToolGrantPanelActions<string>, noun: ToolGrantNoun = 'team', heading?: string): ReactNode {
  return inZone(<ToolGrantPanel key="team-1" view={v} noun={noun} {...(heading === undefined ? {} : { heading })} actions={actions} renderError={(error: string) => <p role="alert">{error}</p>} />);
}

function lastForm(stub: ReturnType<typeof vi.fn<Action>>): FormData {
  const call = stub.mock.calls.at(-1);
  if (call === undefined) throw new Error('the action was not called');
  return call[1];
}

function checkbox(name: string): HTMLInputElement {
  const el = screen.getByRole('checkbox', { name });
  if (!(el instanceof HTMLInputElement)) throw new Error('not an input');
  return el;
}

async function refresh(rerender: (ui: ReactNode) => void, ui: ReactNode): Promise<void> {
  await act(() => {
    rerender(ui);
    return Promise.resolve();
  });
}

describe('ToolGrantPanel', () => {
  it('shows_the_api_keys_only_note_always', () => {
    render(panel(view(), stubs().actions));
    expect(screen.getByText(TOOLS_COPY.apiKeysOnly)).toBeDefined();
    cleanup();
    render(panel(restrictedView(), stubs().actions));
    expect(screen.getByText(TOOLS_COPY.apiKeysOnly)).toBeDefined();
  });

  it.each(['off', 'log-only', 'no-tenant-set'] as const)('shows_the_notice_for_each_enforcement_state: %s', (state) => {
    render(panel(view({ enforcement: state }), stubs().actions));
    expect(screen.getByText(TOOLS_COPY.notice[state])).toBeDefined();
  });

  it('shows_no_notice_when_enforced', () => {
    const enforced: ToolGrantPanelView['enforcement'] = 'enforced';
    render(panel(view({ enforcement: enforced }), stubs().actions));
    for (const text of Object.values(TOOLS_COPY.notice)) expect(screen.queryByText(text)).toBeNull();
  });

  it('the_no_tenant_set_notice_does_not_promise_that_the_gateway_applies_grants', () => {
    expect(TOOLS_COPY.notice['no-tenant-set']).toBe(
      'This organization has no tool policy set. The gateway does not apply tool grants until an organization admin saves one and turns tool policies on.',
    );
  });

  it('the_inherits_sentence_is_true_for_a_team_and_a_project', () => {
    expect(TOOLS_COPY.inherits('team')).toBe('This team has no grant. It can use every tool that the organization allows.');
    expect(TOOLS_COPY.inherits('project')).toBe('This project has no grant. It can use every tool that its team allows.');
  });

  it('the_inherits_sentence_is_true_for_a_key', () => {
    render(panel(view(), stubs().actions, 'key'));
    expect(screen.getByText('This key has no grant. Only the levels above it limit its tools.')).toBeInTheDocument();
  });

  it('shows_the_heading_that_the_caller_gives_at_level_3', () => {
    render(panel(view(), stubs().actions, 'key', 'Tools of key pgk_abc123'));
    expect(screen.getByRole('heading', { level: 3 })).toHaveTextContent('Tools of key pgk_abc123');
    cleanup();
    render(panel(view(), stubs().actions));
    expect(screen.queryByRole('heading')).toBeNull();
  });

  it('unrestricted_shows_the_parent_tools_read_only_and_restrict', () => {
    render(panel(view(), stubs().actions));
    expect(screen.getByText(TOOLS_COPY.inherits('team'))).toBeDefined();
    for (const name of ['files.read', 'files.write', 'web.fetch']) {
      const box = checkbox(name);
      expect(box.checked).toBe(true);
      expect(box.disabled).toBe(true);
    }
    expect(screen.getByRole('button', { name: TOOLS_COPY.restrict })).toBeDefined();
    expect(screen.queryByRole('button', { name: TOOLS_COPY.save })).toBeNull();
  });

  it('restrict_selects_every_parent_tool_and_saves_with_revision_zero', async () => {
    const user = userEvent.setup();
    const s = stubs();
    render(panel(view(), s.actions));
    await user.click(screen.getByRole('button', { name: TOOLS_COPY.restrict }));
    await user.click(screen.getByRole('button', { name: TOOLS_COPY.save }));
    await waitFor(() => {
      expect(s.save).toHaveBeenCalledTimes(1);
    });
    const form = lastForm(s.save);
    expect(form.get('expectedRevision')).toBe('0');
    expect(form.get('subjectKind')).toBe('node');
    expect(form.get('subject')).toBe(TEAM_PRN);
    expect(form.getAll('names')).toEqual(['files.read', 'files.write', 'web.fetch']);
    await screen.findByText(TOOLS_COPY.saved);
  });

  it('keeps_blocked_and_out_of_catalog_names_checked_by_default', async () => {
    const user = userEvent.setup();
    const s = stubs();
    const v = restrictedView({
      names: [
        { name: 'files.read', state: 'effective', blockedAt: null },
        { name: 'gone.tool', state: 'not-in-catalog', blockedAt: null },
        { name: 'old.tool', state: 'blocked-above', blockedAt: 'team' },
      ],
    });
    render(panel(v, s.actions));
    expect(screen.getByText(TOOLS_COPY.blockedAt('team'))).toBeDefined();
    expect(screen.getByText(TOOLS_COPY.notInCatalog)).toBeDefined();
    expect(screen.getByText(TOOLS_COPY.unavailableGroup)).toBeDefined();
    expect(checkbox('old.tool').checked).toBe(true);
    expect(checkbox('gone.tool').checked).toBe(true);
    await user.click(screen.getByRole('button', { name: TOOLS_COPY.save }));
    await waitFor(() => {
      expect(s.save).toHaveBeenCalledTimes(1);
    });
    expect(lastForm(s.save).getAll('names').sort()).toEqual(['files.read', 'gone.tool', 'old.tool']);
  });

  it('marks_new_not_selected_tools', () => {
    const v = restrictedView({
      parentEffective: [
        { name: 'files.read', newNotSelected: false },
        { name: 'web.fetch', newNotSelected: false },
        { name: 'fresh.tool', newNotSelected: true },
      ],
    });
    render(panel(v, stubs().actions));
    expect(screen.getByText(TOOLS_COPY.newMark)).toBeDefined();
    expect(checkbox('fresh.tool').checked).toBe(false);
  });

  it('omits_the_new_mark_while_the_tool_is_selected', async () => {
    const user = userEvent.setup();
    const v = restrictedView({
      parentEffective: [
        { name: 'files.read', newNotSelected: false },
        { name: 'web.fetch', newNotSelected: false },
        { name: 'fresh.tool', newNotSelected: true },
      ],
    });
    render(panel(v, stubs().actions));
    expect(screen.getByText(TOOLS_COPY.newMark)).toBeDefined();
    await user.click(checkbox('fresh.tool'));
    expect(checkbox('fresh.tool').checked).toBe(true);
    expect(screen.queryByText(TOOLS_COPY.newMark)).toBeNull();
    await user.click(checkbox('fresh.tool'));
    expect(screen.getByText(TOOLS_COPY.newMark)).toBeDefined();
  });

  it('shows_set_by_and_level', () => {
    render(panel(restrictedView(), stubs().actions));
    const line = screen.getByText(`Last saved by ${PRINCIPAL_PRN}, a team admin, on 17 Dec 2026.`);
    // A long PRN must wrap in the layout.
    expect(line.className).toContain('break-all');
    cleanup();
    render(panel(restrictedView({ setAtLevel: null }), stubs().actions));
    expect(screen.getByText(`Last saved by ${PRINCIPAL_PRN} on 17 Dec 2026.`)).toBeDefined();
  });

  it('shows_the_label_of_the_saver_and_not_the_prn', () => {
    render(panel(restrictedView({ setByLabel: 'You' }), stubs().actions));
    expect(screen.getByText('Last saved by You, a team admin, on 17 Dec 2026.')).toBeDefined();
    cleanup();
    render(panel(restrictedView({ setByLabel: 'Ada Admin' }), stubs().actions));
    expect(screen.getByText('Last saved by Ada Admin, a team admin, on 17 Dec 2026.')).toBeDefined();
    expect(screen.queryByText(new RegExp(PRINCIPAL_PRN))).toBeNull();
  });

  it('cancel_goes_back_to_the_read_only_list_and_sends_nothing', async () => {
    const user = userEvent.setup();
    const s = stubs();
    render(panel(view(), s.actions));
    expect(screen.queryByRole('button', { name: TOOLS_COPY.cancel })).toBeNull();
    await user.click(screen.getByRole('button', { name: TOOLS_COPY.restrict }));
    await user.click(checkbox('files.write'));
    expect(checkbox('files.write').checked).toBe(false);
    await user.click(screen.getByRole('button', { name: TOOLS_COPY.cancel }));
    expect(s.save).not.toHaveBeenCalled();
    expect(s.inherit).not.toHaveBeenCalled();
    expect(screen.getByText(TOOLS_COPY.inherits(NOUN))).toBeDefined();
    for (const name of ['files.read', 'files.write', 'web.fetch']) {
      expect(checkbox(name).checked).toBe(true);
      expect(checkbox(name).disabled).toBe(true);
    }
    expect(screen.queryByRole('button', { name: TOOLS_COPY.save })).toBeNull();
    expect(screen.queryByRole('button', { name: TOOLS_COPY.cancel })).toBeNull();
    // Restrict again starts from every parent tool, not from the dropped selection.
    await user.click(screen.getByRole('button', { name: TOOLS_COPY.restrict }));
    for (const name of ['files.read', 'files.write', 'web.fetch']) expect(checkbox(name).checked).toBe(true);
  });

  it('cancel_is_only_in_the_edit_state_of_an_unrestricted_subject', () => {
    render(panel(restrictedView(), stubs().actions));
    expect(screen.queryByRole('button', { name: TOOLS_COPY.cancel })).toBeNull();
  });

  it('cancel_is_disabled_while_the_action_is_pending', async () => {
    const user = userEvent.setup();
    let release: (state: State) => void = () => undefined;
    const s = stubs();
    s.save.mockImplementation(
      () =>
        new Promise<State>((resolve) => {
          release = resolve;
        }),
    );
    render(panel(view(), s.actions));
    await user.click(screen.getByRole('button', { name: TOOLS_COPY.restrict }));
    await user.click(screen.getByRole('button', { name: TOOLS_COPY.save }));
    await waitFor(() => {
      expect(screen.getByRole('button', { name: TOOLS_COPY.cancel }).hasAttribute('disabled')).toBe(true);
    });
    await act(async () => {
      release({ ok: true });
      await Promise.resolve();
    });
    await screen.findByText(TOOLS_COPY.saved);
  });

  it('inherit_all_needs_a_confirm_and_sends_the_revision', async () => {
    const user = userEvent.setup();
    const s = stubs();
    render(panel(restrictedView(), s.actions));
    await user.click(screen.getByRole('button', { name: TOOLS_COPY.inheritAll }));
    expect(s.inherit).not.toHaveBeenCalled();
    await user.click(screen.getByRole('button', { name: TOOLS_COPY.inheritConfirmLabel }));
    await waitFor(() => {
      expect(s.inherit).toHaveBeenCalledTimes(1);
    });
    const form = lastForm(s.inherit);
    expect(form.get('expectedRevision')).toBe('3');
    expect(form.get('subject')).toBe(TEAM_PRN);
    expect(s.save).not.toHaveBeenCalled();
    await screen.findByText(TOOLS_COPY.inherited);
  });

  it('inherit_all_runs_in_a_transition_without_a_react_error', async () => {
    const user = userEvent.setup();
    const s = stubs();
    render(panel(restrictedView(), s.actions));
    await user.click(screen.getByRole('button', { name: TOOLS_COPY.inheritAll }));
    await user.click(screen.getByRole('button', { name: TOOLS_COPY.inheritConfirmLabel }));
    await screen.findByText(TOOLS_COPY.inherited);
    expect(errorSpy).not.toHaveBeenCalled();
  });

  it('asks in a dialog before it removes the grant, and keeps a refusal there', async () => {
    const user = userEvent.setup();
    const s = stubs({ ok: true }, { ok: false, error: 'refused' });
    render(panel(restrictedView(), s.actions));
    await user.click(screen.getByRole('button', { name: 'Inherit all' }));
    expect(s.inherit).not.toHaveBeenCalled();
    const dialog = screen.getByRole('alertdialog');
    expect(dialog).toHaveAttribute('data-testid', 'tool-grant-inherit');
    expect(dialog).toHaveTextContent(TOOLS_COPY.inheritConfirm('team'));
    await user.click(within(dialog).getByRole('button', { name: 'Remove grant' }));
    expect(await within(dialog).findByRole('alert')).toHaveTextContent('refused');
    expect(screen.getByRole('alertdialog')).toBe(dialog);
    // One alert only: the panel does not repeat the refusal behind the dialog.
    expect(screen.getAllByRole('alert', { hidden: true })).toHaveLength(1);
    // After Cancel the refusal stays in the panel.
    await user.click(within(dialog).getByRole('button', { name: TOOLS_COPY.cancel }));
    expect(screen.queryByRole('alertdialog')).toBeNull();
    expect(within(screen.getByTestId('tool-grant-result')).getByRole('alert')).toHaveTextContent('refused');
    // A new question does not show the old refusal.
    await user.click(screen.getByRole('button', { name: 'Inherit all' }));
    expect(within(screen.getByRole('alertdialog')).queryByRole('alert')).toBeNull();
  });

  it('keeps_the_dialog_open_and_pending_while_inherit_runs', async () => {
    const user = userEvent.setup();
    let release: (state: State) => void = () => undefined;
    const s = stubs();
    s.inherit.mockImplementation(
      () =>
        new Promise<State>((resolve) => {
          release = resolve;
        }),
    );
    render(panel(restrictedView(), s.actions));
    await user.click(screen.getByRole('button', { name: TOOLS_COPY.inheritAll }));
    const dialog = screen.getByRole('alertdialog');
    const confirm = within(dialog).getByRole('button', { name: TOOLS_COPY.inheritConfirmLabel });
    await user.click(confirm);
    await waitFor(() => {
      expect(confirm).toBeDisabled();
    });
    await user.keyboard('{Escape}');
    expect(screen.getByRole('alertdialog')).toBe(dialog);
    await act(async () => {
      release({ ok: true });
      await Promise.resolve();
    });
    await screen.findByText(TOOLS_COPY.inherited);
    expect(screen.queryByRole('alertdialog')).toBeNull();
    expect(s.inherit).toHaveBeenCalledTimes(1);
  });

  it('closes_the_dialog_and_shows_a_conflict_beside_the_new_data_after_a_refresh', async () => {
    const user = userEvent.setup();
    const s = stubs({ ok: true }, { ok: false, error: CONFLICT_ERROR });
    const { rerender } = render(panel(restrictedView(), s.actions));
    await user.click(screen.getByRole('button', { name: TOOLS_COPY.inheritAll }));
    await user.click(screen.getByRole('button', { name: TOOLS_COPY.inheritConfirmLabel }));
    await within(screen.getByRole('alertdialog')).findByRole('alert');
    // The refreshed page has a new revision. The question was about the old data.
    await refresh(rerender, panel(restrictedView({ revision: '4' }), s.actions));
    expect(screen.queryByRole('alertdialog')).toBeNull();
    expect(within(screen.getByTestId('tool-grant-result')).getByRole('alert')).toHaveTextContent(CONFLICT_ERROR);
  });

  it('keeps_the_status_and_moves_the_focus_to_it_when_the_refresh_removes_inherit_all', async () => {
    const user = userEvent.setup();
    const s = stubs();
    let release: (state: State) => void = () => undefined;
    s.inherit.mockImplementation(
      () =>
        new Promise<State>((resolve) => {
          release = resolve;
        }),
    );
    const { rerender } = render(panel(restrictedView(), s.actions));
    await user.click(screen.getByRole('button', { name: TOOLS_COPY.inheritAll }));
    await user.click(screen.getByRole('button', { name: TOOLS_COPY.inheritConfirmLabel }));
    await act(async () => {
      rerender(panel(view(), s.actions));
      release({ ok: true });
      await Promise.resolve();
    });
    await screen.findByText(TOOLS_COPY.inherited);
    expect(screen.queryByRole('alertdialog')).toBeNull();
    await waitFor(() => {
      expect(screen.getByTestId('tool-grant-result')).toHaveFocus();
    });
  });

  it('moves_the_focus_to_the_result_when_a_conflict_closes_the_dialog', async () => {
    const user = userEvent.setup();
    const s = stubs({ ok: true }, { ok: false, error: CONFLICT_ERROR });
    const { rerender } = render(panel(restrictedView(), s.actions));
    await user.click(screen.getByRole('button', { name: TOOLS_COPY.inheritAll }));
    await user.click(screen.getByRole('button', { name: TOOLS_COPY.inheritConfirmLabel }));
    await within(screen.getByRole('alertdialog')).findByRole('alert');
    // "Inherit all" stays after a conflict, but it can be far from the message.
    await refresh(rerender, panel(restrictedView({ revision: '4' }), s.actions));
    await waitFor(() => {
      expect(screen.getByTestId('tool-grant-result')).toHaveFocus();
    });
  });

  it('returns_the_focus_to_inherit_all_after_cancel_that_follows_a_closed_question', async () => {
    const user = userEvent.setup();
    const s = stubs();
    const { rerender } = render(panel(restrictedView(), s.actions));
    await user.click(screen.getByRole('button', { name: TOOLS_COPY.inheritAll }));
    await refresh(rerender, panel(restrictedView({ revision: '4' }), s.actions));
    await user.click(screen.getByRole('button', { name: TOOLS_COPY.inheritAll }));
    await user.click(within(screen.getByRole('alertdialog')).getByRole('button', { name: TOOLS_COPY.cancel }));
    await waitFor(() => {
      expect(screen.getByRole('button', { name: TOOLS_COPY.inheritAll })).toHaveFocus();
    });
  });

  it('does_not_open_the_dialog_again_when_the_manage_permission_comes_back', async () => {
    const user = userEvent.setup();
    const s = stubs();
    const { rerender } = render(panel(restrictedView(), s.actions));
    await user.click(screen.getByRole('button', { name: TOOLS_COPY.inheritAll }));
    await refresh(rerender, panel(restrictedView({ canManage: false }), s.actions));
    expect(screen.queryByRole('alertdialog')).toBeNull();
    await refresh(rerender, panel(restrictedView(), s.actions));
    expect(screen.queryByRole('alertdialog')).toBeNull();
  });

  // The refreshed page can give the same revision and manage permission after a removal, for
  // example from a stale read. The closed question must not come back.
  async function removeGrant(user: ReturnType<typeof userEvent.setup>): Promise<void> {
    await user.click(screen.getByRole('button', { name: TOOLS_COPY.inheritAll }));
    await user.click(screen.getByRole('button', { name: TOOLS_COPY.inheritConfirmLabel }));
    await screen.findByText(TOOLS_COPY.inherited);
    expect(screen.queryByRole('alertdialog')).toBeNull();
  }

  it('does_not_open_the_dialog_again_on_an_edit_after_a_removal', async () => {
    const user = userEvent.setup();
    const s = stubs();
    const { rerender } = render(panel(restrictedView(), s.actions));
    await removeGrant(user);
    await refresh(rerender, panel(restrictedView(), s.actions));
    await user.click(checkbox('files.read'));
    expect(screen.queryByRole('alertdialog')).toBeNull();
    expect(checkbox('files.read').checked).toBe(false);
  });

  it('does_not_open_the_dialog_again_on_a_save_after_a_removal', async () => {
    const user = userEvent.setup();
    const s = stubs();
    let release: (state: State) => void = () => undefined;
    s.save.mockImplementation(
      () =>
        new Promise<State>((resolve) => {
          release = resolve;
        }),
    );
    const { rerender } = render(panel(restrictedView(), s.actions));
    await removeGrant(user);
    await refresh(rerender, panel(restrictedView(), s.actions));
    await user.click(screen.getByRole('button', { name: TOOLS_COPY.save }));
    await waitFor(() => {
      expect(s.save).toHaveBeenCalledTimes(1);
    });
    const whilePending = screen.queryByRole('alertdialog');
    // React keeps async transitions together, so an action that never ends blocks the later tests.
    await act(async () => {
      release({ ok: true });
      await Promise.resolve();
    });
    expect(whilePending).toBeNull();
    await screen.findByText(TOOLS_COPY.saved);
    expect(screen.queryByRole('alertdialog')).toBeNull();
  });

  it('asks_again_when_the_user_clicks_inherit_all_after_a_removal', async () => {
    const user = userEvent.setup();
    const s = stubs();
    render(panel(restrictedView(), s.actions));
    await removeGrant(user);
    await user.click(screen.getByRole('button', { name: TOOLS_COPY.inheritAll }));
    expect(screen.getByRole('alertdialog')).toBeInTheDocument();
    await user.click(screen.getByRole('button', { name: TOOLS_COPY.inheritConfirmLabel }));
    await waitFor(() => {
      expect(s.inherit).toHaveBeenCalledTimes(2);
    });
    await screen.findByText(TOOLS_COPY.inherited);
    expect(screen.queryByRole('alertdialog')).toBeNull();
  });

  it('names_the_object_in_the_confirm_dialog', async () => {
    const user = userEvent.setup();
    render(panel(restrictedView(), stubs().actions, 'key', 'Tools of key pk_12'));
    await user.click(screen.getByRole('button', { name: TOOLS_COPY.inheritAll }));
    expect(screen.getByRole('alertdialog')).toHaveAccessibleDescription(/allows\.\s*Tools of key pk_12$/);
  });

  it('names_the_object_in_the_dialog_only_when_the_page_shows_no_panel_heading', async () => {
    const user = userEvent.setup();
    render(inZone(<ToolGrantPanel view={restrictedView()} noun="team" subjectName="Platform" actions={stubs().actions} renderError={(error: string) => <p role="alert">{error}</p>} />));
    expect(screen.queryByRole('heading')).toBeNull();
    expect(screen.queryByText('Platform')).toBeNull();
    await user.click(screen.getByRole('button', { name: TOOLS_COPY.inheritAll }));
    expect(screen.getByRole('alertdialog')).toHaveAccessibleDescription(/allows\.\s*Platform$/);
  });

  it('shows_a_rejected_inherit_in_the_dialog', async () => {
    const user = userEvent.setup();
    const s = stubs();
    s.inherit.mockImplementation(() => Promise.reject(new Error('network down')));
    render(panel(restrictedView(), s.actions));
    await user.click(screen.getByRole('button', { name: TOOLS_COPY.inheritAll }));
    await user.click(screen.getByRole('button', { name: TOOLS_COPY.inheritConfirmLabel }));
    expect(await within(screen.getByRole('alertdialog')).findByRole('alert')).toHaveTextContent(TOOLS_COPY.unreached);
  });

  it('sends_only_the_subject_and_the_revision_with_inherit', async () => {
    const user = userEvent.setup();
    const s = stubs();
    render(panel(restrictedView({ revision: '7' }), s.actions));
    await user.click(screen.getByRole('button', { name: TOOLS_COPY.inheritAll }));
    await user.click(screen.getByRole('button', { name: TOOLS_COPY.inheritConfirmLabel }));
    await waitFor(() => {
      expect(s.inherit).toHaveBeenCalledTimes(1);
    });
    expect(Object.fromEntries(lastForm(s.inherit))).toEqual({ subjectKind: 'node', subject: TEAM_PRN, expectedRevision: '7' });
    await screen.findByText(TOOLS_COPY.inherited);
  });

  it('writes_the_date_in_the_shared_format', () => {
    render(panel(restrictedView({ setByLabel: 'Ada Admin' }), stubs().actions));
    expect(screen.getByText('Last saved by Ada Admin, a team admin, on 17 Dec 2026.')).toBeInTheDocument();
  });

  it('sends_the_id_of_a_key_subject', async () => {
    const user = userEvent.setup();
    const s = stubs();
    render(panel(view({ subject: { kind: 'key', id: 'k-1' } }), s.actions, 'key'));
    await user.click(screen.getByRole('button', { name: TOOLS_COPY.restrict }));
    await user.click(screen.getByRole('button', { name: TOOLS_COPY.save }));
    await waitFor(() => {
      expect(s.save).toHaveBeenCalledTimes(1);
    });
    expect(lastForm(s.save).get('subjectKind')).toBe('key');
    expect(lastForm(s.save).get('subject')).toBe('k-1');
    await screen.findByText(TOOLS_COPY.saved);
  });

  it('read_only_without_manage', () => {
    render(panel(restrictedView({ canManage: false }), stubs().actions));
    expect(screen.getByText(TOOLS_COPY.readOnly)).toBeDefined();
    expect(TOOLS_COPY.readOnly.toLowerCase()).not.toContain('admin');
    expect(screen.queryByRole('button', { name: TOOLS_COPY.save })).toBeNull();
    expect(screen.queryByRole('button', { name: TOOLS_COPY.inheritAll })).toBeNull();
    expect(screen.queryByRole('button', { name: TOOLS_COPY.restrict })).toBeNull();
    expect(checkbox('files.read').disabled).toBe(true);
    cleanup();
    render(panel(view({ canManage: false }), stubs().actions));
    expect(screen.queryByRole('button', { name: TOOLS_COPY.restrict })).toBeNull();
  });

  it('shows_the_empty_warning_when_nothing_is_selected', async () => {
    const user = userEvent.setup();
    render(panel(restrictedView(), stubs().actions));
    expect(screen.queryByText(TOOLS_COPY.emptyWarning)).toBeNull();
    await user.click(checkbox('files.read'));
    await user.click(checkbox('web.fetch'));
    expect(screen.getByText(TOOLS_COPY.emptyWarning)).toBeDefined();
  });

  it('shows_the_empty_catalog_message_only_when_there_are_no_items', async () => {
    const user = userEvent.setup();
    render(panel(restrictedView({ names: [], parentEffective: [] }), stubs().actions));
    expect(screen.getByText(TOOLS_COPY.emptyCatalog)).toBeDefined();
    // The text is also true when the level above allows no tool.
    expect(TOOLS_COPY.emptyCatalog).toBe('There are no tools to select. The level above allows none, or the tool catalog is empty.');
    cleanup();
    render(panel(restrictedView(), stubs().actions));
    expect(screen.queryByText(TOOLS_COPY.emptyCatalog)).toBeNull();
    await user.type(screen.getByRole('searchbox'), 'zzzz');
    expect(screen.getByText('Nothing matches.')).toBeDefined();
    expect(screen.queryByText(TOOLS_COPY.emptyCatalog)).toBeNull();
  });

  it('a_success_keeps_the_message_and_resets_the_editor', async () => {
    const user = userEvent.setup();
    const s = stubs({ ok: true });
    const first = restrictedView();
    const { rerender } = render(panel(first, s.actions));
    await user.click(checkbox('files.read'));
    await user.click(screen.getByRole('button', { name: TOOLS_COPY.save }));
    await screen.findByText(TOOLS_COPY.saved);

    // The refreshed page: a new revision and the saved names. The key (the subject) is the same.
    // The server data differs from the selection of the user, so only a reset can show it.
    const next = restrictedView({
      revision: '4',
      names: [
        { name: 'files.read', state: 'effective', blockedAt: null },
        { name: 'files.write', state: 'effective', blockedAt: null },
      ],
    });
    await refresh(rerender, panel(next, s.actions));

    expect(screen.getByText(TOOLS_COPY.saved)).toBeDefined();
    expect(checkbox('files.read').checked).toBe(true);
    expect(checkbox('files.write').checked).toBe(true);
    expect(checkbox('web.fetch').checked).toBe(false);
  });

  it('the_next_save_sends_the_new_revision', async () => {
    const user = userEvent.setup();
    const s = stubs({ ok: true });
    const { rerender } = render(panel(restrictedView(), s.actions));
    await user.click(screen.getByRole('button', { name: TOOLS_COPY.save }));
    await screen.findByText(TOOLS_COPY.saved);
    await refresh(rerender, panel(restrictedView({ revision: '4' }), s.actions));
    await user.click(screen.getByRole('button', { name: TOOLS_COPY.save }));
    await waitFor(() => {
      expect(s.save).toHaveBeenCalledTimes(2);
    });
    expect(lastForm(s.save).get('expectedRevision')).toBe('4');
  });

  it('a_failed_save_keeps_the_selection', async () => {
    const user = userEvent.setup();
    const s = stubs({ ok: false, error: CONFLICT_ERROR });
    const { rerender } = render(panel(restrictedView(), s.actions));
    await user.click(checkbox('files.write'));
    await user.click(checkbox('files.read'));
    await user.click(screen.getByRole('button', { name: TOOLS_COPY.save }));
    await within(screen.getByTestId('tool-grant-result')).findByRole('alert');
    // The refreshed page: a new view object with the same revision.
    await refresh(rerender, panel(restrictedView(), s.actions));
    expect(checkbox('files.write').checked).toBe(true);
    expect(checkbox('files.read').checked).toBe(false);
    expect(checkbox('web.fetch').checked).toBe(true);
    await user.click(screen.getByRole('button', { name: TOOLS_COPY.save }));
    await waitFor(() => {
      expect(s.save).toHaveBeenCalledTimes(2);
    });
    expect(lastForm(s.save).getAll('names').sort()).toEqual(['files.write', 'web.fetch']);
  });

  it('a_rejected_action_shows_an_error_and_does_not_throw', async () => {
    const user = userEvent.setup();
    const s = stubs();
    s.save.mockImplementation(() => Promise.reject(new Error('network down')));
    render(panel(restrictedView(), s.actions));
    await user.click(screen.getByRole('button', { name: TOOLS_COPY.save }));
    const region = screen.getByTestId('tool-grant-result');
    await within(region).findByText(TOOLS_COPY.unreached);
    expect(within(region).getByTestId('form-error')).toHaveAttribute('data-presentation', 'generic');
    // The panel is still mounted, and the user can try again.
    expect(screen.getByRole('button', { name: TOOLS_COPY.save })).toBeDefined();
  });

  it('an_enter_in_the_search_does_not_save', async () => {
    const user = userEvent.setup();
    const s = stubs();
    render(panel(restrictedView(), s.actions));
    await user.type(screen.getByRole('searchbox'), 'files{Enter}');
    expect(s.save).not.toHaveBeenCalled();
  });

  // The search box stays enabled on purpose: it holds no grant data. The checkboxes and the buttons are disabled.
  it('the_checkboxes_and_buttons_are_disabled_while_the_action_is_pending', async () => {
    const user = userEvent.setup();
    let release: (state: State) => void = () => undefined;
    const s = stubs();
    s.save.mockImplementation(
      () =>
        new Promise<State>((resolve) => {
          release = resolve;
        }),
    );
    render(panel(restrictedView(), s.actions));
    await user.click(screen.getByRole('button', { name: TOOLS_COPY.save }));
    await waitFor(() => {
      expect(screen.getByRole('button', { name: TOOLS_COPY.save }).hasAttribute('disabled')).toBe(true);
    });
    expect(checkbox('files.read').disabled).toBe(true);
    expect(screen.getByRole('button', { name: TOOLS_COPY.inheritAll }).hasAttribute('disabled')).toBe(true);
    await act(async () => {
      release({ ok: true });
      await Promise.resolve();
    });
    await screen.findByText(TOOLS_COPY.saved);
    expect(screen.getByRole('button', { name: TOOLS_COPY.save }).hasAttribute('disabled')).toBe(false);
  });

  it('shows_a_parent_tool_that_a_refresh_adds_to_an_unrestricted_list', async () => {
    const s = stubs();
    const { rerender } = render(panel(view(), s.actions));
    const more = view({ parentEffective: [...view().parentEffective, { name: 'zip.pack', newNotSelected: false }] });
    await refresh(rerender, panel(more, s.actions));
    for (const name of ['files.read', 'files.write', 'web.fetch', 'zip.pack']) expect(checkbox(name).checked).toBe(true);
  });

  it('the_saved_message_goes_away_when_the_admin_changes_a_checkbox', async () => {
    const user = userEvent.setup();
    const s = stubs();
    const { rerender } = render(panel(restrictedView(), s.actions));
    await user.click(screen.getByRole('button', { name: TOOLS_COPY.save }));
    await screen.findByText(TOOLS_COPY.saved);
    // The refresh remounts the editor. That is not an edit.
    await refresh(rerender, panel(restrictedView({ revision: '4' }), s.actions));
    expect(screen.getByText(TOOLS_COPY.saved)).toBeDefined();
    await user.click(checkbox('files.read'));
    expect(screen.queryByText(TOOLS_COPY.saved)).toBeNull();
  });

  it('the_saved_message_goes_away_after_restrict', async () => {
    const user = userEvent.setup();
    const s = stubs({ ok: true }, { ok: true });
    const { rerender } = render(panel(restrictedView(), s.actions));
    await user.click(screen.getByRole('button', { name: TOOLS_COPY.inheritAll }));
    await user.click(screen.getByRole('button', { name: TOOLS_COPY.inheritConfirmLabel }));
    await screen.findByText(TOOLS_COPY.inherited);
    await refresh(rerender, panel(view({ revision: '0' }), s.actions));
    expect(screen.getByText(TOOLS_COPY.inherited)).toBeDefined();
    await user.click(screen.getByRole('button', { name: TOOLS_COPY.restrict }));
    expect(screen.queryByText(TOOLS_COPY.inherited)).toBeNull();
  });

  it('an_old_error_is_hidden_while_the_next_save_is_pending', async () => {
    const user = userEvent.setup();
    const s = stubs({ ok: false, error: CONFLICT_ERROR });
    render(panel(restrictedView(), s.actions));
    await user.click(screen.getByRole('button', { name: TOOLS_COPY.save }));
    await within(screen.getByTestId('tool-grant-result')).findByRole('alert');
    let release: (state: State) => void = () => undefined;
    s.save.mockImplementation(
      () =>
        new Promise<State>((resolve) => {
          release = resolve;
        }),
    );
    await user.click(screen.getByRole('button', { name: TOOLS_COPY.save }));
    await waitFor(() => {
      expect(screen.getByRole('button', { name: TOOLS_COPY.save }).hasAttribute('disabled')).toBe(true);
    });
    expect(screen.queryByRole('alert')).toBeNull();
    // React keeps async transitions together, so an action that never ends blocks the later tests.
    await act(async () => {
      release({ ok: true });
      await Promise.resolve();
    });
    await screen.findByText(TOOLS_COPY.saved);
  });

  it('a_repeated_error_shows_again_after_an_edit', async () => {
    const user = userEvent.setup();
    const s = stubs({ ok: false, error: CONFLICT_ERROR });
    render(panel(restrictedView(), s.actions));
    await user.click(screen.getByRole('button', { name: TOOLS_COPY.save }));
    await within(screen.getByTestId('tool-grant-result')).findByRole('alert');
    // An edit dismisses the error.
    await user.click(checkbox('files.read'));
    expect(screen.queryByRole('alert')).toBeNull();
    // The next save fails with the same error in a new result object. It shows again.
    s.save.mockImplementation(() => Promise.resolve({ ok: false, error: CONFLICT_ERROR }));
    await user.click(screen.getByRole('button', { name: TOOLS_COPY.save }));
    await within(screen.getByTestId('tool-grant-result')).findByRole('alert');
    expect(s.save).toHaveBeenCalledTimes(2);
  });

  it('the_server_render_disables_save_and_inherit_until_hydration', () => {
    const html = renderToString(panel(restrictedView(), stubs().actions));
    const save = /<button[^>]*>Save tools<\/button>/.exec(html);
    const inherit = /<button[^>]*>Inherit all<\/button>/.exec(html);
    expect(save?.[0]).toMatch(/ disabled=""/);
    expect(inherit?.[0]).toMatch(/ disabled=""/);
    expect(html).toMatch(/<input[^>]*type="checkbox"[^>]* disabled=""/);
  });

  it('without_manage_the_picker_is_not_inside_a_form', () => {
    render(panel(restrictedView({ canManage: false }), stubs().actions));
    expect(screen.getByRole('searchbox').closest('form')).toBeNull();
  });

  it('shows_the_empty_warning_when_only_names_outside_the_items_are_selected', async () => {
    // Every stored name is an item, so the warning follows the items that are selected.
    const user = userEvent.setup();
    render(panel(restrictedView({ names: [{ name: 'files.read', state: 'effective', blockedAt: null }] }), stubs().actions));
    expect(screen.queryByText(TOOLS_COPY.emptyWarning)).toBeNull();
    await user.click(checkbox('files.read'));
    expect(screen.getByText(TOOLS_COPY.emptyWarning)).toBeDefined();
  });
});

describe('a lost manage permission', () => {
  it('a_lost_manage_permission_shows_the_stored_names', async () => {
    const user = userEvent.setup();
    const s = stubs();
    const { rerender } = render(panel(restrictedView(), s.actions));
    await user.click(checkbox('files.write'));
    expect(checkbox('files.write').checked).toBe(true);
    // The revision stays. Only canManage changes.
    await refresh(rerender, panel(restrictedView({ canManage: false }), s.actions));
    expect(checkbox('files.read').checked).toBe(true);
    expect(checkbox('web.fetch').checked).toBe(true);
    expect(checkbox('files.write').checked).toBe(false);
  });

  it('a_lost_manage_permission_after_restrict_shows_the_inherited_list', async () => {
    const user = userEvent.setup();
    const s = stubs();
    const { rerender } = render(panel(view(), s.actions));
    await user.click(screen.getByRole('button', { name: TOOLS_COPY.restrict }));
    await user.click(checkbox('files.write'));
    await refresh(rerender, panel(view({ canManage: false }), s.actions));
    expect(screen.getByText(TOOLS_COPY.inherits('team'))).toBeDefined();
    for (const name of ['files.read', 'files.write', 'web.fetch']) expect(checkbox(name).checked).toBe(true);
  });
});
