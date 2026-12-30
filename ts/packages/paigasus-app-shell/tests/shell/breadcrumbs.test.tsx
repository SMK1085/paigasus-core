// SPDX-License-Identifier: Apache-2.0
import { render, screen } from '@testing-library/react';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { Breadcrumbs } from '../../src/shell/breadcrumbs';
import { ZoneLinkError } from '../../src/zone/errors';
import { expectNoAxeViolations } from '../axe';
import { silenceReactErrorLog } from '../support/console';
import { inZone } from '../support/providers';

vi.mock('next/link', () => import('../support/next-link-double'));

afterEach(() => {
  vi.restoreAllMocks();
});

const TRAIL = [
  { label: 'Gateway', href: '/gateway' },
  { label: 'Users', href: '/iam/users' },
  { label: 'Ada', href: '/iam/users/u1' },
] as const;

describe('Breadcrumbs (spec § 8.4)', () => {
  it('renders <nav aria-label="Breadcrumb"><ol> with one item per crumb', () => {
    render(inZone(<Breadcrumbs items={TRAIL} />));
    const nav = screen.getByRole('navigation', { name: 'Breadcrumb' });
    expect(nav.querySelector('ol')).not.toBeNull();
    expect(screen.getAllByRole('listitem')).toHaveLength(3);
  });

  it('the last item is aria-current="page" and is NOT a link, even though it has an href', () => {
    render(inZone(<Breadcrumbs items={TRAIL} />));
    expect(screen.getByText('Ada').closest('[aria-current]')).toHaveAttribute('aria-current', 'page');
    expect(screen.queryByRole('link', { name: 'Ada' })).not.toBeInTheDocument();
  });

  it('earlier crumbs are ZoneLinks: a cross-zone crumb is a plain <a>, a same-zone crumb is soft', () => {
    render(inZone(<Breadcrumbs items={TRAIL} />));
    const gateway = screen.getByRole('link', { name: 'Gateway' });
    expect(gateway).not.toHaveAttribute('data-next-link');
    expect(gateway).toHaveAttribute('href', '/gateway');
    expect(screen.getByRole('link', { name: 'Users' })).toHaveAttribute('data-next-link');
  });

  it('a crumb whose href matches no zone is plain text, and the trail keeps its length', () => {
    render(inZone(<Breadcrumbs items={[{ label: 'Billing', href: '/billing' }, { label: 'Invoice' }]} />));
    expect(screen.queryByRole('link', { name: 'Billing' })).not.toBeInTheDocument();
    expect(screen.getByText('Billing')).toBeInTheDocument();
    expect(screen.getAllByRole('listitem')).toHaveLength(2);
  });

  it('a malformed href on the LAST crumb throws ZoneLinkError, even though the last crumb never links (F8)', () => {
    silenceReactErrorLog();
    expect(() =>
      render(
        inZone(
          <Breadcrumbs
            items={[
              { label: 'Users', href: '/iam/users' },
              { label: 'Ada', href: 'https://evil.example' },
            ]}
          />,
        ),
      ),
    ).toThrow(ZoneLinkError);
  });

  it('a crumb with no href before the last one is plain text', () => {
    render(inZone(<Breadcrumbs items={[{ label: 'Settings' }, { label: 'Keys' }]} />));
    expect(screen.queryByRole('link')).not.toBeInTheDocument();
    expect(screen.getByText('Settings').closest('[aria-current]')).toBeNull();
  });

  it('the separators are aria-hidden, one between each pair of crumbs', () => {
    const { container } = render(inZone(<Breadcrumbs items={TRAIL} />));
    const separators = container.querySelectorAll('[aria-hidden="true"]');
    expect(separators).toHaveLength(2);
    for (const separator of separators) expect(separator).toHaveTextContent('/');
  });

  it('turns prefetch off on each crumb link: a prefetch starts a server render (SMA-1109)', () => {
    render(inZone(<Breadcrumbs items={TRAIL} />));
    expect(screen.getByRole('link', { name: 'Users' })).toHaveAttribute('data-prefetch', 'false');
  });

  it('isolates each label and gives it no new base direction (SMA-1109)', () => {
    const name = '\u05d0\u05d1\u05d2 1';
    const { container } = render(inZone(<Breadcrumbs items={[{ label: name, href: '/iam/users' }, { label: name }, { label: name }]} />));
    // A link, a plain crumb and the last crumb.
    const isolated = [...container.getElementsByClassName('[unicode-bidi:isolate]')];
    expect(isolated.map((element) => element.textContent)).toEqual([name, name, name]);
    expect(isolated[0]?.parentElement?.tagName).toBe('A');
    expect(isolated[2]?.parentElement).toHaveAttribute('aria-current', 'page');
  });

  it('does not let a right-to-left name set the direction of the whole label (SMA-1109)', () => {
    // `<bdi>` is `dir=auto`. It does not skip U+2068, so the first letter of the name would set the direction.
    const label = '\u2068\u05d3\u05d5\u05d7\u2069 (2024.reports@example.test)';
    const { container } = render(inZone(<Breadcrumbs items={[{ label }]} />));
    const element = screen.getByText(label);
    expect(element).toHaveClass('[unicode-bidi:isolate]');
    expect(element).not.toHaveAttribute('dir');
    expect(element.tagName).not.toBe('BDI');
    expect(container.querySelector('bdi, [dir]')).toBeNull();
  });

  it('is as small as a sidebar group heading, but not muted (SMA-975)', () => {
    const { container } = render(inZone(<Breadcrumbs items={TRAIL} />));
    const list = container.querySelector('ol');
    expect(list).toHaveClass('text-xs');
    expect(list).not.toHaveClass('text-sm');
    expect(list).not.toHaveClass('text-muted-foreground');
    expect(screen.getByText('Ada')).not.toHaveClass('text-muted-foreground');
  });

  it('each item can shrink and wrap a long name with no space (a real browser proves it in the agents console e2e)', () => {
    render(inZone(<Breadcrumbs items={TRAIL} />));
    for (const item of screen.getAllByRole('listitem')) {
      expect(item).toHaveClass('min-w-0');
      expect(item).toHaveClass('[overflow-wrap:anywhere]');
    }
  });

  it('an empty list renders nothing', () => {
    const { container } = render(inZone(<Breadcrumbs items={[]} />));
    expect(container).toBeEmptyDOMElement();
  });

  it('has no axe violations (AC 5)', async () => {
    render(inZone(<Breadcrumbs items={TRAIL} />));
    await expectNoAxeViolations();
  });
});
