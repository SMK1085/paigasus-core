// SPDX-License-Identifier: Apache-2.0
import { describe, expect, it, vi } from 'vitest';
import * as surface from '../../src/index';

vi.mock('next/link', () => import('../support/next-link-double'));
vi.mock('next/navigation', () => import('../support/next-navigation-double'));

describe('the public surface (spec § 2)', () => {
  it('exports exactly these runtime names from the one entry', () => {
    // A strict list: a new export, or a lost one, is a deliberate change to this test.
    // assertZoneMap, pathOf, SkipLink, MAIN_ID and orgSwitcherItems stay internal.
    expect(Object.keys(surface).sort()).toEqual([
      'AppShell',
      'Breadcrumbs',
      'ConsoleErrorView',
      'ConsolePage',
      'CorrelationReference',
      'ForbiddenView',
      'FormErrorView',
      'NotFoundView',
      'ORG_COOKIE',
      'OrgSwitcherShell',
      'OrganizationIcon',
      'PageErrorView',
      'PrimaryNav',
      'PublicShell',
      'RootErrorView',
      'RootNotFoundView',
      'SectionErrorView',
      'SignInAgain',
      'Switcher',
      'TOOLS_COPY',
      'TabNav',
      'ToolGrantPanel',
      'UserMenu',
      'ZoneConfigError',
      'ZoneLink',
      'ZoneLinkError',
      'ZoneProvider',
      'ZoneProviderMissingError',
      'navStateOf',
      'parseOrgCookie',
      'resolveZone',
      'useOrgSelection',
      'useZone',
    ]);
  });
});
