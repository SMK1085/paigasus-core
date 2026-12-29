// SPDX-License-Identifier: Apache-2.0
import { render, screen } from '@testing-library/react';
import { describe, expect, it, vi } from 'vitest';
import { ConsolePage } from '../../src/shell/console-page';
import { expectNoAxeViolations } from '../axe';
import { inZone } from '../support/providers';

vi.mock('next/link', () => import('../support/next-link-double'));

const CRUMBS = [{ label: 'Users', href: '/iam/users' }, { label: 'Ada' }] as const;

describe('ConsolePage (SMA-975)', () => {
  it('renders the trail first, close to the top, and then the content', () => {
    render(
      inZone(
        <ConsolePage crumbs={CRUMBS} data-testid="page">
          <p>Body</p>
        </ConsolePage>,
      ),
    );
    const page = screen.getByTestId('page');
    expect(page).toHaveClass('gap-3', 'px-6', 'pt-3', 'pb-6');
    expect(page.children).toHaveLength(2);
    expect(page.children[0]).toBe(screen.getByRole('navigation', { name: 'Breadcrumb' }));
    expect(page.children[1]).toContainElement(screen.getByText('Body'));
    expect(page.children[1]).toHaveClass('flex', 'flex-col', 'gap-8');
  });

  it('className replaces the default gap between the sections', () => {
    render(
      inZone(
        <ConsolePage crumbs={CRUMBS} className="gap-6" data-testid="page">
          <p>Body</p>
        </ConsolePage>,
      ),
    );
    const content = screen.getByTestId('page').children[1];
    expect(content).toHaveClass('gap-6');
    expect(content).not.toHaveClass('gap-8');
  });

  it('renders the header and the tabs between the trail and the content', () => {
    render(
      inZone(
        <ConsolePage crumbs={CRUMBS} data-testid="page" header={<h1>Ada</h1>} tabs={<nav aria-label="Sections" />}>
          <p>Body</p>
        </ConsolePage>,
      ),
    );
    const page = screen.getByTestId('page');
    expect(page.children).toHaveLength(4);
    expect(page.children[1]).toContainElement(screen.getByRole('heading', { level: 1, name: 'Ada' }));
    expect(page.children[2]).toContainElement(screen.getByRole('navigation', { name: 'Sections' }));
    expect(page.children[3]).toContainElement(screen.getByText('Body'));
  });

  it('has no axe violations', async () => {
    render(
      inZone(
        <ConsolePage crumbs={CRUMBS}>
          <p>Body</p>
        </ConsolePage>,
      ),
    );
    await expectNoAxeViolations();
  });
});
