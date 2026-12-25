// SPDX-License-Identifier: Apache-2.0
'use client';

import type { ReactElement } from 'react';
import { Badge, Popover, PopoverContent, PopoverTrigger } from '@paigasus/ui';
import { orderRoles } from './role-table';
import { MEMBERS_COPY, roleLabel, type NodeLevel } from './roles';

const SHOWN = 2;

/** The role cell (SMA-1001 spec Part 2): at most two roles, then a button that shows the others. */
export function RoleBadges({ roleKeys, level }: { readonly roleKeys: readonly string[]; readonly level: NodeLevel }): ReactElement {
  if (roleKeys.length === 0) return <Badge tone="warning">{`⚠ ${MEMBERS_COPY.noRole}`}</Badge>;
  const ordered = orderRoles(roleKeys, level);
  const others = ordered.slice(SHOWN);
  return (
    <span className="flex flex-wrap items-center gap-1">
      {ordered.slice(0, SHOWN).map((key) => (
        <Badge key={key}>{roleLabel(key)}</Badge>
      ))}
      {others.length === 0 ? null : (
        <Popover>
          {/* A button, not a hover card, so a keyboard and a touch user can open it. */}
          <PopoverTrigger
            aria-label={MEMBERS_COPY.moreRoles(others.map(roleLabel))}
            className="border-border text-foreground rounded-pgs inline-flex items-center border px-2 py-0.5 text-xs font-medium"
          >
            {`+${String(others.length)}`}
          </PopoverTrigger>
          <PopoverContent aria-label="Other roles" className="w-auto p-3">
            <ul className="flex flex-col gap-1 text-sm">
              {others.map((key) => (
                <li key={key}>{roleLabel(key)}</li>
              ))}
            </ul>
          </PopoverContent>
        </Popover>
      )}
    </span>
  );
}
