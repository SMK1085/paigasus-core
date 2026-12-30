// SPDX-License-Identifier: Apache-2.0
//
// The needle search of the leak scans (token-leak.spec.ts, admin-privacy.spec.ts). A private text can
// reach a browser in the HTML of a document, in the Flight payload of a client navigation, and in the
// result of a Server Action. Each of them writes the same text in another way: HTML escapes `<`, `&`
// and quotes, JSON escapes quotes and often `<`, `>` and `&` as \uXXXX, and a URL percent-encodes. So a
// search for the raw text alone passes a leak of the escaped text.
// The REAL escape function of Next, not a copy: it writes the inline Flight of an HTML document. It escapes only
// `& < >` and U+2028/9, so a letter with an accent stays as it is, and `unicodeEscape` never matches that.
import { htmlEscapeJsonString } from 'next/dist/shared/lib/htmlescape.js';
import { scanned, type Seen } from '@paigasus/console-core/testing/playwright';

const htmlEscape = (text: string): string => text.replaceAll('&', '&amp;').replaceAll('<', '&lt;').replaceAll('>', '&gt;').replaceAll('"', '&quot;').replaceAll("'", '&#x27;');
/**
 * The forms of `outerHTML`, so of `page.content()`. A text node gets `& < >` only, so a quote stays. An older
 * attribute value gets `&` and `"` only, so `<` and `>` stay.
 */
const domTextEscape = (text: string): string => text.replaceAll('&', '&amp;').replaceAll('<', '&lt;').replaceAll('>', '&gt;');
const domAttributeEscape = (text: string): string => text.replaceAll('&', '&amp;').replaceAll('"', '&quot;');
/**
 * The forms of a raw value in a URL, so of code that does not call `encodeURIComponent`. The URL parser of
 * the browser and `encodeURI` keep `&`. `URLSearchParams` writes a space as `+`.
 */
const urlForms = (text: string): string[] => [encodeURI(text), new URLSearchParams([['', text]]).toString().slice(1)];
/** The text as the inside of a JSON string. */
const jsonInner = (text: string): string => JSON.stringify(text).slice(1, -1);
/** JSON that writes every non-ASCII character and `<`, `>`, `&` as \uXXXX. Next's inline script does NOT do this for non-ASCII; `inlineScriptForm` is that form. */
const unicodeEscape = (text: string): string => text.replace(/[^\u0020-\u007e]|[<>&]/g, (char) => `\\u${char.charCodeAt(0).toString(16).padStart(4, '0')}`);

/**
 * The text as the inline Flight of an HTML document holds it: `self.__next_f.push([1,"<chunk>"])`. The chunk is
 * a JSON string of the Flight row, and the row holds the text as JSON too, so a quote is escaped twice. Next then
 * runs the whole script text through `htmlEscapeJsonString`.
 */
export const inlineScriptForm = (text: string): string => htmlEscapeJsonString(text);

/** Every way that `needle` can show in a response. The first entry is the raw text. */
export function variants(needle: string): string[] {
  // The text, the text as a JSON string, and the text as a JSON string inside a JSON string (a Flight row in a push call).
  const once = jsonInner(needle);
  const twice = jsonInner(once);
  const bases = [needle, once, twice];
  const forms = new Set<string>();
  for (const base of bases) {
    forms.add(base);
    forms.add(htmlEscape(base));
    forms.add(domTextEscape(base));
    forms.add(domAttributeEscape(base));
    forms.add(encodeURIComponent(base));
    forms.add(unicodeEscape(base));
    forms.add(inlineScriptForm(base));
    forms.add(Buffer.from(base, 'utf8').toString('base64'));
    // A URL form keeps `&`, so a script or an HTML page escapes it.
    for (const url of urlForms(base)) {
      forms.add(url);
      forms.add(htmlEscape(url));
      forms.add(domTextEscape(url));
      forms.add(unicodeEscape(url));
    }
  }
  // `htmlEscape` writes `'` in two ways because React and other renderers differ. A form that equals the raw text is already in.
  forms.add(htmlEscape(needle).replaceAll('&#x27;', '&#39;'));
  return [...forms];
}

/** The text of each `<script>self.__next_f.push(...)</script>` of an HTML document, joined. Empty for any other response. */
export function inlineFlightOf(response: Seen): string {
  if (!response.contentType.includes('text/html')) return '';
  return [...response.text.matchAll(/<script[^>]*>(self\.__next_f\.push[\s\S]*?)<\/script>/g)].map((match) => match[1] ?? '').join('\n');
}

/** The HTML responses that hold `needle`, in any form, inside an inline Flight script. */
export function holdingInlineFlight(seen: readonly Seen[], needle: string): Seen[] {
  const all = variants(needle);
  return seen.filter((response) => {
    const flight = inlineFlightOf(response);
    return all.some((candidate) => flight.includes(candidate));
  });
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
