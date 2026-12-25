// SPDX-License-Identifier: Apache-2.0
//
// The Log out control of the invite page (SMA-974 spec § 9.3). A plain POST form with no state, so the server view
// and the client Accept form share it. It shows after a mismatch (the preview or the accept) and on the "Sign in
// again" view, where a reload alone shows the same page.
import type { ReactElement } from 'react';
import { SECONDARY_BUTTON_CLASS } from '@paigasus/ui';
import { INVITE_COPY } from './copy';

// `action` is the logout path. The caller passes it, because lib/nav is server-only and this file is client-safe.
export function LogOutForm({ action }: { readonly action: string }): ReactElement {
  return (
    <form method="post" action={action} className="flex justify-end">
      <button type="submit" className={SECONDARY_BUTTON_CLASS}>
        {INVITE_COPY.logOut}
      </button>
    </form>
  );
}
