# @paigasus/app-shell

The shared chrome of every Paigasus console zone: the header, the console
switcher, the primary navigation sidebar, the org and team switcher, the user
menu, and breadcrumbs. It also holds the error views, the 404 views, and the
Tools panel of the consoles.

The package is also the one place that knows the zone map. A link to another
zone must be a hard navigation (ADR-0017). `ZoneLink` makes it one.

## Providers

| Component                                                       | Needs                                                                                                                                        |
| --------------------------------------------------------------- | -------------------------------------------------------------------------------------------------------------------------------------------- |
| `AppShell`                                                      | `ZoneProvider` and `SessionProvider` (from `@paigasus/auth/client`). Without a `SessionProvider` it throws `UseSessionOutsideProviderError`. |
| `PublicShell`                                                   | `ZoneProvider` only. It never calls `useSession()`.                                                                                          |
| `PrimaryNav`                                                    | `ZoneProvider` and `SessionProvider`.                                                                                                        |
| `ZoneLink`, `Switcher`, `Breadcrumbs`                           | `ZoneProvider`.                                                                                                                              |
| `ConsolePage`, `TabNav`                                         | `ZoneProvider`.                                                                                                                              |
| `OrgSwitcherShell`                                              | The same as `AppShell`.                                                                                                                      |
| `SignInAgain`, `FormErrorView`, `ForbiddenView`, `NotFoundView` | `ZoneProvider`.                                                                                                                              |
| `RootErrorView`, `RootNotFoundView`                             | Nothing.                                                                                                                                     |

## The page frame (SMA-975)

A page with a trail renders `ConsolePage`, not `Breadcrumbs` and a `div` of its
own. `ConsolePage` owns the page padding and the space around the trail, so the
trail is equally compact in each console. `crumbs` is the trail. `className`
replaces the default `gap-8` between the sections.

Each breadcrumb label has `unicode-bidi: isolate` and no `dir` attribute. A name
in a label cannot reorder the text around it, and it does not set the direction
of the label (SMA-1109).

Two more props are optional (SMA-1094). `header` is the head of the page, for
example a `PageHeader` from `@paigasus/ui`. `tabs` holds the tabs of the page,
for example a `TabNav`. The order is: trail, header, tabs, content.

## The tabs of a page (SMA-1094)

`TabNav` renders the tabs of a page as links. Thus the back button and a shared
link work. It does not hold state.

- `label` is the accessible name of the `nav` element.
- `items` is the list of tabs. Each item has an `id`, a `label`, and an `href`.
  The `href` follows the href contract below, and it can hold a query.
- `current` is the `id` of the current item. That link has
  `aria-current="page"`.
- The links do not prefetch.
- An item whose `href` matches no configured zone is left out. With no item
  left, `TabNav` renders nothing.

## Entries of the selected organization (SMA-1094)

A `NavEntry` with `orgSuffix` opens a page of the selected organization. For such
an entry, `href` is the path of the organization list, for example
`/gateway/orgs`. The link is `${href}/${orgId}${orgSuffix}`. `orgSuffix` is `""`
or starts with `/`. Other values throw `ZoneLinkError`.

Pass the organization as the optional `orgId` prop of `AppShell` or
`PrimaryNav`. Only a value in the UUID form counts as an organization. Only the
Primary nav reads `orgSuffix`.

Pass the `[org]` route segment as written when the page has one. Pass
`useOrgSelection().currentId` only when it has none. `currentId` alone is wrong:
it is `null` for an organization that is not in the user's list.

With no organization, the nav drops each organization entry that would be
visible. A group that then has no entry shows its heading and the text "Select an
organization.". A group that still has another entry shows no note. An entry that
is `absent`, or that `requires` hides, leaves no note.

A group that holds organization entries and other entries shows no note when no
organization is selected; put organization entries in a group of their own, and
put that group last.

## The error views and the 404 views (SMA-1111)

The views take plain props. Select a view by what failed.

| What failed                              | View               |
| ---------------------------------------- | ------------------ |
| The whole page                           | `PageErrorView`    |
| One section, and the page stays          | `SectionErrorView` |
| A Server Action of a form or a dialog    | `FormErrorView`    |
| The page answers 403                     | `ForbiddenView`    |
| `notFound()` in a page, inside the shell | `NotFoundView`     |
| An unknown URL (`app/not-found.tsx`)     | `RootNotFoundView` |
| An error boundary inside the shell       | `ConsoleErrorView` |
| The root error boundary                  | `RootErrorView`    |

- `PageErrorView`, `ForbiddenView`, `NotFoundView`, `ConsoleErrorView`,
  `RootErrorView` and `RootNotFoundView` render the `h1` of the page. Do not add
  a second `h1`.
- `SectionErrorView` has an `h3`. Set `headingLevel={2}` when necessary.
- `PageErrorView` and `SectionErrorView` take `tail`: `CorrelationReference` or
  `SignInAgain`. `tone="empty"` is for a state that is not a fault.
- `FormErrorView` has `role="alert"`. With the presentation `relogin` it shows
  `SignInAgain` in place of the reference.
- The two root views have no `ZoneProvider` above them. Thus they use a plain
  `<a>`, and you give them `homeHref`.

### Why each app keeps adapters

This package does not import `@paigasus/sdk` or `@paigasus/console-core`, also
not as a type. Thus a view cannot read a `PaigasusError` or a request header.
Each app keeps short adapters that read them and give plain props to the view.
An adapter of a page error calls `forbidden()` and `notFound()` before it
renders `PageErrorView`. Thus the status stays 403 or 404. The words of the
errors stay in the app. `global-error.tsx` also stays in the app: it runs when
the root layout failed, and it must not depend on a shared package.

## The organization switcher and the Tools panel (SMA-1111)

`OrgSwitcherShell` is `AppShell` with one "Organization" switcher. It takes
`orgs` and `rememberedOrg` in place of `switchers` and `orgId`.

`ToolGrantPanel` shows and changes the tool grant of a team, a project or an API
key. The app gives the two actions and `renderError`. A server page cannot pass
a function to a client component, so each app keeps a client wrapper. The parent
gives the panel a `key` that is the subject, not the revision. `TOOLS_COPY`
holds the words of the panel. The confirm dialog names the object: it shows
`heading`, or `subjectName` when the page shows no panel heading.

## The toast (SMA-1111)

`AppShell` mounts `ToastProvider` from `@paigasus/ui`. A component below
`AppShell` can use `useToast()`. Do not mount a second provider.

## The selected organization (SMA-975)

`useOrgSelection` gives the organization to show in the header, and the console
entries that keep it. The `[org]` segment of the URL wins. A page with no such
segment uses the last organization that the user opened, from the cookie
`__Host-pgs_org`.

- The server layout reads the cookie: `parseOrgCookie((await
cookies()).get(ORG_COOKIE)?.value)`. Pass the result as `remembered`.
- Set `orgsPath` on each entry of `consoles`. An entry without it keeps its
  `href`.
- An organization that is not in `orgIds` is not selected and not remembered.
- The cookie is a preference. Do not use it for an authorization decision.

## The shell layout (SMA-783)

`AppShell` renders a header and, below it, the Primary nav as a left sidebar
beside `main`.

- **Header:** the sidebar toggle, the brand, the switchers, and the user menu.
- **Console switcher:** pass `consoles` (every console, the current one
  included) and the brand becomes a menu button that lists them. The Pegasus
  mark morphs into a grid glyph on hover and focus. A click opens the menu, and
  hover never does. With fewer than two consoles, the brand stays a plain link.
- **Sidebar:** the toggle ("Navigation", with `aria-expanded`) shows and hides
  it. The sidebar is open by default from 768px up and collapsed below. On a
  narrow screen it opens over `main`, and Escape or a followed link closes it.
  The choice lasts until the next full page load.
- **Scrolling:** `main#main` is the scroll container. The window does not
  scroll. `window.scrollTo`, a `scroll` listener on `window`, and `sticky`
  relative to the window have no effect. A pathname change resets `main` to the
  top. This also applies to `scroll={false}`. The reset does not happen when the
  URL hash names an element. Back and Forward restore the stored offset for each
  pathname plus query string until the next full page load. Back between two
  queries of the same pathname does not restore the offset. The stored offset is
  the last offset before the navigation. Focus moves to `main` only when no element has focus.
  After a page load, no element has focus. A scroll key then moves focus to
  `main`, and `main` scrolls. The scroll keys are Page Up, Page Down, Space,
  the up and down arrows, Home, and End. Tab is not changed.
- **Groups:** give a `NavEntry` a `group` to put it under that heading.
- **Switcher badge:** pass `initials` for a square badge of the current item's
  initials. The name then truncates, and hides below 768px. `icon` (for example
  `OrganizationIcon`) shows while nothing is selected.
- **User menu:** the trigger is an avatar with the user's initials. Its
  accessible name and tooltip are the full name.

The app's server layout calls `getPublicConfig()` from
`@paigasus/next-config/runtime` and passes `zone` and `zones` to `ZoneProvider`
as props. No other value crosses to the browser. `getPublicConfig()` returns a
plain object, so read the map with `Object.hasOwn`, never with
`zones[id] === undefined`.

There is no default zone map. `useZone()` with no `ZoneProvider` throws
`ZoneProviderMissingError`. A default map would make every cross-zone link look
same-zone.

`ZoneProvider` throws `ZoneConfigError` when the current zone is not in the map,
or when two zones have the same base path.

The app decides which shell to render. It calls `getSession()` in its server
layout. With a session it renders `AppShell` inside `SessionProvider`. With no
session it renders `PublicShell`.

## The href contract

Write every href as the ingress sees it: `/gateway/usage`,
`/iam/users?page=2#top`. The href must be a path that starts with exactly one
`/`. `resolveZone` throws `ZoneLinkError` for every other form: an absolute URL,
a protocol-relative URL, a backslash, a control character or whitespace, a
relative path, an empty string, and a path that URL normalisation changes (a dot
segment, or a character that the browser re-encodes). The error message never
contains the href, because an href can carry user data.

| Resolution                | `ZoneLink` renders                                                           |
| ------------------------- | ---------------------------------------------------------------------------- |
| no zone matches           | nothing, plus one development warning that names only the first path segment |
| same zone, under `/auth/` | a plain `<a>` with the full href                                             |
| same zone                 | `next/link` with the zone-relative remainder. Next adds the base path back.  |
| another zone              | a plain `<a>` with the full href: a hard navigation                          |

"No match renders nothing" is a normal case: an IAM-only deployment has no
gateway zone, and its gateway links must disappear. The development warning
shows the other cause, a zone-relative href such as `/users`.

### Inject `ZoneLink` into `@paigasus/ui`

```tsx
'use client';
import { ZoneLink } from '@paigasus/app-shell';
import { LinkProvider } from '@paigasus/ui';

<LinkProvider link={ZoneLink}>{children}</LinkProvider>;
```

Then every `@paigasus/ui` link is zone-safe too. The consequence: under this
injection, **every `@paigasus/ui` href must also be a full path**.

### The root-zone limit

When a zone is mounted at the origin root (base path `''`), every href resolves
to some zone. A bare `ZoneLink` then cannot detect an unconfigured zone:
`/billing/x` resolves to the root zone. `PrimaryNav` closes this for nav
entries, because each entry declares its `zone`. A bare `ZoneLink` in a
deployment with a root zone cannot.

## Auth links are never soft

Login and logout are route handlers, not pages. A `next/link` to them starts an
RSC fetch, and login rejects a request whose `Sec-Fetch-Mode` is not `navigate`.

- "Sign in" (`PublicShell`) is a plain `<a href="${basePath}/auth/login">`. It
  carries no `returnTo`: the middleware redirect adds one for a protected page.
- "Sign out" (`UserMenu`) submits a native `POST` form to
  `${basePath}/auth/logout`. The form sits outside the menu portal, so it stays
  mounted when a mouse click closes the menu.
- `ZoneLink` renders a plain `<a>` for any same-zone href under `/auth/`.

## Navigation and the three service states

The app resolves each entry's `ServiceState` on the server (for example with
`discovery.getServiceState('iam', token)`) and passes `navStateOf(state, need)`
as the entry's `state`. `navStateOf` applies `@paigasus/discovery`'s
`capabilityOutcome`, which is the one copy of `<Capability>`'s branch table.
`navStateOf` has no `'use client'` directive, so a server layout can call it.

For each entry, the first rule that applies decides. `PrimaryNav` and the
console switcher share the rules (`src/nav/rows.ts`), and only `PrimaryNav`
applies rule 2a:

1. The entry's `zone` is not in the zone map: nothing.
2. The entry's `href` does not resolve to its `zone`: `ZoneLinkError`.
   2a. The entry's `zone` is not the current zone: `ZoneLinkError`. The Primary
   nav lists the current console's pages only. Another console goes in
   `consoles`.
3. The state is `absent`: nothing.
4. `requires` is set and `can(session, requires)` is false: nothing. This is
   cosmetic only, and `can()` fails open when grants are not available.
5. The state is `degraded`: a disabled entry with a visible reason.
6. The state is `available`: a `ZoneLink`. Only the longest matching entry gets
   the active style. It gets `aria-current="page"` only when its path is the
   pathname. On a child page it keeps the style and has no `aria-current`.

The degraded entry has no `href` and no `<a>`. It is `role="link"`,
`aria-disabled="true"` and focusable. Its reason text is visible and is also its
accessible description.

## Styling: the `@source` obligation

The components use Tailwind utility classes on `@paigasus/ui`'s design tokens.
Tailwind's scan root is the app's own directory, so **every consuming app needs
its own `@source` line** that covers `ts/packages/paigasus-app-shell/src`. The
`@paigasus/ui` README states the same rule. Without the line, the classes
disappear only in a production build. SMA-511 adds the line to the console.

## Import specifiers

Every relative import in `src/` has no file extension. Turbopack in Next 16.3.4
does not map `./x.js` to `./x.ts`, and a consuming Next app compiles every file
here. `tests/structure/source-shape.test.ts` fails on a `.js` relative value
import.

## Tests

| Task       | What it runs                                                                                                                                                                                                                                                                                                                                                  |
| ---------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `test`     | vitest in jsdom: the resolver, every component, axe on every shell state, and a keyboard script for the switcher.                                                                                                                                                                                                                                             |
| `test-e2e` | Playwright in Chromium against a production build of the Next app in `tests/e2e/fixture/`. It proves that no RSC request leaves a page's own allowlist, that a raw `next/link` to another zone is seen (a negative control), that a same-zone click stays soft, that a degraded entry never navigates, and that sign-out posts once by mouse and by keyboard. |

## What the tests do not prove

- **A real second zone.** The browser tier proves that the IAM zone sends no RSC
  request outside its own targets. It does not run a second Next app. The failure
  that ADR-0017 describes needs two apps behind one ingress: that is SMA-513.
- **Colour contrast.** jsdom axe cannot compute it, and the fixture has no
  Tailwind build.
- **The Flight handoff in an app.** `getPublicConfig()`'s test proves that it
  returns a plain object. The fixture uses a literal map, so no test here sends
  the real map through React Flight. SMA-511's app does.
- **The app's composition.** No test proves that an app passes `navStateOf()`
  output and not a raw `ServiceState`. The type accepts only `NavEntryState`, but
  a wider object can still pass. SMA-511 owns the composition.
