// SPDX-License-Identifier: Apache-2.0
// @vitest-environment jsdom
//
// The zone overview's full discovery-state matrix (spec § 10.2). Assert on the rendered markup,
// never on the props passed in.
import { cleanup, render as mount, screen } from '@testing-library/react';
import { renderToStaticMarkup } from 'react-dom/server';
import { afterEach, describe, expect, it } from 'vitest';
import type { ServiceState } from '@paigasus/discovery/types';
import { gatewayView } from '../../app/_components/gateway-state';
import { ZoneOverview } from '../../app/_components/zone-overview';

function available(capabilities: readonly string[]): ServiceState {
  return { state: 'available', service: 'gateway', descriptor: { service: 'gateway', version: '1.2.3', capabilities }, capabilities };
}

function degraded(): ServiceState {
  return {
    state: 'degraded',
    service: 'gateway',
    reason: 'timeout',
    descriptor: { service: 'gateway', version: '1.2.3', capabilities: ['gateway.chat.stream'] },
    capabilities: ['gateway.chat.stream'],
  };
}

function absent(): ServiceState {
  return { state: 'absent', service: 'gateway' };
}

function render(state: ServiceState): string {
  return renderToStaticMarkup(<ZoneOverview view={gatewayView(state)} />);
}

afterEach(() => {
  cleanup();
});

describe('ZoneOverview', () => {
  it.each([
    [available([]), 'The gateway is available'],
    [degraded(), 'The gateway is not available'],
    [absent(), 'The gateway is not configured'],
  ])('is one card that the state title names', (state, title) => {
    mount(<ZoneOverview view={gatewayView(state)} />);
    expect(screen.getByRole('region', { name: title }).getAttribute('data-testid')).toBe('zone-overview');
  });

  it('has no page heading, no playground note, and "Capabilities" one level below the card title', () => {
    mount(<ZoneOverview view={gatewayView(available([]))} />);
    expect(screen.queryByRole('heading', { level: 1 })).toBeNull();
    expect(screen.getByRole('heading', { level: 3, name: 'Capabilities' })).toBeDefined();
    expect(screen.queryByTestId('playground-note')).toBeNull();
  });

  it('puts the empty state below the card title', () => {
    mount(<ZoneOverview view={gatewayView(available([]))} />);
    expect(screen.getByRole('heading', { level: 3, name: 'No capabilities reported' })).toBeDefined();
  });

  it('reports an available gateway with the capability as streaming, with its version', () => {
    const html = render(available(['gateway.chat.stream']));
    expect(html).toContain('data-state="available"');
    expect(html).toContain('data-streaming="true"');
    expect(html).toContain('gateway.chat.stream');
    expect(html).toContain('1.2.3');
  });

  it('reports an available gateway without the capability as not streaming', () => {
    const html = render(available([]));
    expect(html).toContain('data-streaming="false"');
    expect(html).toContain('Streaming chat (gateway.chat.stream) is not available.');
  });

  it('shows a visible reason for a degraded gateway, and does not report streaming', () => {
    const html = render(degraded());
    expect(html).toContain('data-state="degraded"');
    expect(html).toContain('data-testid="gateway-reason"');
    expect(html).toContain('timeout');
    expect(html).toContain('data-streaming="false"');
  });

  it('shows no version and no capability list for an absent gateway', () => {
    const html = render(absent());
    expect(html).toContain('data-state="absent"');
    expect(html).not.toContain('data-testid="gateway-version"');
    expect(html).not.toContain('data-testid="gateway-capabilities"');
  });

  it('says that the status is not only for the organization in the header (SMA-975)', () => {
    expect(render(absent())).toContain('This status applies to all organizations.');
  });
});
