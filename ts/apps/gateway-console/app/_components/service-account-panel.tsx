// SPDX-License-Identifier: Apache-2.0
//
// The selected service account (SMA-636 spec § 4.6, D14): "Can call models", "Allow model calls",
// the issue-key form, the keys list with its pager, and "Archive". CLIENT component. It holds NO
// result: every control hands its form to the section, whose frame shows every result. "Revoke" and
// "Archive" ask the frame for its ConfirmDialog first (SMA-1107 spec § 5).
// The loader decided which controls show (PanelControls); this component only renders them.
'use client';

import { ZoneLink } from '@paigasus/app-shell';
import { useId, type FormEvent, type ReactElement } from 'react';
import { Button, DateTime, EmptyState, SectionCard, SubmitButton, Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from '@paigasus/ui';
import { EXPIRY_CHOICES, EXPIRY_LABEL, KEY_STATUS_LABEL, type KeysView, type KeyToolsView, type ModelCallState, type SelectedView } from '../(console)/service-accounts/view';
import { FormError } from './form-error';
import { Pager } from '@paigasus/ui';
import { linkHref, offsetPagerHrefs } from '../../lib/paging';
import { ToolGrantPanel, type ToolGrantActions } from './tool-grant-panel';

/** What a confirm dialog says, and the fields of its action. */
export type Ask = { readonly testId: string; readonly title: string; readonly description: string; readonly confirmLabel: string; readonly form: FormData };

export type ServiceAccountPanelProps = {
  readonly selected: SelectedView;
  readonly path: string;
  readonly saOffset: number;
  readonly sa: string | null;
  /** Submit controls render only after hydration (§ 5.4 rule 7, plan SPEC DEVIATION 7). */
  readonly hydrated: boolean;
  /** true while any action of the section runs (§ 5.4 rule 5). */
  readonly disabled: boolean;
  /** The action that runs, so only its button shows that it waits. */
  readonly running: 'create' | 'allow' | 'issue' | 'revoke' | 'archive' | null;
  /**
   * true while an issued token is visible in the TokenPanel (Finding B). It disables ONLY the
   * Issue key submit, with a hint — revoke, archive and allow stay enabled, so key rotation
   * (issue, copy, revoke the old key) still works (rule 6).
   */
  readonly tokenVisible: boolean;
  readonly onAllow: (form: FormData) => void;
  readonly onIssue: (form: FormData) => void;
  readonly onRevoke: (ask: Ask, opener: HTMLButtonElement) => void;
  readonly onArchive: (ask: Ask, opener: HTMLButtonElement) => void;
  /** The tool grant actions. The tools forms run their own useActionState, not the frame runner. */
  readonly tools: ToolGrantActions;
};

const MODEL_CALLS_TEXT: Readonly<Record<ModelCallState, string>> = { yes: 'Yes', no: 'No', archived: 'No (account archived)', unknown: 'Unknown' };

/** § 5.6: the exact confirm text. */
export const ARCHIVE_CONFIRMATION = 'All keys of this account stop working. You cannot undo this in the console.';

function submitting(onSubmit: (form: FormData) => void) {
  return (event: FormEvent<HTMLFormElement>): void => {
    event.preventDefault();
    onSubmit(new FormData(event.currentTarget));
  };
}

function fields(values: Readonly<Record<string, string>>): FormData {
  const form = new FormData();
  for (const [name, value] of Object.entries(values)) form.set(name, value);
  return form;
}

type SubmitProps = { readonly saPrn: string; readonly disabled: boolean; readonly pending: boolean; readonly onSubmit: (form: FormData) => void };

function AllowModelCallsForm({ saPrn, disabled, pending, onSubmit }: SubmitProps): ReactElement {
  return (
    <form aria-label="Allow model calls" onSubmit={submitting(onSubmit)}>
      <input type="hidden" name="saPrn" value={saPrn} />
      <SubmitButton disabled={disabled} pending={pending}>
        Allow model calls
      </SubmitButton>
    </form>
  );
}

/** § 5.4: the expiry choice only (D7). The server computes the date, and the scope comes from IAM (D6). */
export function IssueKeyForm({ saPrn, disabled, pending, onSubmit }: SubmitProps): ReactElement {
  const id = useId();
  return (
    <form aria-label="Issue API key" data-testid="issue-key-form" className="flex max-w-md flex-col gap-2" onSubmit={submitting(onSubmit)}>
      <input type="hidden" name="saPrn" value={saPrn} />
      <label htmlFor={`${id}-expiry`} className="text-sm font-medium">
        Expiry
      </label>
      <select id={`${id}-expiry`} name="expiry" defaultValue="90" className="border-input rounded-pgs border px-2 py-1 text-sm">
        {EXPIRY_CHOICES.map((choice) => (
          <option key={choice} value={choice}>
            {EXPIRY_LABEL[choice]}
          </option>
        ))}
      </select>
      <SubmitButton disabled={disabled} pending={pending}>
        Issue key
      </SubmitButton>
    </form>
  );
}

export function ArchiveServiceAccountButton({
  saPrn,
  name,
  disabled,
  onAsk,
}: {
  readonly saPrn: string;
  readonly name: string;
  readonly disabled: boolean;
  readonly onAsk: (ask: Ask, opener: HTMLButtonElement) => void;
}): ReactElement {
  return (
    <Button
      disabled={disabled}
      onClick={(event) => {
        onAsk(
          {
            testId: 'archive-service-account',
            title: 'Archive service account',
            description: `Archive the service account "${name}"? ${ARCHIVE_CONFIRMATION}`,
            confirmLabel: 'Archive',
            form: fields({ saPrn }),
          },
          event.currentTarget,
        );
      }}
    >
      Archive
    </Button>
  );
}

export function RevokeKeyButton({
  saPrn,
  keyId,
  prefix,
  disabled,
  onAsk,
}: {
  readonly saPrn: string;
  readonly keyId: string;
  readonly prefix: string;
  readonly disabled: boolean;
  readonly onAsk: (ask: Ask, opener: HTMLButtonElement) => void;
}): ReactElement {
  return (
    <Button
      disabled={disabled}
      onClick={(event) => {
        onAsk(
          {
            testId: `revoke-key-${keyId}`,
            title: 'Revoke API key',
            description: `Revoke the key ${prefix}? A client that sends it can no longer call models.`,
            confirmLabel: 'Revoke',
            form: fields({ saPrn, keyId }),
          },
          event.currentTarget,
        );
      }}
    >
      Revoke
    </Button>
  );
}

type KeysListProps = {
  readonly keys: KeysView;
  readonly saPrn: string;
  readonly path: string;
  readonly saOffset: number;
  readonly sa: string | null;
  readonly revoke: boolean;
  readonly disabled: boolean;
  readonly onRevoke: (ask: Ask, opener: HTMLButtonElement) => void;
};

/** § 5.7: IAM's order, with the pager. Columns: prefix, status, created, expires, last used. */
function KeysList({ keys, saPrn, path, saOffset, sa, revoke, disabled, onRevoke }: KeysListProps): ReactElement | null {
  if (keys.kind === 'hidden') return null;
  if (keys.kind === 'error') {
    return (
      <div data-testid="api-keys-error">
        <FormError error={keys.error} />
      </div>
    );
  }
  // The column shows only when a row has the Tools link.
  const showTools = keys.rows.some((row) => row.tools);
  return (
    <div data-testid="api-keys" className="flex flex-col gap-2">
      <h3 className="text-sm font-medium">API keys</h3>
      {keys.rows.length === 0 && keys.page.offset === 0 ? (
        <EmptyState headingLevel={3} title="No API keys yet" />
      ) : (
        <Table>
          <TableHeader>
            <TableRow>
              <TableHead>Prefix</TableHead>
              <TableHead>Status</TableHead>
              <TableHead>Created</TableHead>
              <TableHead>Expires</TableHead>
              <TableHead>Last used</TableHead>
              {showTools ? (
                <TableHead>
                  <span className="sr-only">Tools</span>
                </TableHead>
              ) : null}
              <TableHead>
                <span className="sr-only">Revoke</span>
              </TableHead>
            </TableRow>
          </TableHeader>
          <TableBody>
            {keys.rows.map((key) => (
              <TableRow key={key.id} data-testid="api-key-row" data-status={key.status}>
                <TableCell>
                  <code>{key.prefix}</code>
                  {key.otherScope === null ? null : (
                    <p data-testid="api-key-scope" className="text-muted-foreground text-xs">
                      {`Scope: ${key.otherScope}. The gateway checks model calls against this scope.`}
                    </p>
                  )}
                </TableCell>
                <TableCell>{KEY_STATUS_LABEL[key.status]}</TableCell>
                <TableCell>
                  <DateTime dateOnly value={key.created} fallback="" />
                </TableCell>
                <TableCell>
                  <DateTime dateOnly value={key.expires} fallback="Never" />
                </TableCell>
                <TableCell>
                  <DateTime dateOnly value={key.lastUsed} fallback="Never" />
                </TableCell>
                {showTools ? (
                  <TableCell>
                    {key.tools ? (
                      // The ONLY link that sets `tools`. The pagers, the select links and the frame links drop it.
                      <ZoneLink
                        prefetch={false}
                        href={linkHref(path, { saOffset, sa, keyOffset: keys.page.offset, tools: key.id })}
                        aria-label={`Tools of key ${key.prefix}`}
                        className="hover:underline"
                      >
                        Tools
                      </ZoneLink>
                    ) : null}
                  </TableCell>
                ) : null}
                <TableCell>{revoke && key.status === 'active' ? <RevokeKeyButton saPrn={saPrn} keyId={key.id} prefix={key.prefix} disabled={disabled} onAsk={onRevoke} /> : null}</TableCell>
              </TableRow>
            ))}
          </TableBody>
        </Table>
      )}
      <Pager label="API key pages" prefetch={false} {...offsetPagerHrefs(path, 'keyOffset', keys.page.offset, keys.page.nextOffset, { saOffset, sa })} />
    </div>
  );
}

/** The Tools panel of the key that `?tools=` names. The React key is the key id: a new revision must not mount a new panel. */
function KeyToolsSection({ tools, actions }: { readonly tools: KeyToolsView; readonly actions: ToolGrantActions }): ReactElement | null {
  if (tools.kind === 'none') return null;
  if (tools.kind === 'not-listed') {
    return (
      <p data-testid="key-tools" className="text-muted-foreground text-sm">
        This key is not on this page.
      </p>
    );
  }
  const { view } = tools;
  if (view.kind === 'disabled') return null;
  if (view.kind === 'denied') {
    return (
      <p data-testid="key-tools" className="text-muted-foreground text-sm">
        You cannot view the tools of this key.
      </p>
    );
  }
  if (view.kind === 'error') {
    return (
      <div data-testid="key-tools">
        <FormError error={view.error} />
      </div>
    );
  }
  return (
    <div data-testid="key-tools">
      <ToolGrantPanel key={tools.keyId} view={view} keyPrefix={tools.prefix} actions={actions} />
    </div>
  );
}

export function ServiceAccountPanel(props: ServiceAccountPanelProps): ReactElement | null {
  const { selected } = props;
  if (selected.kind === 'none') return null;
  if (selected.kind === 'other-scope') {
    return (
      <p data-testid="sa-panel-other" className="text-muted-foreground text-sm">
        This service account belongs to another scope.
      </p>
    );
  }
  if (selected.kind === 'error') {
    return (
      <div data-testid="sa-panel-error">
        <FormError error={selected.error} />
      </div>
    );
  }
  const { account, modelCalls, keys, controls } = selected;
  return (
    <SectionCard
      title={`Service account ${account.name}`}
      data-testid="sa-panel"
      description={
        account.active ? null : (
          <span data-testid="sa-panel-archived" className="border-input text-muted-foreground rounded-pgs border px-2 py-0.5 text-xs font-medium">
            Archived
          </span>
        )
      }
    >
      <p data-testid="model-calls" data-state={modelCalls} className="text-sm">
        {`Can call models: ${MODEL_CALLS_TEXT[modelCalls]}`}
      </p>
      {controls.allow && props.hydrated ? <AllowModelCallsForm saPrn={account.prn} disabled={props.disabled} pending={props.disabled && props.running === 'allow'} onSubmit={props.onAllow} /> : null}
      {controls.issue && props.hydrated ? (
        <div className="flex flex-col gap-1">
          <IssueKeyForm saPrn={account.prn} disabled={props.disabled || props.tokenVisible} pending={props.disabled && props.running === 'issue'} onSubmit={props.onIssue} />
          {props.tokenVisible ? (
            <p data-testid="issue-key-hint" className="text-muted-foreground text-sm">
              Close the token panel before you issue another key.
            </p>
          ) : null}
        </div>
      ) : null}
      <KeysList keys={keys} saPrn={account.prn} path={props.path} saOffset={props.saOffset} sa={props.sa} revoke={controls.revoke} disabled={props.disabled} onRevoke={props.onRevoke} />
      <KeyToolsSection tools={selected.tools} actions={props.tools} />
      {controls.archive ? <ArchiveServiceAccountButton saPrn={account.prn} name={account.name} disabled={props.disabled} onAsk={props.onArchive} /> : null}
    </SectionCard>
  );
}
