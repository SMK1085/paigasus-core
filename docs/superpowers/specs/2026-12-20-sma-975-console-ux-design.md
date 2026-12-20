# SMA-975: keep the organization across consoles, compact breadcrumb, visible cards

Status: approved by Sven on 2026-12-20, with two corrections (marked below).

## Why

A user who switches from one console to another must select the organization again. The breadcrumb
uses too much vertical space. A card has the page colour, so a dark page is black on black.

## Goals

1. **Organization.** A cookie stores the last organization that the user opened.
   - The header shows it on every page, also on a page with no organization in the URL.
   - The console switcher opens the page of that organization in the other console.
2. **Breadcrumb.** 12px text, as the group headings of the sidebar. Correction from Sven: the text
   is **not muted**. 12px above it and 12px below it, in place of 24px and 32px. All three consoles.
3. **Cards.** A new `card` token. Dark mode: the dark grey of the menus. Correction from Sven: light
   mode is **off-white**, not white.

## Non-goals

- The selection does not follow the user to another device or browser.
- The start page after a login does not change.
- No change to IAM, to the session or to `@paigasus/auth`.

## Rules for the organization

This amends decision D1 of SMA-510 ("the URL owns the selection"). The URL still wins. The cookie
fills the gap when the URL names no organization.

| URL | Cookie | Header | Console switcher opens |
|---|---|---|---|
| organization in the list | any | the URL organization | its page in the other console |
| organization not in the list (archived, or opened by a platform admin) | any | none selected | the start page |
| no organization | in the list | the cookie organization | its page in the other console |
| no organization | missing, not valid, or not in the list | none selected | the start page |

- "The list" is `switcherOrgs(scopes)`: no archived organization, and only those of the user.
- Only an organization in the list goes into the cookie. A console never deletes the cookie, so a
  failed scope read does not lose the selection.
- The entry of the current console in the switcher keeps its start page.
- If the user has no access to the page in the other console, the 403 page shows, as it does today
  after a selection by hand.
- Cookie: `__Host-pgs_org`, value = lower-case UUID, `Path=/; Secure; SameSite=Lax;
  Max-Age=31536000`. Client code writes it, so it is not `HttpOnly`. It is a preference. It is never
  an input to an authorization decision.

## Approaches

- **Cookie (selected).** The server reads it, so the first paint is correct. All consoles share one
  origin.
- **Only in the links of the switcher.** No storage, but the selection is lost on each page with no
  organization in the URL.
- **Browser storage.** The server cannot read it, so the header shows "none selected" for a moment.
- **IAM preference.** Works across devices, but needs a new API.

## Calls made by the author

- One `ConsolePage` component in `@paigasus/app-shell` owns the page padding and the trail, so the
  spacing has one source.
- The settings lists, the bulk replay box and the API key token box also get the card colour.
  Empty states and error boxes do not change.
- Light card: `oklch(0.985 0.001 286.4)`. Dark card: `oklch(0.21 0.006 285.9)`, the popover value.
