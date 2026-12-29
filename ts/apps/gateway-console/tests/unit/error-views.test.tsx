// SPDX-License-Identifier: Apache-2.0
//
// PageError and the 403 view (spec § 6.1, § 6.2). Server components are async functions here, so a
// test awaits them and renders the element they return. FormError and SectionError have their own
// file, tests/unit/form-error.test.tsx (SMA-636).
import type { ReactElement, ReactNode } from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import { describe, expect, it, vi } from 'vitest';
import { ZoneProvider } from '@paigasus/app-shell';
import type { PaigasusError, Presentation } from '@paigasus/sdk/errors/types';
import Forbidden, { metadata as forbiddenMetadata } from '../../app/(console)/forbidden';
import ConsoleNotFound, { metadata as notFoundMetadata } from '../../app/(console)/not-found';
import RootNotFound, { metadata as rootNotFoundMetadata } from '../../app/not-found';
import { FORBIDDEN_VIEW_CORRELATION } from '@paigasus/console-core';
import { SectionError } from '../../app/_components/section-error';
import { PageError } from '../../app/_components/page-error';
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
    message: 'IAM text that must never show',
    correlationId: CID,
    requestId: null,
    retryable: false,
    metadata: {},
    transport: { kind: 'grpc', code: 7, codeName: 'PermissionDenied' },
  };
}

function render(element: ReactElement): string {
  return renderToStaticMarkup(
    <ZoneProvider zone="gateway" zones={{ gateway: '/gateway' }}>
      {element}
    </ZoneProvider>,
  );
}

describe('PageError', () => {
  it('calls forbidden() for a forbidden read, so Next answers 403', async () => {
    await expect(PageError({ error: errorWith('forbidden') })).rejects.toMatchObject({ digest: 'NEXT_HTTP_ERROR_FALLBACK;403' });
  });

  it('calls notFound() for a not-found read', async () => {
    await expect(PageError({ error: errorWith('not-found') })).rejects.toMatchObject({ digest: 'NEXT_HTTP_ERROR_FALLBACK;404' });
  });

  it.each(['degraded', 'generic', 'conflict', 'invalid-input', 'rate-limited', 'quota-exhausted'] as const)('renders ErrorState with the correlation id for %s', async (presentation) => {
    const html = render(await PageError({ error: errorWith(presentation) }));
    expect(html).toContain(CID);
    expect(html).not.toContain('IAM text');
  });

  it('renders the quota-exhausted copy, which never says "try again"', async () => {
    const html = render(await PageError({ error: errorWith('quota-exhausted') }));
    expect(html).toContain('Usage limit reached');
    expect(html).toContain('Ask an administrator');
    expect(html).not.toContain('try again');
  });

  it('renders the "not enabled" EmptyState for disabled', async () => {
    const html = render(await PageError({ error: errorWith('disabled') }));
    expect(html).toContain('This feature is not enabled on this IAM');
  });

  it('renders a "Sign in again" LINK pointing at /gateway/auth/login for relogin, never a redirect', async () => {
    setRequestHeaders({ 'x-paigasus-request-path': '/gateway/overview' });
    const html = render(await PageError({ error: errorWith('relogin') }));
    expect(html).toContain('href="/gateway/auth/login?returnTo=%2Fgateway%2Foverview"');
  });
});

describe('SectionError', () => {
  // Each caller puts it in the body of a SectionCard, below the card's h2.
  it.each(['disabled', 'not-found'] as const)('puts the %s empty state one level below the card title', async (presentation) => {
    const html = render(await SectionError({ error: errorWith(presentation) }));
    expect(html).toContain('<h3');
    expect(html).not.toContain('<h2');
  });
});

describe('the 403 view', () => {
  it('always shows the fixed copy and a way back to the gateway overview', async () => {
    const html = render(await Forbidden());
    expect(html).toContain('data-testid="forbidden-view"');
    // ZoneLink strips the current zone's base path for a same-zone, non-auth link (@paigasus/app-shell's
    // ZoneLink): "/gateway/overview" renders as href="/overview".
    expect(html).toContain('href="/overview"');
    expect(html).not.toContain('data-testid="correlation-id"');
  });

  // ONE case for both values of the constant, so no case is ever skipped. In 'header' mode it fails
  // when the view stops reading the header; in 'fallback' mode it fails when the view shows the id.
  it('shows the correlation id proxy.ts set in header mode, and no id in fallback mode (spec § 6.2)', async () => {
    setRequestHeaders({ 'paigasus-correlation-id': CID });
    const html = render(await Forbidden());
    if (FORBIDDEN_VIEW_CORRELATION === 'header') {
      expect(html).toContain(`data-testid="correlation-id">${CID}<`);
    } else {
      expect(html).not.toContain(CID);
    }
  });
});

describe('the headings and the titles (SMA-1111)', () => {
  it('shows a page error as the h1 of the page', async () => {
    const html = render(await PageError({ error: errorWith('degraded') }));
    expect(html.match(/<h1/g)).toHaveLength(1);
    const disabled = render(await PageError({ error: errorWith('disabled') }));
    expect(disabled.match(/<h1/g)).toHaveLength(1);
  });

  it('shows a section error below the heading of its card', async () => {
    const html = render(await SectionError({ error: errorWith('degraded') }));
    expect(html).toContain('<h3');
    expect(html).not.toMatch(/<h[12]/);
  });

  it('puts a section error one level higher when the page asks for it', async () => {
    const html = render(await SectionError({ error: errorWith('degraded'), headingLevel: 2 }));
    expect(html).toContain('<h2');
  });

  it('has one h1 in the 403 view', async () => {
    expect(render(await Forbidden()).match(/<h1/g)).toHaveLength(1);
  });

  it('has a 404 view with the way back of this console', () => {
    const html = render(<ConsoleNotFound />);
    expect(html).toContain('data-testid="not-found-view"');
    expect(html).toContain('Page not found');
    expect(html).toContain('Back to the gateway overview');
    expect(html).toContain('href="/overview"');
    expect(html.match(/<h1/g)).toHaveLength(1);
  });

  it('has a root 404 view with no zone provider above it', () => {
    const html = renderToStaticMarkup(<RootNotFound />);
    expect(html).toContain('data-testid="root-not-found"');
    expect(html).toContain('href="/gateway/"');
    expect(html.match(/<h1/g)).toHaveLength(1);
  });

  it('sets the titles of the 403 and the 404 views', () => {
    expect(forbiddenMetadata).toEqual({ title: 'Access denied' });
    expect(notFoundMetadata).toEqual({ title: 'Page not found' });
    expect(rootNotFoundMetadata).toEqual({ title: { absolute: 'Page not found · Paigasus AI Gateway' } });
  });
});
