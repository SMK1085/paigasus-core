// SPDX-License-Identifier: Apache-2.0
//
// The service-accounts section body (SMA-636 spec § 4.6). The card "Service accounts" holds the
// read-only note, the list, the pager and the create dialog; the selected-account panel is the card
// below it (SMA-1095). CLIENT component. It renders inside
// ServiceAccountFrame (./service-account-frame.tsx), which owns the ONE result region, the
// TokenPanel and the runners that call the actions. The frame survives a revalidated render that
// turns this body into an error or a denial, so a shown token stays (§ 5.4 rule 3).
// Every submit control renders only after hydration (rule 7; plan SPEC DEVIATION 7 for the rest).
'use client';

import { useId, useState, type ReactElement } from 'react';
import { ZoneLink } from '@paigasus/app-shell';
import {
  Button,
  DateTime,
  Dialog,
  DialogContent,
  DialogHeader,
  DialogTitle,
  DialogTrigger,
  EmptyState,
  Field,
  Input,
  Pager,
  SectionCard,
  SubmitButton,
  Table,
  TableBody,
  TableCell,
  TableHead,
  TableHeader,
  TableRow,
  useHydrated,
} from '@paigasus/ui';
import { linkHref } from '../../lib/paging';
import { PARENT_ARCHIVED_NOTE } from '../(console)/node-status';
import { SECTION_TITLE, type OwnerKind, type ReadOnlyView, type SectionOk, type ServiceAccountActions, type ServiceAccountRowView } from '../(console)/service-accounts/view';
import { offsetPagerHrefs } from '../../lib/paging';
import { useSectionRunner } from './service-account-frame';
import { ServiceAccountPanel } from './service-account-panel';

export type ServiceAccountSectionProps = {
  readonly ownerKind: OwnerKind;
  /** The page's full path (/gateway/orgs/<org>[/projects/<project>]), for the select and pager links. */
  readonly path: string;
  readonly view: SectionOk;
  readonly actions: ServiceAccountActions;
};

/** § 5.8. `unknown` is read-only with no note. */
function readOnlyNote(readOnly: ReadOnlyView, ownerKind: OwnerKind): string | null {
  if (readOnly === 'archived') return `This ${ownerKind} is archived. IAM refuses changes to its service accounts and keys.`;
  if (readOnly === 'archived-parent') return PARENT_ARCHIVED_NOTE;
  return null;
}

const CREATE_TITLE = 'Create service account';

/**
 * The create form in a dialog (SMA-1095). The create result has no token, so it needs no place in
 * the dialog: a submit closes the dialog, and the one result region of the frame shows the result. An
 * open modal dialog would hide that region from a screen reader. The typed name belongs to the
 * caller, so it stays for the next open after a failure. While an action of the section runs, the
 * trigger does not open the dialog: a one-time token can appear then, and an open modal dialog hides
 * it from a screen reader. The trigger gets `aria-disabled` and never `disabled`, because the focus
 * returns to it when the dialog closes.
 */
function CreateServiceAccountDialog({
  ownerPrn,
  disabled,
  name,
  onNameChange,
  onSubmit,
}: {
  readonly ownerPrn: string;
  /** True while an action of the section runs. The dialog does not open then. */
  readonly disabled: boolean;
  readonly name: string;
  readonly onNameChange: (name: string) => void;
  readonly onSubmit: (form: FormData) => void;
}): ReactElement {
  const id = useId();
  const [open, setOpen] = useState(false);
  return (
    <Dialog
      open={open}
      onOpenChange={(next) => {
        if (!(next && disabled)) setOpen(next);
      }}
    >
      <DialogTrigger asChild>
        <Button variant="primary" aria-disabled={disabled || undefined}>
          {CREATE_TITLE}
        </Button>
      </DialogTrigger>
      <DialogContent aria-describedby={undefined}>
        <DialogHeader>
          <DialogTitle>{CREATE_TITLE}</DialogTitle>
        </DialogHeader>
        <form
          aria-label={CREATE_TITLE}
          data-testid="sa-create-form"
          className="flex flex-col gap-3"
          onSubmit={(event) => {
            event.preventDefault();
            const form = new FormData(event.currentTarget);
            setOpen(false);
            onSubmit(form);
          }}
        >
          {/* Under client control, and safe: IAM checks CreateServiceAccount at this node (§ 5.1). */}
          <input type="hidden" name="ownerPrn" value={ownerPrn} />
          <Field label="Name" htmlFor={`${id}-name`}>
            <Input
              name="name"
              required
              autoComplete="off"
              value={name}
              onChange={(event) => {
                onNameChange(event.currentTarget.value);
              }}
            />
          </Field>
          <SubmitButton disabled={disabled}>Create</SubmitButton>
        </form>
      </DialogContent>
    </Dialog>
  );
}

export function ServiceAccountRow({
  row,
  path,
  saOffset,
  selected,
}: {
  readonly row: ServiceAccountRowView;
  readonly path: string;
  readonly saOffset: number;
  readonly selected: boolean;
}): ReactElement {
  return (
    <TableRow data-testid="sa-row" data-selected={String(selected)}>
      <TableCell>{row.name}</TableCell>
      <TableCell>
        <DateTime dateOnly value={row.created} fallback="" />
      </TableCell>
      <TableCell>
        {row.active ? (
          'Active'
        ) : (
          <span data-testid="sa-row-archived" className="border-input text-muted-foreground rounded-pgs border px-2 py-0.5 text-xs font-medium">
            Archived
          </span>
        )}
      </TableCell>
      <TableCell>
        {row.id === null ? null : (
          <ZoneLink prefetch={false} href={linkHref(path, { saOffset, sa: row.id })} aria-label={`Select ${row.name}`} className="hover:underline">
            Select
          </ZoneLink>
        )}
      </TableCell>
    </TableRow>
  );
}

function ServiceAccountList({ view, path }: { readonly view: SectionOk; readonly path: string }): ReactElement {
  if (view.rows.length === 0 && view.saOffset === 0) return <EmptyState headingLevel={3} title="No service accounts yet" />;
  return (
    <Table>
      <TableHeader>
        <TableRow>
          <TableHead>Name</TableHead>
          <TableHead>Created</TableHead>
          <TableHead>Status</TableHead>
          <TableHead>
            <span className="sr-only">Select</span>
          </TableHead>
        </TableRow>
      </TableHeader>
      <TableBody>
        {view.rows.map((row) => (
          <ServiceAccountRow key={row.prn} row={row} path={path} saOffset={view.saOffset} selected={row.id !== null && row.id === view.sa} />
        ))}
      </TableBody>
    </Table>
  );
}

export function ServiceAccountSection({ ownerKind, path, view, actions }: ServiceAccountSectionProps): ReactElement {
  const hydrated = useHydrated();
  const runner = useSectionRunner();
  const busy = runner.busy;
  const note = readOnlyNote(view.readOnly, ownerKind);
  const [name, setName] = useState('');
  const pages = offsetPagerHrefs(path, 'saOffset', view.page.offset, view.page.nextOffset, { sa: view.sa });

  return (
    <div className="flex flex-col gap-4">
      <SectionCard
        title={SECTION_TITLE}
        actions={
          view.canCreate && hydrated ? (
            <CreateServiceAccountDialog
              ownerPrn={view.ownerPrn}
              disabled={busy}
              name={name}
              onNameChange={setName}
              onSubmit={(form) => {
                const submitted = form.get('name');
                runner.runCreate(actions.create, form, () => {
                  // Keeps a name that the person typed after this submit.
                  setName((current) => (current === submitted ? '' : current));
                });
              }}
            />
          ) : null
        }
        footer={pages.previousHref === null && pages.nextHref === null ? null : <Pager label="Service account pages" prefetch={false} {...pages} />}
      >
        {note === null ? null : (
          <p data-testid="sa-read-only" className="text-muted-foreground text-sm">
            {note}
          </p>
        )}
        <ServiceAccountList view={view} path={path} />
      </SectionCard>
      <ServiceAccountPanel
        selected={view.selected}
        path={path}
        saOffset={view.saOffset}
        sa={view.sa}
        hydrated={hydrated}
        disabled={busy}
        running={runner.running}
        tokenVisible={runner.tokenVisible}
        tools={actions.tools}
        onAllow={(form) => {
          runner.run('allow', actions.allow, form);
        }}
        onRevoke={(ask, opener) => {
          runner.confirm({ ...ask, control: 'revoke', action: actions.revoke }, opener);
        }}
        onArchive={(ask, opener) => {
          runner.confirm({ ...ask, control: 'archive', action: actions.archive }, opener);
        }}
        onIssue={(form) => {
          runner.runIssue(actions.issue, form);
        }}
      />
    </div>
  );
}
