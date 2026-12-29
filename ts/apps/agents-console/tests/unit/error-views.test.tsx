// SPDX-License-Identifier: Apache-2.0
//
// PageError, SectionError, the 403 view and the 404 views. Each one is an async function here, so a test awaits it and
// renders the element that it returns.
import type { ReactElement, ReactNode } from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import { describe, expect, it, vi } from 'vitest';
import { ZoneProvider } from '@paigasus/app-shell';
import type { PaigasusError, Presentation } from '@paigasus/sdk/errors/types';
import Forbidden, { metadata as forbiddenMetadata } from '../../app/(console)/forbidden';
import ConsoleNotFound, { metadata as notFoundMetadata } from '../../app/(console)/not-found';
import RootNotFound, { metadata as rootNotFoundMetadata } from '../../app/not-found';
import { FORBIDDEN_VIEW_CORRELATION } from '@paigasus/console-core';
import { SignInAgain } from '../../app/_components/error-reference';
import { PageError } from '../../app/_components/page-error';
import { SectionError } from '../../app/_components/section-error';
import { setRequestHeaders } from '../support/next-headers';

// next/link needs the App Router's context, which a static render does not have.
vi.mock('next/link', () => ({
  default: ({ href, children, ...rest }: { href: string; children?: ReactNode }) => (
    <a href={href} {...rest}>
      {children}
    </a>
  ),
}));
vi.mock('next/navigation', async (importOriginal) => ({ ...(await importOriginal<typeof import('next/navigation')>()), usePathname: () => '/overview' }));

const CID = '0198f2c1-8888-7000-8000-00000000abcd';

function errorWith(presentation: Presentation): PaigasusError {
  return {
    presentation,
    domain: null,
    reason: null,
    rawReason: null,
    rawDomain: null,
    message: 'service text that must never show',
    correlationId: CID,
    requestId: null,
    retryable: false,
    metadata: {},
    transport: { kind: 'grpc', code: 7, codeName: 'PermissionDenied' },
  };
}

function render(element: ReactElement): string {
  return renderToStaticMarkup(
    <ZoneProvider zone="agents" zones={{ agents: '/agents' }}>
      {element}
    </ZoneProvider>,
  );
}

describe('PageError', () => {
  it.each(['degraded', 'disabled'] as const)('shows a %s page error as the h1 of the page', async (presentation) => {
    const html = render(await PageError({ error: errorWith(presentation) }));
    expect(html.match(/<h1/g)).toHaveLength(1);
  });

  it('calls forbidden() for a forbidden read, so Next answers 403', async () => {
    await expect(PageError({ error: errorWith('forbidden') })).rejects.toMatchObject({ digest: 'NEXT_HTTP_ERROR_FALLBACK;403' });
  });

  it('calls notFound() for a not-found read', async () => {
    await expect(PageError({ error: errorWith('not-found') })).rejects.toMatchObject({ digest: 'NEXT_HTTP_ERROR_FALLBACK;404' });
  });

  it.each(['degraded', 'generic', 'conflict', 'invalid-input', 'rate-limited', 'quota-exhausted'] as const)('renders ErrorState with the correlation id for %s', async (presentation) => {
    const html = render(await PageError({ error: errorWith(presentation) }));
    expect(html).toContain(CID);
    expect(html).not.toContain('service text');
  });

  it('renders the "not enabled" EmptyState for disabled', async () => {
    const html = render(await PageError({ error: errorWith('disabled') }));
    expect(html).toContain('This feature is not enabled');
  });

  it('renders a "Sign in again" LINK pointing at /agents/auth/login for relogin, never a redirect', async () => {
    setRequestHeaders({ 'x-paigasus-request-path': '/agents/overview' });
    const html = render(await PageError({ error: errorWith('relogin') }));
    expect(html).toContain('href="/agents/auth/login?returnTo=%2Fagents%2Foverview"');
  });
});

describe('SignInAgain', () => {
  it('opens in the same tab by default', () => {
    const html = render(<SignInAgain returnTo="/agents/overview" />);
    expect(html).toContain('href="/agents/auth/login?returnTo=%2Fagents%2Foverview"');
    expect(html).not.toContain('target=');
    expect(html).not.toContain('rel=');
  });

  it('newTab gives target="_blank" and rel="noopener", and the same href', () => {
    const html = render(<SignInAgain returnTo="/agents/overview" newTab />);
    expect(html).toContain('target="_blank"');
    expect(html).toContain('rel="noopener"');
    expect(html).toContain('href="/agents/auth/login?returnTo=%2Fagents%2Foverview"');
  });

  it('newTab without a returnTo links to the login route alone', () => {
    const html = render(<SignInAgain returnTo={null} newTab />);
    expect(html).toContain('href="/agents/auth/login"');
    expect(html).toContain('target="_blank"');
  });
});

describe('SectionError', () => {
  it('shows a section error below the heading of its card', async () => {
    const html = render(await SectionError({ error: errorWith('degraded') }));
    expect(html).toContain('<h3');
    expect(html).not.toMatch(/<h[12]/);
  });

  it('takes the level of its heading', async () => {
    const html = render(await SectionError({ error: errorWith('degraded'), headingLevel: 2 }));
    expect(html).toContain('<h2');
    expect(html).not.toContain('<h3');
  });

  it.each(['forbidden', 'degraded', 'generic'] as const)('renders ErrorState with the correlation id for %s, and throws nothing', async (presentation) => {
    const html = render(await SectionError({ error: errorWith(presentation) }));
    expect(html).toContain('data-testid="section-error"');
    expect(html).toContain(`data-presentation="${presentation}"`);
    expect(html).toContain(CID);
    expect(html).not.toContain('service text');
  });

  it.each([
    ['disabled', 'This feature is not enabled'],
    ['not-found', 'Not found'],
  ] as const)('renders the EmptyState with no correlation id for %s', async (presentation, title) => {
    const html = render(await SectionError({ error: errorWith(presentation) }));
    // A SectionCard title is the h2, so this title is one level below it.
    expect(html).toMatch(new RegExp(`<h3[^>]*>${title}</h3>`));
    expect(html).not.toContain(CID);
  });

  it('renders a "Sign in again" link for relogin', async () => {
    const html = render(await SectionError({ error: errorWith('relogin') }));
    expect(html).toContain('href="/agents/auth/login"');
  });
});

describe('the 403 view', () => {
  it('always shows the fixed copy and a way back to the overview', async () => {
    const html = render(await Forbidden());
    expect(html).toContain('data-testid="forbidden-view"');
    // ZoneLink strips the current zone's base path for a same-zone, non-auth link (@paigasus/app-shell's
    // ZoneLink): "/agents/overview" renders as href="/overview".
    expect(html).toContain('href="/overview"');
    expect(html).toContain('Back to the overview');
    expect(html.match(/<h1/g)).toHaveLength(1);
    expect(html).not.toContain('data-testid="correlation-id"');
  });

  // ONE case for both values of the constant, so no case is ever skipped. In 'header' mode it fails
  // when the view stops reading the header; in 'fallback' mode it fails when the view shows the id.
  it('shows the correlation id proxy.ts set in header mode, and no id in fallback mode', async () => {
    setRequestHeaders({ 'paigasus-correlation-id': CID });
    const html = render(await Forbidden());
    if (FORBIDDEN_VIEW_CORRELATION === 'header') {
      expect(html).toContain(`data-testid="correlation-id">${CID}<`);
    } else {
      expect(html).not.toContain(CID);
    }
  });
});

describe('the 404 views', () => {
  it('has a 404 view with the way back of this console', () => {
    const html = render(<ConsoleNotFound />);
    expect(html).toContain('data-testid="not-found-view"');
    expect(html).toContain('Page not found');
    expect(html).toContain('href="/overview"');
    expect(html).toContain('Back to the overview');
    expect(html.match(/<h1/g)).toHaveLength(1);
  });

  it('has a 404 view for an unknown URL, with no ZoneProvider and a link to the start page', () => {
    const html = renderToStaticMarkup(<RootNotFound />);
    expect(html).toContain('data-testid="root-not-found"');
    expect(html).toContain('href="/agents/"');
    expect(html.match(/<h1/g)).toHaveLength(1);
  });

  it('sets the titles of the 403 and the 404 views', () => {
    expect(forbiddenMetadata).toEqual({ title: 'Access denied' });
    expect(notFoundMetadata).toEqual({ title: 'Page not found' });
    expect(rootNotFoundMetadata).toEqual({ title: { absolute: 'Page not found · Paigasus Agents' } });
  });
});
