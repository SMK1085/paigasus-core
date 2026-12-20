// SPDX-License-Identifier: Apache-2.0
import { describe, expect, it } from 'vitest';
import { describeUnread, errorNameOf } from '../../testing/index';

const TOKEN = 'tok-0123456789abcdef-SECRET';

describe('describeUnread', () => {
  it('names method, origin, path, status, type and the error name', () => {
    expect(describeUnread({ url: 'http://127.0.0.1:4000/iam/orgs/o1', method: 'GET', status: 200, resourceType: 'fetch', errorName: 'Error' })).toBe(
      'GET http://127.0.0.1:4000/iam/orgs/o1 status=200 type=fetch bodyReadError=Error',
    );
  });

  it('flags the _rsc query and prints no query value', () => {
    const line = describeUnread({ url: `http://h:1/iam/orgs?_rsc=abc12&code=${TOKEN}&state=${TOKEN}`, method: 'GET', status: 200, resourceType: 'fetch', errorName: null });
    expect(line).toBe('GET http://h:1/iam/orgs [_rsc] status=200 type=fetch bodyReadError=none');
    expect(line).not.toContain(TOKEN);
    expect(line).not.toContain('code=');
  });

  it('does not print an url that does not parse', () => {
    const line = describeUnread({ url: `not a url ${TOKEN}`, method: 'POST', status: 500, resourceType: 'other', errorName: null });
    expect(line).not.toContain(TOKEN);
    expect(line).toContain('POST <url not parsed> status=500');
  });
});

describe('errorNameOf', () => {
  it('keeps the name and drops the message', () => {
    const error = new TypeError(`bad ${TOKEN}`);
    expect(errorNameOf(error)).toBe('TypeError');
    expect(errorNameOf(error)).not.toContain(TOKEN);
  });
  it('does not trust a name that is not a plain word', () => {
    expect(errorNameOf({ name: `x ${TOKEN}` })).toBe('Error');
    expect(errorNameOf('text')).toBe('Error');
    expect(errorNameOf(null)).toBe('Error');
  });
});
