// SPDX-License-Identifier: Apache-2.0
//
// The service-accounts section of the API keys page and the project page (SMA-636 spec § 4.1,
// § 4.2, § 4.6). A plain async FUNCTION, awaited by its page, not a JSX component: its error
// branch awaits SectionError, and a page must return a fully resolved tree (the reason app/_components/error-tail.tsx records).
//
// A forbidden list shows only this section's denial; the page stays 200. It passes the same
// Server Actions on both pages: no action takes its owner from the page (plan SPEC DEVIATION 5).
//
// EVERY view kind renders inside ServiceAccountFrame, keyed by the owner PRN. The frame holds the
// result region and the TokenPanel, which come first and are in no card (SMA-1095). A successful
// issue revalidates (plan SPEC DEVIATION 8), and the revalidated section can be an error or a
// denial; the frame, and the token in it, stays through that (§ 5.4 rule 3). The owner PRN comes
// from the page, because an error or a denial has none.
import type { ReactElement } from 'react';
import { SectionCard } from '@paigasus/ui';
import { SectionError } from '../../_components/section-error';
import { ServiceAccountFrame } from '../../_components/service-account-frame';
import { ServiceAccountSection } from '../../_components/service-account-section';
import { allowModelCallsAction, archiveServiceAccountAction, createServiceAccountAction, issueApiKeyAction, revokeApiKeyAction } from './actions';
import { inheritToolGrantAction, saveToolGrantAction } from '../tool-grants/actions';
import { SECTION_TITLE, type OwnerKind, type SectionView } from './view';

export async function serviceAccountsBlock({
  view,
  ownerKind,
  ownerPrn,
  path,
}: {
  readonly view: SectionView;
  readonly ownerKind: OwnerKind;
  readonly ownerPrn: string;
  readonly path: string;
}): Promise<ReactElement> {
  let body: ReactElement;
  if (view.kind === 'denied') {
    body = (
      <SectionCard title={SECTION_TITLE}>
        <p data-testid="service-accounts-denied" className="text-muted-foreground text-sm">
          You cannot view service accounts here.
        </p>
      </SectionCard>
    );
  } else if (view.kind === 'error') {
    body = <SectionCard title={SECTION_TITLE}>{await SectionError({ error: view.error })}</SectionCard>;
  } else {
    body = (
      <ServiceAccountSection
        ownerKind={ownerKind}
        path={path}
        view={view}
        actions={{
          create: createServiceAccountAction,
          allow: allowModelCallsAction,
          issue: issueApiKeyAction,
          revoke: revokeApiKeyAction,
          archive: archiveServiceAccountAction,
          tools: { save: saveToolGrantAction, inherit: inheritToolGrantAction },
        }}
      />
    );
  }
  return (
    <div data-testid="service-accounts">
      <ServiceAccountFrame key={ownerPrn} path={path} saOffset={view.kind === 'ok' ? view.saOffset : 0}>
        {body}
      </ServiceAccountFrame>
    </div>
  );
}
