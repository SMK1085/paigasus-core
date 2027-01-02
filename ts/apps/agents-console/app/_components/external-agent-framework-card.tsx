// SPDX-License-Identifier: Apache-2.0
//
// The framework of one external agent (SMA-1054): the value to show with its source, the last detection
// result with its evidence, and the earlier detected values. No state: a server component renders it.
//
// Each name, version, rule and evidence value can come from the agent side. Each one is a React text child
// inside <bdi>, and nothing here makes a link or HTML from it.
import type { ReactElement, ReactNode } from 'react';
import { DateTime, FactItem, FactList, SectionCard } from '@paigasus/ui';
import { DataTable } from '@paigasus/ui/data-table';
import { frameworkName, type DetectedFrameworkView, type FrameworkView, type PastFramework } from '../../lib/external-framework';
import { EXTERNAL_CONFIDENCE_COPY, EXTERNAL_FRAMEWORK_COPY, EXTERNAL_SIGNAL_COPY } from './external-copy';
import { ExternalAgentFramework } from './external-agent-state';
import { evidenceTable, frameworkHistoryTable } from './external-framework-table-definition';
import { Untrusted } from './untrusted';

const Name = ({ id }: { readonly id: string }): ReactElement => <Untrusted>{frameworkName(id)}</Untrusted>;
const Version = ({ version }: { readonly version: string }): ReactNode => (version === '' ? 'Not known' : <Untrusted>{version}</Untrusted>);
const confidenceText = (confidence: PastFramework['confidence']): string => (confidence === null ? 'None' : EXTERNAL_CONFIDENCE_COPY[confidence]);

function Evidence({ detected }: { readonly detected: DetectedFrameworkView }): ReactElement {
  if (detected.evidence.length === 0) return <p className="text-muted-foreground text-sm">{EXTERNAL_FRAMEWORK_COPY.noEvidence}</p>;
  return (
    <DataTable
      table={evidenceTable}
      rows={detected.evidence.map((item, index) => ({ id: String(index), signal: EXTERNAL_SIGNAL_COPY[item.signal], rule: item.rule, value: item.value, time: item.time }))}
      label="Evidence"
      mode={{ kind: 'server', pager: null }}
      data-testid="external-framework-evidence"
    />
  );
}

function History({ history }: { readonly history: readonly PastFramework[] }): ReactElement {
  if (history.length === 0) return <p className="text-muted-foreground text-sm">{EXTERNAL_FRAMEWORK_COPY.noHistory}</p>;
  return (
    <DataTable
      table={frameworkHistoryTable}
      rows={history.map((past, index) => ({
        id: String(index),
        name: frameworkName(past.framework),
        version: past.version,
        confidence: confidenceText(past.confidence),
        first: past.first,
        last: past.last,
      }))}
      label="Earlier detected values"
      mode={{ kind: 'server', pager: null }}
      data-testid="external-framework-history"
    />
  );
}

export type ExternalFrameworkCardProps = {
  readonly framework: FrameworkView;
  readonly archived: boolean;
  /** The set and clear controls, for a caller who can manage external agents. */
  readonly control?: ReactElement | undefined;
};

export function ExternalFrameworkCard({ framework, archived, control }: ExternalFrameworkCardProps): ReactElement {
  const { shown, detected, history } = framework;
  return (
    <SectionCard title="Framework" data-testid="external-agent-framework" actions={control}>
      <div className="flex flex-col gap-4">
        <div className="flex flex-col gap-1 text-sm">
          <div className="min-w-0 wrap-anywhere" data-testid="external-framework-shown">
            <ExternalAgentFramework framework={shown} />
          </div>
          {shown.kind === 'unknown' ? (
            <p data-testid="external-framework-unknown">
              {EXTERNAL_FRAMEWORK_COPY.unknownWhy[shown.why]}
              {/* An archived agent cannot change. */}
              {archived ? null : ` ${EXTERNAL_FRAMEWORK_COPY.byHand}`}
            </p>
          ) : null}
          <p className="text-muted-foreground" data-testid="external-framework-note">
            {EXTERNAL_FRAMEWORK_COPY.note}
          </p>
        </div>
        <h3 className="text-sm font-medium">Detected value</h3>
        {detected === null ? (
          <p className="text-muted-foreground text-sm">{EXTERNAL_FRAMEWORK_COPY.noDetection}</p>
        ) : (
          <>
            <div data-testid="external-framework-detected">
              <FactList>
                <FactItem label="Framework">
                  <Name id={detected.framework} />
                </FactItem>
                <FactItem label="Version">
                  <Version version={detected.version} />
                </FactItem>
                <FactItem label="Confidence">{confidenceText(detected.confidence)}</FactItem>
                <FactItem label="First reported">
                  <DateTime value={detected.first} />
                </FactItem>
                <FactItem label="Last reported">
                  <DateTime value={detected.last} />
                </FactItem>
              </FactList>
            </div>
            <h3 className="text-sm font-medium">Evidence</h3>
            <Evidence detected={detected} />
          </>
        )}
        <h3 className="text-sm font-medium">Earlier detected values</h3>
        <History history={history} />
      </div>
    </SectionCard>
  );
}
