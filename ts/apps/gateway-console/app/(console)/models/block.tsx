// SPDX-License-Identifier: Apache-2.0
//
// The body of the Models tab (SMA-1019 spec § 5.2). A plain async FUNCTION, awaited by its page, not
// a JSX component: an error branch awaits SectionError, and a page must return a fully resolved tree
// (the reason app/_components/error-tail.tsx records). A denial or an error of one section shows only
// in that section.
import type { ReactElement } from 'react';
import { EmptyState, ErrorState, SectionCard } from '@paigasus/ui';
import { PRESENTATION_COPY } from '../../_components/error-copy';
import { KeyPanel, type KeyActions } from '../../_components/key-panel';
import { ModelPanel, type ModelActions } from '../../_components/model-panel';
import { AvailableSection, GrantedSection, KeysSection, ModelsSection } from '../../_components/model-sections';
import { SectionError } from '../../_components/section-error';
import type { GrantActions } from '../../_components/grant-panel';
import {
  addKeyAction,
  addModelAction,
  deleteGrantAction,
  deleteKeyAction,
  deleteModelAction,
  editModelAction,
  loadGrantPanelAction,
  putGrantAction,
  replaceKeyAction,
  setKeyStateAction,
  setModelStateAction,
} from './actions';
import { MODELS_COPY, type NodeKindWord } from './copy';
import type { ModelsView, Section } from './view';

async function modelSection<T>({
  id,
  title,
  deniedText,
  data,
  body,
  panel,
}: {
  readonly id: string;
  readonly title: string;
  readonly deniedText: string;
  readonly data: Section<T>;
  readonly body: (rows: readonly T[]) => ReactElement;
  /** A client panel that draws the card itself, because its add button is in the card header. */
  readonly panel?: ((rows: readonly T[]) => ReactElement) | undefined;
}): Promise<ReactElement> {
  if (data.kind === 'ok' && panel !== undefined) return panel(data.rows);
  let content: ReactElement;
  if (data.kind === 'denied') content = <p className="text-muted-foreground text-sm">{deniedText}</p>;
  else if (data.kind === 'error') content = await SectionError({ error: data.error });
  else content = body(data.rows);
  return (
    <SectionCard title={title} data-testid={id}>
      {content}
    </SectionCard>
  );
}

const KEY_ACTIONS: KeyActions = { add: addKeyAction, replace: replaceKeyAction, setState: setKeyStateAction, remove: deleteKeyAction };
const MODEL_ACTIONS: ModelActions = { add: addModelAction, edit: editModelAction, setState: setModelStateAction, remove: deleteModelAction };
const GRANT_ACTIONS: GrantActions = { load: loadGrantPanelAction, put: putGrantAction, remove: deleteGrantAction };

export async function modelsBlock({
  view,
  kind,
  scopePrn,
  archived,
}: {
  readonly view: ModelsView;
  /** The PRN of the node. The key forms send it, and IAM checks each write there. */
  readonly scopePrn: string;
  readonly kind: NodeKindWord;
  /** True when the node, or a level above it, is archived. */
  readonly archived: boolean;
}): Promise<ReactElement> {
  if (view.kind === 'off') return <EmptyState title={PRESENTATION_COPY.disabled.title} description={MODELS_COPY.off} />;
  if (view.kind === 'degraded') return <ErrorState title={PRESENTATION_COPY.degraded.title} description={PRESENTATION_COPY.degraded.body} />;
  if (view.kind === 'denied') {
    return (
      <p data-testid="models-denied" className="text-muted-foreground text-sm">
        {MODELS_COPY.denied(kind)}
      </p>
    );
  }
  const modelsLoaded = view.models.kind === 'ok';
  // The form of a model offers the keys of this level. null when they did not load.
  const keyRows = view.keys?.kind === 'ok' ? view.keys.rows : null;
  return (
    <div className="flex flex-col gap-6">
      {archived ? (
        <p data-testid="models-archived" className="text-muted-foreground text-sm">
          {MODELS_COPY.archived(kind)}
        </p>
      ) : null}
      {view.keys === null
        ? null
        : await modelSection({
            id: 'model-keys',
            title: MODELS_COPY.keysTitle,
            deniedText: MODELS_COPY.keysDenied,
            data: view.keys,
            body: (rows) => <KeysSection rows={rows} showUsedBy={modelsLoaded} />,
            panel: view.canManage ? (rows) => <KeyPanel scopePrn={scopePrn} rows={rows} showUsedBy={modelsLoaded} testable={view.testable} actions={KEY_ACTIONS} /> : undefined,
          })}
      {await modelSection({
        id: 'models',
        title: MODELS_COPY.modelsTitle,
        deniedText: MODELS_COPY.modelsDenied,
        data: view.models,
        body: (rows) => <ModelsSection rows={rows} />,
        panel:
          view.canManage || view.canGrant
            ? (rows) => (
                <ModelPanel
                  scopePrn={scopePrn}
                  rows={rows}
                  keys={keyRows}
                  canHaveGrants={kind !== 'project'}
                  canManage={view.canManage}
                  actions={MODEL_ACTIONS}
                  {...(view.canGrant && { grants: GRANT_ACTIONS })}
                />
              )
            : undefined,
      })}
      {view.granted === null
        ? null
        : await modelSection({
            id: 'models-granted',
            title: MODELS_COPY.grantedTitle(kind),
            deniedText: MODELS_COPY.grantedDenied(kind),
            data: view.granted,
            body: (rows) => <GrantedSection rows={rows} kind={kind} />,
          })}
      {await modelSection({
        id: 'models-available',
        title: MODELS_COPY.availableTitle(kind),
        deniedText: MODELS_COPY.availableDenied(kind),
        data: view.available,
        body: (rows) => <AvailableSection rows={rows} kind={kind} />,
      })}
    </div>
  );
}
