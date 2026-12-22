// SPDX-License-Identifier: Apache-2.0
import { render, screen, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { useState, type ReactElement } from 'react';
import { describe, expect, it, vi } from 'vitest';
import { expectNoAxeViolations } from './axe';
import { ChecklistPicker, namespaceOf, type ChecklistItem } from '../src/components/checklist-picker';

const ITEMS: ChecklistItem[] = [{ value: 'web.search' }, { value: 'github.create_issue' }, { value: 'github.list_repos' }, { value: 'plain' }];

interface HarnessProps {
  items?: readonly ChecklistItem[];
  initial?: readonly string[];
  onChange?: (next: ReadonlySet<string>) => void;
  readOnly?: boolean | undefined;
  emptyMessage?: string | undefined;
  formOnSubmit?: () => void;
  flat?: boolean | undefined;
}

function Harness({ items = ITEMS, initial = [], onChange, readOnly, emptyMessage, formOnSubmit, flat }: HarnessProps): ReactElement {
  const [selected, setSelected] = useState<ReadonlySet<string>>(() => new Set(initial));
  return (
    <form
      aria-label="grants"
      onSubmit={(e) => {
        e.preventDefault();
        formOnSubmit?.();
      }}
    >
      <ChecklistPicker
        items={items}
        selected={selected}
        onSelectedChange={(next) => {
          onChange?.(next);
          setSelected(next);
        }}
        label="Tools"
        name="names"
        readOnly={readOnly}
        emptyMessage={emptyMessage}
        flat={flat}
      />
    </form>
  );
}

function formOf(): HTMLFormElement {
  return screen.getByRole('form', { name: 'grants' });
}

describe('namespaceOf', () => {
  it('namespace_of_takes_the_text_before_the_first_dot', () => {
    expect(namespaceOf('github.create_issue')).toBe('github');
    expect(namespaceOf('a.b.c')).toBe('a');
    expect(namespaceOf('plain')).toBe('');
    expect(namespaceOf('.x')).toBe('');
  });
});

describe('ChecklistPicker', () => {
  it('groups_items_by_namespace_with_other_last', () => {
    render(<Harness />);
    const legends = Array.from(document.querySelectorAll('fieldset fieldset > legend')).map((l) => l.textContent);
    expect(legends).toEqual(['github', 'web', 'Other']);
  });

  it('toggles_one_item', async () => {
    const onChange = vi.fn();
    render(<Harness onChange={onChange} />);
    await userEvent.click(screen.getByLabelText('web.search'));
    expect(onChange).toHaveBeenCalledTimes(1);
    expect([...(onChange.mock.calls[0]?.[0] as Set<string>)]).toEqual(['web.search']);
  });

  it('filters_by_search_case_insensitively', async () => {
    render(<Harness />);
    const box = screen.getByRole('searchbox', { name: 'Search' });
    await userEvent.type(box, 'CREATE');
    expect(screen.getByLabelText('github.create_issue')).toBeInTheDocument();
    expect(screen.queryByLabelText('github.list_repos')).toBeNull();
    expect(screen.queryByLabelText('web.search')).toBeNull();
    await userEvent.clear(box);
    await userEvent.type(box, 'zzz');
    expect(screen.getByText('Nothing matches.')).toBeInTheDocument();
  });

  it('shows_the_empty_message_prop', () => {
    render(<Harness items={[]} emptyMessage="The tool catalog is empty." />);
    expect(screen.getByText('The tool catalog is empty.')).toBeInTheDocument();
  });

  it('submits_every_selected_value_while_the_filter_hides_some', async () => {
    render(<Harness />);
    await userEvent.click(screen.getByLabelText('web.search'));
    await userEvent.click(screen.getByLabelText('github.create_issue'));
    await userEvent.type(screen.getByRole('searchbox'), 'web');
    expect(screen.queryByLabelText('github.create_issue')).toBeNull();
    expect(new FormData(formOf()).getAll('names')).toEqual(['web.search', 'github.create_issue']);
  });

  it('enter_in_the_search_does_not_submit_the_form', async () => {
    const spy = vi.fn();
    render(<Harness formOnSubmit={spy} />);
    const box = screen.getByRole('searchbox');
    await userEvent.type(box, 'a{Enter}');
    expect(spy).not.toHaveBeenCalled();
    expect(new FormData(formOf()).has((box as HTMLInputElement).name)).toBe(false);
  });

  it('ignores_a_selected_value_that_is_not_an_item', () => {
    render(<Harness initial={['gone.tool', 'web.search']} />);
    expect(new FormData(formOf()).getAll('names')).toEqual(['web.search']);
    expect(screen.getByText('1 of 4 selected')).toBeInTheDocument();
  });

  it('keeps_a_value_that_is_not_an_item_when_the_user_changes_another', async () => {
    const onChange = vi.fn();
    render(<Harness initial={['gone.tool']} onChange={onChange} />);
    await userEvent.click(screen.getByLabelText('web.search'));
    expect([...(onChange.mock.calls[0]?.[0] as Set<string>)].sort()).toEqual(['gone.tool', 'web.search']);
  });

  it('the_group_box_selects_only_visible_items', async () => {
    const onChange = vi.fn();
    render(<Harness onChange={onChange} />);
    await userEvent.type(screen.getByRole('searchbox'), 'create');
    await userEvent.click(screen.getByRole('checkbox', { name: 'Select all in github' }));
    expect([...(onChange.mock.calls[0]?.[0] as Set<string>)]).toEqual(['github.create_issue']);
  });

  it('the_group_box_is_indeterminate_when_partly_selected', async () => {
    render(<Harness initial={['github.create_issue']} />);
    const box = screen.getByRole<HTMLInputElement>('checkbox', { name: 'Select all in github' });
    expect(box.indeterminate).toBe(true);
    expect(box.checked).toBe(false);
    await userEvent.click(screen.getByLabelText('github.list_repos'));
    expect(box.indeterminate).toBe(false);
    expect(box.checked).toBe(true);
  });

  it('the_group_box_state_follows_the_filter', async () => {
    render(<Harness initial={['github.create_issue']} />);
    const box = screen.getByRole<HTMLInputElement>('checkbox', { name: 'Select all in github' });
    expect(box.indeterminate).toBe(true);
    const search = screen.getByRole('searchbox');
    await userEvent.type(search, 'create');
    expect(box.indeterminate).toBe(false);
    expect(box.checked).toBe(true);
    await userEvent.clear(search);
    expect(box.indeterminate).toBe(true);
    expect(box.checked).toBe(false);
  });

  it('the_group_box_deselects_when_every_visible_item_is_selected', async () => {
    const onChange = vi.fn();
    render(<Harness initial={['github.create_issue', 'github.list_repos', 'web.search']} onChange={onChange} />);
    await userEvent.type(screen.getByRole('searchbox'), 'create');
    await userEvent.click(screen.getByRole('checkbox', { name: 'Select all in github' }));
    expect([...(onChange.mock.calls[0]?.[0] as Set<string>)].sort()).toEqual(['github.list_repos', 'web.search']);
  });

  it('the_search_works_in_read_only_mode', async () => {
    const onChange = vi.fn();
    render(<Harness readOnly onChange={onChange} />);
    await userEvent.type(screen.getByRole('searchbox'), 'create');
    expect(screen.getByLabelText('github.create_issue')).toBeInTheDocument();
    expect(screen.queryByLabelText('web.search')).toBeNull();
    expect(onChange).not.toHaveBeenCalled();
  });

  it('read_only_disables_every_checkbox', async () => {
    const onChange = vi.fn();
    render(<Harness readOnly onChange={onChange} />);
    const boxes = screen.getAllByRole('checkbox');
    expect(boxes.length).toBeGreaterThan(0);
    for (const box of boxes) {
      expect(box).toBeDisabled();
      await userEvent.click(box);
    }
    expect(onChange).not.toHaveBeenCalled();
  });

  it('shows_the_mark_and_the_note', () => {
    render(<Harness items={[{ value: 'web.search', mark: 'New, not selected', note: 'Blocked by the team grant' }]} />);
    expect(screen.getByText('New, not selected')).toBeInTheDocument();
    expect(screen.getByText('Blocked by the team grant')).toBeInTheDocument();
    const box = screen.getByRole('checkbox', { name: /web\.search/ });
    expect(within(box.closest('li') as HTMLElement).getByText('Blocked by the team grant')).toBeInTheDocument();
    expect(box).toHaveAccessibleDescription('New, not selected Blocked by the team grant');
  });

  it('shows_the_selected_count', async () => {
    render(<Harness />);
    expect(screen.getByText('0 of 4 selected')).toBeInTheDocument();
    await userEvent.click(screen.getByLabelText('web.search'));
    expect(screen.getByText('1 of 4 selected')).toHaveAttribute('aria-live', 'polite');
  });

  it('flat shows one list with no group and no "Select all"', () => {
    render(<Harness flat />);
    expect(screen.queryByText(/Select all in/)).toBeNull();
    expect(document.querySelector('fieldset fieldset')).toBeNull();
    expect(screen.getAllByRole('list')).toHaveLength(1);
    expect(screen.getAllByRole('checkbox').map((box) => box.closest('li')?.textContent)).toEqual(['web.search', 'github.create_issue', 'github.list_repos', 'plain']);
    expect(screen.getByRole('group', { name: 'Tools' })).toContainElement(screen.getByRole('list'));
  });

  it('a disabled item cannot be toggled', async () => {
    const onChange = vi.fn();
    render(<Harness flat items={[{ value: 'agent_host', disabled: true }, { value: 'web.search' }]} onChange={onChange} />);
    const box = screen.getByRole('checkbox', { name: 'agent_host' });
    expect(box).toBeDisabled();
    await userEvent.click(box);
    expect(onChange).not.toHaveBeenCalled();
    expect(screen.getByRole('checkbox', { name: 'web.search' })).toBeEnabled();
  });

  it('a disabled selected item still submits', () => {
    render(<Harness flat items={[{ value: 'agent_host', disabled: true }, { value: 'web.search' }]} initial={['agent_host']} />);
    const hidden = formOf().querySelectorAll<HTMLInputElement>('input[type="hidden"]');
    expect(Array.from(hidden, (input) => input.value)).toEqual(['agent_host']);
  });

  it('Select all does not change a disabled item', async () => {
    const onChange = vi.fn();
    render(<Harness items={[{ value: 'g.held', disabled: true }, { value: 'g.free', disabled: true }, { value: 'g.open' }]} initial={['g.held']} onChange={onChange} />);
    const all = screen.getByRole<HTMLInputElement>('checkbox', { name: 'Select all in g' });
    // Only the enabled items count, so nothing is selected yet.
    expect(all.checked).toBe(false);
    expect(all.indeterminate).toBe(false);
    await userEvent.click(all);
    expect([...(onChange.mock.lastCall?.[0] as Set<string>)].sort()).toEqual(['g.held', 'g.open']);
    expect(all.checked).toBe(true);
    await userEvent.click(all);
    expect([...(onChange.mock.lastCall?.[0] as Set<string>)]).toEqual(['g.held']);
  });

  it('Select all is disabled when every item in the group is disabled', () => {
    render(<Harness items={[{ value: 'g.held', disabled: true }]} initial={['g.held']} />);
    const all = screen.getByRole<HTMLInputElement>('checkbox', { name: 'Select all in g' });
    expect(all).toBeDisabled();
    expect(all.checked).toBe(false);
  });

  it('has_no_axe_violations', async () => {
    render(<Harness items={[...ITEMS, { value: 'x.y', mark: 'm', note: 'n' }]} initial={['web.search']} />);
    await expectNoAxeViolations();
  });
});
