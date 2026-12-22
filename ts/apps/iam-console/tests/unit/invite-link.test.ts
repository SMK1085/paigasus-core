// SPDX-License-Identifier: Apache-2.0
//
// The invite link (SMA-974 spec § 9): the link comes from the public origin and the zone prefix.
import { describe, expect, it, vi } from 'vitest';

vi.mock('../../lib/auth', () => ({ authRuntime: () => Promise.resolve({ publicOrigin: 'https://console.example.com' }) }));

const { INVITE_PATH, INVITE_TOKEN_HEADER, inviteLink, isInviteTokenShape } = await import('../../lib/invite');

const TOKEN = 'A'.repeat(43);

describe('inviteLink', () => {
  it('builds_the_link_from_the_public_origin_and_the_base_path', async () => {
    const link = await inviteLink(TOKEN);

    expect(link).toBe(`https://console.example.com/iam/invite/${TOKEN}`);
    expect(link.endsWith(`${INVITE_PATH}/${TOKEN}`)).toBe(true);
  });

  it('names_the_token_header', () => {
    expect(INVITE_TOKEN_HEADER).toBe('x-paigasus-invite-token');
  });
});

describe('isInviteTokenShape', () => {
  it('accepts_43_base64url_characters', () => {
    expect(isInviteTokenShape(TOKEN)).toBe(true);
    expect(isInviteTokenShape('a-_0'.repeat(10) + 'abc')).toBe(true);
  });

  it.each(['', 'A'.repeat(42), 'A'.repeat(44), `${'A'.repeat(42)}=`, `${'A'.repeat(42)}+`, `${'A'.repeat(42)}/`, `${'A'.repeat(42)} `, `${'A'.repeat(42)}\n`])('refuses_%j', (token) => {
    expect(isInviteTokenShape(token)).toBe(false);
  });
});
