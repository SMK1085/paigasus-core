// SPDX-License-Identifier: Apache-2.0
//
// The needle search of the leak scans (token-leak.spec.ts, admin-privacy.spec.ts). A private text can
// reach a browser in the HTML of a document, in the Flight payload of a client navigation, and in the
// result of a Server Action. Each of them writes the same text in another way: HTML escapes `<`, `&`
// and quotes, JSON escapes quotes and often `<`, `>` and `&` as \uXXXX, and a URL percent-encodes. So a
// search for the raw text alone passes a leak of the escaped text.
import { scanned, type Seen } from './response-scan';

const htmlEscape = (text: string): string => text.replaceAll('&', '&amp;').replaceAll('<', '&lt;').replaceAll('>', '&gt;').replaceAll('"', '&quot;').replaceAll("'", '&#x27;');
/** The text as the inside of a JSON string. */
const jsonInner = (text: string): string => JSON.stringify(text).slice(1, -1);
/** JSON that writes every non-ASCII character and `<`, `>`, `&` as \uXXXX, as React's Flight does for some of them. */
const unicodeEscape = (text: string): string => text.replace(/[^\u0020-\u007e]|[<>&]/g, (char) => `\\u${char.charCodeAt(0).toString(16).padStart(4, '0')}`);

/** Every way that `needle` can show in a response. The first entry is the raw text. */
export function variants(needle: string): string[] {
  const bases = [needle, jsonInner(needle)];
  const forms = new Set<string>();
  for (const base of bases) {
    forms.add(base);
    forms.add(htmlEscape(base));
    forms.add(encodeURIComponent(base));
    forms.add(unicodeEscape(base));
    forms.add(Buffer.from(base, 'utf8').toString('base64'));
  }
  // `htmlEscape` writes `'` in two ways because React and other renderers differ. A form that equals the raw text is already in.
  forms.add(htmlEscape(needle).replaceAll('&#x27;', '&#39;'));
  return [...forms];
}

/** The responses that hold `needle` in any of its forms, each with the form that matched. */
export function holdingBy(seen: readonly Seen[], needle: string): { readonly response: Seen; readonly variant: string }[] {
  const all = variants(needle);
  return seen.flatMap((response) => {
    const variant = all.find((candidate) => response.text.includes(candidate));
    return variant === undefined ? [] : [{ response, variant }];
  });
}

/** The responses that hold `needle` in any form. */
export function holding(seen: readonly Seen[], needle: string): Seen[] {
  return holdingBy(seen, needle).map((entry) => entry.response);
}

/**
 * Proof that no response was skipped without a sign. A response that HTTP lets carry a body, and that is
 * no redirect, must have its body read. A prefetch of the router counts too: the scan buffers it through the
 * route interceptor, and this check reds when one body is missing. Returns the number
 * of redirects, whose headers were scanned and whose bodies are empty.
 */
export function expectNothingSkipped(seen: readonly Seen[]): { readonly redirects: number; readonly scanned: number } {
  const skipped = seen.filter((response) => response.expectsBody && !response.redirect && !response.bodyRead);
  if (skipped.length > 0) throw new Error(`the scan skipped ${String(skipped.length)} response(s):\n${skipped.map((response) => `${response.method} ${response.url}`).join('\n')}`);
  return { redirects: seen.filter((response) => response.redirect).length, scanned: seen.filter(scanned).length };
}
