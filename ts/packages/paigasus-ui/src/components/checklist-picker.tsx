// SPDX-License-Identifier: Apache-2.0
'use client';

import type { ReactElement } from 'react';
import { useId, useMemo, useState } from 'react';
import { cn } from '../lib/cn';

/*
 * Hand-written, not shadcn-generated — see the package README. A searchable checklist that knows
 * nothing about tools or grants. It uses native checkboxes and a native fieldset/legend, one
 * around the list and one per group, so the keyboard and the screen reader work without any ARIA
 * role of our own.
 *
 * The picker sits INSIDE a save form. Two rules keep that form correct: the search input has no
 * `name` and swallows Enter (HTML would submit the form on Enter in a text input), and only the
 * hidden inputs submit — one per selected value that is an item, also for values the filter hides.
 */

export interface ChecklistItem {
  value: string;
  /** Default: value. */
  label?: string;
  /** A short tag after the label, for example "New, not selected". */
  mark?: string;
  /** A second line, for example "Blocked by the team grant". */
  note?: string;
  /** Default: namespaceOf(value). */
  group?: string;
  /** The user cannot change it. A selected disabled item still submits, so a save keeps it. */
  disabled?: boolean;
}

export interface ChecklistPickerProps {
  items: readonly ChecklistItem[];
  selected: ReadonlySet<string>;
  onSelectedChange: (next: ReadonlySet<string>) => void;
  /** The legend of the fieldset, and the accessible name of the list. */
  label: string;
  /** One hidden input per selected value that is in `items`, in items order. */
  name?: string | undefined;
  readOnly?: boolean | undefined;
  /** One list in items order, with no groups and no "Select all". */
  flat?: boolean | undefined;
  searchLabel?: string | undefined;
  emptyMessage?: string | undefined;
  className?: string | undefined;
}

/** The text before the first '.', or '' when there is no dot or the dot is first. */
export function namespaceOf(value: string): string {
  const dot = value.indexOf('.');
  return dot > 0 ? value.slice(0, dot) : '';
}

interface Group {
  name: string;
  items: ChecklistItem[];
}

function GroupBox({ label, checked, indeterminate, disabled, onChange }: { label: string; checked: boolean; indeterminate: boolean; disabled: boolean; onChange: () => void }): ReactElement {
  const id = useId();
  return (
    <div className="flex items-center gap-2">
      <input
        id={id}
        type="checkbox"
        checked={checked}
        disabled={disabled}
        onChange={onChange}
        ref={(el) => {
          if (el !== null) {
            el.indeterminate = indeterminate;
          }
        }}
        className="accent-primary size-4 disabled:cursor-not-allowed disabled:opacity-50"
      />
      <label htmlFor={id} className="text-muted-foreground text-sm">
        {label}
      </label>
    </div>
  );
}

function ItemRow({ item, checked, disabled, onToggle }: { item: ChecklistItem; checked: boolean; disabled: boolean; onToggle: () => void }): ReactElement {
  const id = useId();
  const markId = `${id}-mark`;
  const noteId = `${id}-note`;
  const describedBy = [item.mark === undefined ? undefined : markId, item.note === undefined ? undefined : noteId].filter((part): part is string => part !== undefined).join(' ');
  return (
    <li className="flex items-start gap-2 py-1">
      <input
        id={id}
        type="checkbox"
        checked={checked}
        disabled={disabled}
        onChange={onToggle}
        aria-describedby={describedBy.length > 0 ? describedBy : undefined}
        className="accent-primary mt-0.5 size-4 disabled:cursor-not-allowed disabled:opacity-50"
      />
      <span className="flex min-w-0 flex-col">
        <span className="flex flex-wrap items-baseline gap-2">
          <label htmlFor={id} className="text-foreground text-sm font-medium break-all">
            {item.label ?? item.value}
          </label>
          {item.mark === undefined ? null : (
            <span id={markId} className="text-muted-foreground text-xs">
              {item.mark}
            </span>
          )}
        </span>
        {item.note === undefined ? null : (
          <span id={noteId} className="text-muted-foreground text-sm">
            {item.note}
          </span>
        )}
      </span>
    </li>
  );
}

export function ChecklistPicker({
  items,
  selected,
  onSelectedChange,
  label,
  name,
  readOnly = false,
  flat = false,
  searchLabel = 'Search',
  emptyMessage = 'Nothing matches.',
  className,
}: ChecklistPickerProps): ReactElement {
  const [query, setQuery] = useState('');
  const searchId = useId();

  const needle = query.trim().toLowerCase();
  const visible = useMemo(() => items.filter((item) => needle === '' || item.value.toLowerCase().includes(needle) || (item.label ?? '').toLowerCase().includes(needle)), [items, needle]);

  const groups = useMemo(() => {
    const byName = new Map<string, ChecklistItem[]>();
    for (const item of visible) {
      const key = item.group ?? namespaceOf(item.value);
      const list = byName.get(key);
      if (list === undefined) {
        byName.set(key, [item]);
      } else {
        list.push(item);
      }
    }
    const result: Group[] = Array.from(byName, ([groupName, groupItems]) => ({ name: groupName, items: groupItems }));
    // The '' group goes last; the others sort by name.
    result.sort((a, b) => (a.name === '' ? 1 : b.name === '' ? -1 : a.name < b.name ? -1 : a.name > b.name ? 1 : 0));
    return result;
  }, [visible]);

  // Only a selected value that has an item counts here.
  const selectedItems = items.filter((item) => selected.has(item.value));

  function change(mutate: (next: Set<string>) => void): void {
    const next = new Set(selected);
    mutate(next);
    onSelectedChange(next);
  }

  function renderList(listItems: readonly ChecklistItem[]): ReactElement {
    return (
      <ul className="flex flex-col">
        {listItems.map((item) => (
          <ItemRow
            key={item.value}
            item={item}
            checked={selected.has(item.value)}
            disabled={readOnly || item.disabled === true}
            onToggle={() => {
              change((next) => {
                if (next.has(item.value)) {
                  next.delete(item.value);
                } else {
                  next.add(item.value);
                }
              });
            }}
          />
        ))}
      </ul>
    );
  }

  return (
    <fieldset className={cn('flex flex-col gap-3', className)}>
      <legend className="text-foreground text-sm font-medium">{label}</legend>
      <label htmlFor={searchId} className="sr-only">
        {searchLabel}
      </label>
      <input
        id={searchId}
        type="text"
        role="searchbox"
        autoComplete="off"
        value={query}
        onChange={(e) => {
          setQuery(e.target.value);
        }}
        onKeyDown={(e) => {
          if (e.key === 'Enter') {
            e.preventDefault();
          }
        }}
        placeholder={searchLabel}
        className="border-input bg-background text-foreground placeholder:text-muted-foreground focus-visible:ring-ring rounded-pgs flex h-9 w-full border px-3 py-1 text-sm shadow-sm focus-visible:ring-1 focus-visible:outline-hidden"
      />
      <p aria-live="polite" className="text-muted-foreground text-sm">{`${String(selectedItems.length)} of ${String(items.length)} selected`}</p>
      {name === undefined ? null : selectedItems.map((item) => <input key={item.value} type="hidden" name={name} value={item.value} />)}
      {visible.length === 0 ? <p className="text-muted-foreground text-sm">{emptyMessage}</p> : null}
      {flat
        ? visible.length === 0
          ? null
          : renderList(visible)
        : groups.map((group) => {
            // "Select all" must not change a disabled item, so only the others count.
            const enabled = group.items.filter((item) => item.disabled !== true);
            const picked = enabled.filter((item) => selected.has(item.value)).length;
            const all = enabled.length > 0 && picked === enabled.length;
            const heading = group.name === '' ? 'Other' : group.name;
            return (
              <fieldset key={group.name} className="border-border rounded-pgs flex flex-col gap-1 border px-3 py-2">
                <legend className="text-foreground px-1 text-sm font-medium">{heading}</legend>
                <GroupBox
                  label={`Select all in ${heading}`}
                  checked={all}
                  indeterminate={picked > 0 && !all}
                  disabled={readOnly || enabled.length === 0}
                  onChange={() => {
                    change((next) => {
                      for (const item of enabled) {
                        if (all) {
                          next.delete(item.value);
                        } else {
                          next.add(item.value);
                        }
                      }
                    });
                  }}
                />
                {renderList(group.items)}
              </fieldset>
            );
          })}
    </fieldset>
  );
}
