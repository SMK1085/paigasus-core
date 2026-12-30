// SPDX-License-Identifier: Apache-2.0
//
// The needle search of the e2e leak scans (tests/e2e/support/leak.ts). A scan that cannot find an escaped
// text passes a leak, so the forms are pinned here with no browser.
import { describe, expect, it } from 'vitest';
import { htmlEscapeJsonString } from 'next/dist/shared/lib/htmlescape.js';
import { expectNothingSkipped, holding, holdingBy, holdingInlineFlight, inlineFlightOf, variants } from '../e2e/support/leak';
import type { Seen } from '@paigasus/console-core/testing/playwright';

const NEEDLE = `SECRET-<b>&"x'-é`;

function response(text: string, over: Partial<Seen> = {}): Seen {
  return {
    url: 'https://x/agents/p',
    method: 'GET',
    status: 200,
    resourceType: 'document',
    errorName: null,
    contentType: 'text/html',
    action: false,
    expectsBody: true,
    redirect: false,
    bodyRead: true,
    buffered: true,
    prefetchRsc: false,
    body: text,
    text,
    ...over,
  };
}

describe('variants', () => {
  it('starts with the raw text', () => {
    expect(variants(NEEDLE)[0]).toBe(NEEDLE);
  });

  it.each([
    ['html', 'SECRET-&lt;b&gt;&amp;&quot;x&#x27;-é'],
    ['json', 'SECRET-<b>&\\"x\'-é'],
    ['json unicode', 'SECRET-\\u003cb\\u003e\\u0026\\"x\'-\\u00e9'],
    ['url', encodeURIComponent(NEEDLE)],
    ['base64', Buffer.from(NEEDLE, 'utf8').toString('base64')],
  ])('finds the %s form', (_name, written) => {
    expect(holding([response(`before ${written} after`)], NEEDLE)).toHaveLength(1);
  });

  // `page.content()`: a text node keeps a quote, and an older attribute value keeps `<` and `>`.
  it.each([
    ['DOM text', `SECRET-&lt;b&gt;&amp;"x'-é`],
    ['DOM attribute', `SECRET-<b>&amp;&quot;x'-é`],
  ])('finds the %s form', (_name, written) => {
    expect(holding([response(`before ${written} after`)], NEEDLE)).toHaveLength(1);
  });

  it('says which form matched', () => {
    const [hit] = holdingBy([response('a SECRET-&lt;b&gt;&amp;&quot;x&#x27;-é b')], NEEDLE);
    expect(hit?.variant).not.toBe(NEEDLE);
  });

  it('finds nothing in a text without the needle', () => {
    expect(holding([response('nothing of it')], NEEDLE)).toEqual([]);
  });
});

/**
 * A credential that code puts into a URL with no `encodeURIComponent`. The REAL URL parser writes each URL
 * here: it encodes `<`, `>`, `"` and a space, and it keeps `&`.
 */
describe.each(['canary-<&">-url-1', 'canary refused url 2'])('a raw value %s in a URL', (needle) => {
  const params = new URL('https://x/p');
  params.searchParams.set('c', needle);
  const urls: readonly (readonly [string, string])[] = [
    ['a query', new URL(`https://x/p?c=${needle}`).href],
    ['a path', new URL(`https://x/p/${needle}`).href],
    ['a hash', new URL(`https://x/p#${needle}`).href],
    ['encodeURI', encodeURI(`https://x/p?c=${needle}`)],
    ['URLSearchParams', params.href],
  ];

  it.each(urls)('is found in %s', (_name, url) => {
    expect(holding([response(url)], needle)).toHaveLength(1);
  });

  it.each(urls)('is found in %s that a script or an HTML page holds', (_name, url) => {
    expect(holding([response(htmlEscapeJsonString(JSON.stringify(url)))], needle)).toHaveLength(1);
    expect(holding([response(url.replaceAll('&', '&amp;'))], needle)).toHaveLength(1);
  });
});

describe('the inline Flight of an HTML document', () => {
  // Next writes `self.__next_f.push([1,<chunk>])` with `htmlEscapeJsonString(JSON.stringify(chunk))`. The chunk is a
  // Flight row, and the row holds the text as JSON. So the text is a JSON string inside a JSON string, and Next
  // escapes only `& < >` and U+2028/9: a letter with an accent stays raw. The REAL function of Next is used here.
  const row = `1:${JSON.stringify({ children: NEEDLE })}\n`;
  const script = `<script>self.__next_f.push([1,${htmlEscapeJsonString(JSON.stringify(row))}])</script>`;
  const page = response(`<html><body>${script}</body></html>`);

  it('is found by `variants`, and only through the form of Next', () => {
    expect(holding([page], NEEDLE)).toHaveLength(1);
    // The letter with an accent is raw in the script, so a search for the \u00e9 form alone cannot match.
    expect(page.text).toContain('é');
    expect(page.text).not.toContain('\\u00e9');
  });

  it('is found by the inline-only search, which reads the script text only', () => {
    expect(inlineFlightOf(page)).toContain('self.__next_f.push');
    expect(holdingInlineFlight([page], NEEDLE)).toHaveLength(1);
  });

  it('does not count a text that sits in the HTML outside a script', () => {
    const outside = response(`<html><body><p>${NEEDLE.replace(/&/g, '&amp;').replace(/</g, '&lt;')}</p></body></html>`);
    expect(holdingInlineFlight([outside], NEEDLE)).toHaveLength(0);
  });

  it('does not search a response that is no HTML document', () => {
    expect(inlineFlightOf(response(script, { contentType: 'text/x-component' }))).toBe('');
  });
});

describe('expectNothingSkipped', () => {
  it('passes when each body was read, and counts the redirects', () => {
    expect(expectNothingSkipped([response('a'), response('', { redirect: true, bodyRead: false })])).toEqual({ redirects: 1, scanned: 1 });
  });

  it('names a response that HTTP lets carry a body and whose body was not read', () => {
    expect(() => expectNothingSkipped([response('', { bodyRead: false, url: 'https://x/agents/skipped' })])).toThrow(/skipped/);
  });

  it('names a prefetch of the router that was not read', () => {
    expect(() => expectNothingSkipped([response('', { bodyRead: false, prefetchRsc: true })])).toThrow(/skipped 1/);
  });

  it('lets a response with no body by HTTP rule pass', () => {
    expect(expectNothingSkipped([response('', { expectsBody: false, bodyRead: false })]).redirects).toBe(0);
  });
});
