// SPDX-License-Identifier: Apache-2.0
import { describe, expect, it } from 'vitest';
import { PAGE_SIZE, nextHref, pathWith, parsePageToken, singleParam } from '../../lib/page-token';

describe('parsePageToken', () => {
  it('reads one value', () => {
    expect(parsePageToken('abc')).toBe('abc');
  });

  it('reads the first of many values', () => {
    expect(parsePageToken(['first', 'second'])).toBe('first');
  });

  it('gives an empty token when the value is absent or an empty list', () => {
    expect(parsePageToken(undefined)).toBe('');
    expect(parsePageToken([])).toBe('');
  });

  it('accepts 512 characters and refuses 513', () => {
    expect(parsePageToken('a'.repeat(512))).toBe('a'.repeat(512));
    expect(parsePageToken('a'.repeat(513))).toBe('');
  });
});

describe('nextHref', () => {
  it('gives null for an empty token', () => {
    expect(nextHref('/agents/orgs/x', '')).toBeNull();
  });

  it('adds the token to the path', () => {
    expect(nextHref('/agents/orgs/x', 'abc')).toBe('/agents/orgs/x?pageToken=abc');
  });

  it('keeps the given entries before the token, and encodes the token', () => {
    expect(nextHref('/agents/orgs/x', 'a b+/=', { archived: '1' })).toBe('/agents/orgs/x?archived=1&pageToken=a+b%2B%2F%3D');
  });
});

describe('nextHref with a parameter name', () => {
  it('uses the given name, and keeps the other entries', () => {
    expect(nextHref('/p', 'abc', { pageToken: 'agents-1' }, 'inboxPageToken')).toBe('/p?pageToken=agents-1&inboxPageToken=abc');
  });
});

describe('singleParam', () => {
  it('gives one text, and null for an absent value and for an array', () => {
    expect(singleParam('runs')).toBe('runs');
    expect(singleParam(undefined)).toBeNull();
    expect(singleParam(['runs'])).toBeNull();
  });
});

describe('pathWith', () => {
  it('adds the entries, or gives the path alone', () => {
    expect(pathWith('/p', {})).toBe('/p');
    expect(pathWith('/p', { tab: 'events', status: 'done' })).toBe('/p?tab=events&status=done');
  });
});

describe('PAGE_SIZE', () => {
  it('is 50', () => {
    expect(PAGE_SIZE).toBe(50);
  });
});
