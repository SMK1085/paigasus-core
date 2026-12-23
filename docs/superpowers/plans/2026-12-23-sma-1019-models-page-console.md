# Models page in the gateway console (PR 2) Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** An admin manages vendor keys, models and grants of an organization, a team or a project in the gateway console.

**Architecture:** One `models/` module under `app/(console)/` holds the loader, the commands, the actions and the blocks. Three thin pages (organization, team, project) use it with a `ModelScope`. A small tab module and a new team page give all three levels one structure. IAM decides each right; `mayI` only hides controls.

**Tech Stack:** Next 16 App Router, React 19, Connect clients through `@paigasus/console-core`, zod, vitest, Playwright.

**Spec:** `docs/superpowers/specs/2026-12-22-sma-1019-models-page-design.md` (§ 5, § 7)

**Depends on:** PR 1 (`docs/superpowers/plans/2026-12-23-sma-995-credential-test-backend.md`). Start from `main` after its merge, or stack on its branch.

## Global Constraints

- Branch `feature/sma-1019-models-page`. Each source file starts with `// SPDX-License-Identifier: Apache-2.0`.
- Read `ts/CLAUDE.md` first. After each TypeScript change, run `ts:fmt`, `ts:lint` and the app's `typecheck`; vitest does not type-check.
- Actions follow the current order: `iamClientsForAction()`, then zod over `formFields` names, then a pure command, then `revalidatePath(SETTINGS_PATH, 'layout')` if `refreshesAfterMutation`. No action calls `mayI`.
- Views are plain data, never proto messages. A 64-bit generation is a decimal string in a view.
- The clear key is never in an action result, a page, a log or a URL. The key field has `type="password"` and `autoComplete="off"`, and exists only after hydration.
- `logging.serverFunctions` is `false` in `apps/gateway-console/next.config.ts`.
- A missing price shows "no price", never `$0`. Prices are USD for 1M tokens.
- No default token limits, no default prices, no rename.
- Below, `GC` = `ts/apps/gateway-console`, `M` = `GC/app/(console)/models`, `CC` = `ts/packages/paigasus-console-core`.

## Review Focus

1. A double click on "Save" of a new key: one key, and no "name exists" error for the person's own save (Task 4).
2. Spaces or a line end around a pasted key: IAM refuses them. The action must trim the key before it sends it (Task 4).
3. A base URL that ends in `/v1`, which vendors print in their documents: the text must say to remove `/v1` (Task 4).
4. A price with a comma, for example `3,50`: the text at the field must ask for a point (Task 6).
5. A model name with `/`, `:` or `@`: edit, disable and delete must work, because names go in form fields and not in URLs (Task 6).

---

### Task 1: The client, the actions and the fakes in console-core

**Files:**
- Modify: `CC/src/iam-clients.ts`, `CC/src/authorize.ts`, `CC/testing/dev-world.ts`; `ts/packages/paigasus-sdk` IAM types entry if the enums are not exported
- Create: `CC/testing/model-world.ts`
- Test: `CC/tests/` beside the current client and authorize tests; `action-names.test.ts`

**Interfaces:**
- Produces: `IamClients['models']` (client of `ModelService`); `IAM_ACTIONS` with `'ReadModels'`, `'ManageModels'`, `'ManageModelGrants'`; guard-free exports of `ModelProvider` and `ModelState` from `@paigasus/sdk/iam/types`; and

```ts
export type ModelWorldSeed = { credentials?: SeedCredential[]; models?: SeedModel[]; grants?: SeedGrant[] };
/** Stateful ModelService handlers: a write is visible in each later read of the same world. */
export function modelWorldHandlers(seed?: ModelWorldSeed): FakeIamHandlers & { readonly secrets: ReadonlyMap<string, string> };
```

- [ ] **Step 1:** Write `model-world.test.ts`. A put is visible in the list. A put on an existing key name with a secret gives `model-field-invalid` with `field: secret`. A put with a changed base URL gives `model-base-url-invalid`. A second `PutModel` with the same name replaces it and gives `created: false`. A delete of a used key gives `model-credential-in-use` with `models`. A delete of a model removes its grants. `ListModelGrants` works for its three subjects and returns `models`.
- [ ] **Step 2:** Run the package tests. Expected: FAIL.
- [ ] **Step 3:** Implement. The rules of the fake are those of `rs/crates/services/paigasus-iam/src/application/models/`. Seed the dev world with one Anthropic key, one model and one grant, and add `iam.models` to its descriptor.
- [ ] **Step 4:** Run the tests of console-core and of the three consoles. The consoles' e2e worlds are held to `IAM_ACTIONS`: correct them. Expected: PASS. Commit: `feat(ts): add the model service to the console core`.

### Task 2: Tabs and the team page

**Files:**
- Create: `GC/lib/node-tabs.ts`, `GC/app/_components/node-tabs.tsx`, `GC/app/(console)/orgs/[org]/teams/[team]/page.tsx`, `.../teams/[team]/load.ts`
- Modify: `GC/lib/nav.ts`, `GC/app/(console)/orgs/[org]/page.tsx`, `.../projects/[project]/page.tsx`, `.../projects-block.tsx`, `GC/app/_components/your-projects.tsx`
- Test: `GC/tests/unit/node-tabs.test.tsx`, `nav.test.ts`, `your-projects` tests, `GC/tests/integration/team-page.test.ts`

**Interfaces:**
- Produces:

```ts
export type NodeRef =
  | { readonly kind: 'organization'; readonly orgId: string }
  | { readonly kind: 'team'; readonly orgId: string; readonly teamId: string }
  | { readonly kind: 'project'; readonly orgId: string; readonly projectId: string };
export type NodeTabId = 'overview' | 'models';
export function nodePath(node: NodeRef): string;                       // full path with /gateway
export function nodeTabs(node: NodeRef): readonly { id: NodeTabId; label: string; href: string }[];
export function NodeTabs(props: { node: NodeRef; current: NodeTabId }): ReactElement;
export type TeamHead = { kind: 'not-found' } | { kind: 'error'; error: PaigasusError }
  | { kind: 'ok'; orgId: string; teamId: string; teamPrn: string; team: { name: string; slug: string; lifecycle: NodeLifecycle }; organizationName: string | null };
export async function loadTeamHead(tenancy, org: string, team: string): Promise<TeamHead>;
```

`ManageTarget` gets `{ kind: 'team'; orgId: string; teamId: string }`.

- [ ] **Step 1:** Unit tests: the hrefs for the three kinds; `aria-current="page"` on the current tab only; the `nav` has the name "Sections"; `iamManageHref` for a team is `/iam/orgs/<o>/teams/<t>`; a denied team in "your projects" has no link.
- [ ] **Step 2:** Integration tests for `loadTeamHead` and the projects of the team: ok, `prn-mismatch` → not-found, denied → error, a failed `GetOrganization` → name `null`, 51 projects → 50 and "more".
- [ ] **Step 3:** Run them. Expected: FAIL. Implement. The team page has `SettingsHeader`, `NodeTabs`, and the projects as links. The project crumbs become Overview › organization › team › project. With no team id, the team part is absent.
- [ ] **Step 4:** Put `NodeTabs` on the organization and project pages. The Playground and Decision trace links do not change.
- [ ] **Step 5:** Run the tests of the app and `typecheck`. Expected: PASS. Commit: `feat(ts): add a team page and node tabs to the gateway console`.

### Task 3: The Models tab, read only

**Files:**
- Create: `M/view.ts`, `M/load.ts`, `M/copy.ts`, `M/block.tsx`, `GC/app/_components/model-sections.tsx`
- Create: `models/page.tsx` under each of `orgs/[org]`, `teams/[team]`, `projects/[project]`
- Modify: `GC/app/_components/gateway-state.ts` (`credentialTest: boolean`, only when available)
- Test: `GC/tests/unit/model-view.test.ts`, `model-sections.test.tsx`, `GC/tests/integration/models-load.test.ts`

**Interfaces:**
- Produces:

```ts
export type ModelScope = { readonly kind: NodeRef['kind']; readonly prn: string; readonly orgId: string; readonly writable: boolean };
export type Section<T> = { kind: 'ok'; rows: readonly T[] } | { kind: 'denied' } | { kind: 'error'; error: PaigasusError };
export type KeyRow = { id: string; name: string; provider: ProviderName; baseUrl: string | null; hint: string; active: boolean; generation: string; usedBy: readonly string[] };
export type ModelRowView = { id: string; name: string; provider: ProviderName | null; vendorModel: string; keyId: string; keyName: string | null; active: boolean;
  notUsable: string | null; maxOutputTokens: number; contextWindowTokens: number; prices: PricesView; grantCount: number | null };
export type GrantedRow = { modelId: string; name: string; provider: ProviderName | null; ownerLabel: string; notUsable: string | null };
export type AvailableRow = { name: string; provider: ProviderName; ownerLabel: string; maxOutputTokens: number; contextWindowTokens: number };
export type ModelsView = { kind: 'off' } | { kind: 'degraded' } | { kind: 'denied' }
  | { kind: 'ok'; canManage: boolean; canGrant: boolean; testable: boolean; keys: Section<KeyRow> | null; models: Section<ModelRowView>; granted: Section<GrantedRow> | null; available: Section<AvailableRow> };
export async function loadModels(deps: ModelsDeps, scope: ModelScope): Promise<ModelsView>;
```

- Rules: `keys` is `null` when the person cannot manage models, and the loader then does not call `ListModelCredentials`. `granted` is `null` for an organization. `canGrant` is false for a project. `canManage` and `canGrant` are false when `writable` is false. All sections denied → `{ kind: 'denied' }`.

- [ ] **Step 1:** Unit tests for the pure functions in `view.ts`:
  - `priceText`: `undefined` → `no price`; `'3'` → `$3`; `'0'` → `$0`.
  - `notUsableReason(granted, available)`, first match: `The model is disabled.` / `The key of this model is disabled.` / `Another model with this name takes its place here.` (the same name is available from another owner) / `Not usable now.`
  - An own active model that is not available: with keys, `The key "<name>" is disabled.`; with no keys, `Not usable now.`
- [ ] **Step 2:** Integration tests: each level makes exactly the calls of spec § 5.2; a member without `ManageModels` causes no key call; one failed section leaves the others; an IAM without `iam.models` → `off` and no `ModelService` call; a degraded IAM → `degraded`; an old IAM with no `models` list → the row shows the model id.
- [ ] **Step 3:** Run them. Expected: FAIL. Implement the loader and the blocks.
- [ ] **Step 4:** Fixed copy:
  - Off: `Models are not enabled on this IAM. IAM has no gateway public key. An operator must set it. See section 3.1 of the model credentials runbook.`
  - Archived: `This <kind> is archived, or a level above it is. IAM refuses changes to its models.`
  - Below the available models: `Agents can use only Anthropic models today.`
- [ ] **Step 5:** Run the tests and `typecheck`. Expected: PASS. Commit: `feat(ts): show the models, keys and grants of a level in the gateway console`.

### Task 4: Write vendor keys

**Files:**
- Create: `M/actions.ts`, `M/key-commands.ts`, `GC/app/_components/key-form.tsx`, `GC/app/_components/key-panel.tsx`, `GC/tests/unit/next-config.test.ts`
- Modify: `GC/next.config.ts`, `GC/app/_components/error-copy.ts`, `GC/tests/unit/actions-structure.test.ts`, `error-copy.test.ts`
- Test: `GC/tests/integration/key-commands.test.ts`, `GC/tests/unit/key-panel.test.tsx`

**Interfaces:**
- Produces:

```ts
export type KeySaved = { readonly ok: true; readonly keyId: string; readonly active: boolean };
export type KeySaveState = null | KeySaved | { readonly ok: false; readonly error: PaigasusError };
export async function addKeyAction(previous: KeySaveState, form: FormData): Promise<KeySaveState>;       // scopePrn, name, provider, baseUrl, secret
export async function replaceKeyAction(previous: KeySaveState, form: FormData): Promise<KeySaveState>;   // scopePrn, name, provider, baseUrl, secret
export async function setKeyStateAction(previous: ActionState, form: FormData): Promise<ActionState>;    // scopePrn, keyId, state
export async function deleteKeyAction(previous: ActionState, form: FormData): Promise<ActionState>;      // scopePrn, name
```

- [ ] **Step 1:** Command tests with `modelWorldHandlers`:
  - `add` reads the list first. `Anthropic-Main` against `anthropic-main` is refused with `MODEL_DUPLICATE_NAME` and no write. A race that gives `field: secret` maps to the same reason.
  - `add` trims the secret. An empty base URL field is sent as absent.
  - `replace` sends `clearBaseUrl: true` when the field is empty and the stored key has a URL. It sends the provider only when it changed.
  - `setState` sends the id, the name, the provider and the base URL from the stored record. If IAM answers `MODEL_BASE_URL_INVALID`, it reads and writes one more time, and not a third time.
  - No result and no captured log holds the secret `sk-LEAKMARK-123456`, on success and on each error.
- [ ] **Step 2:** Panel tests: no key field in the server HTML; `type="password"`; the field is empty after an error and the other fields keep their values; a second submit during a save does nothing; `openai_compatible` makes the base URL required; delete shows the model names of `MODEL_CREDENTIAL_IN_USE`.
- [ ] **Step 3:** `next-config.test.ts` expects `config.logging` to equal `{ serverFunctions: false }`.
- [ ] **Step 4:** Run them. Expected: FAIL. Implement. A field error uses `error.metadata['field']`. Add the four actions to the `EXPECTED` list.
- [ ] **Step 5:** Add the copy for the 13 IAM codes:

| Reason | Text |
|---|---|
| `MODEL_NAME_INVALID` | This name is not permitted. Use letters, digits, "-" and "_". A model name can also have ".", ":", "/" and "@". |
| `MODEL_LIMIT_EXCEEDED` | This level already has the maximum number of models. |
| `MODEL_CREDENTIAL_LIMIT_EXCEEDED` | This level already has the maximum number of keys. |
| `MODEL_DUPLICATE_NAME` | This name already exists here. |
| `MODEL_CREDENTIAL_IN_USE` | Models still use this key. Change or delete them first. |
| `MODEL_CREDENTIAL_NOT_FOUND` | This key does not exist any more. |
| `MODEL_BASE_URL_INVALID` | This address is not valid. Enter it without "/v1" at the end, without a query and without a user name. |
| `MODEL_CREDENTIAL_SOURCE_UNSUPPORTED` | This kind of key is not supported. |
| `MODEL_SECRET_TOO_LARGE` | This key is too long. |
| `MODEL_GRANT_INVALID` | This model cannot be granted to that team or project. |
| `MODEL_GRANT_LIMIT_EXCEEDED` | This organization already has the maximum number of grants. |
| `MODEL_CREDENTIAL_SCOPE_MISMATCH` | This key belongs to another level. Select a key of this level. |
| `MODEL_FIELD_INVALID` | This value is not valid. |

  Test: each of these 13 reasons has a `FORM_REASON_COPY` entry, from a literal list in the test.
- [ ] **Step 6:** Run the tests and `typecheck`. Expected: PASS. Commit: `feat(ts): manage vendor keys in the gateway console`.

### Task 5: Test a key

**Files:**
- Create: `GC/lib/credential-test-client.ts`, `M/key-test.ts`
- Modify: `M/actions.ts`, `GC/app/_components/key-panel.tsx`, `actions-structure.test.ts`
- Test: `GC/tests/integration/credential-test.test.ts`, `GC/tests/unit/key-panel.test.tsx`

**Interfaces:**
- Produces:

```ts
export type KeyTestOutcome = 'accepted' | 'answered' | 'rejected' | 'restricted' | 'rate_limited' | 'unverified' | 'vendor_error' | 'unreachable' | 'address_refused' | 'provider_off' | 'key_unreadable';
export type KeyTestState = null | { readonly ok: true; readonly outcome: KeyTestOutcome | 'unknown' } | { readonly ok: false; readonly error: PaigasusError };
export async function testKeyAction(input: { readonly scopePrn: string; readonly keyId: string }): Promise<KeyTestState>;
export const KEY_TEST_COPY: Record<KeyTestOutcome | 'unknown', string>;
export function keyTestErrorMessage(error: PaigasusError): string;
```

- [ ] **Step 1:** Client tests with an injected `fetch`: `POST`, the path `/v1/model-credentials/test`, the user's Bearer token, the exact body, `redirect: 'error'`, a 25 s limit. An outcome that the console does not know → `unknown`. A Paigasus error envelope → its reason. A body that is not JSON → `generic`. No gateway in the configuration → `degraded`, with no fetch. An ended session → `relogin`.
- [ ] **Step 2:** Panel tests: a successful add or replace shows `Saved.` and calls the test one time with the returned id; no call for a disabled key or when `testable` is false; "Test" is absent for a disabled key, which shows `A disabled key cannot be tested.`; a failed test keeps `Saved.`.
- [ ] **Step 3:** Run them. Expected: FAIL. Implement with this copy:

| Outcome | Text |
|---|---|
| `accepted` | The vendor accepted the key. |
| `answered` | The server answered. It may not check the key for this test. |
| `rejected` | The vendor rejected the key. Check that you copied all of it. |
| `restricted` | The vendor knows the key but refused this test. The key may have too few rights. |
| `rate_limited` | The vendor has too many requests for this key now. Try again later. |
| `unverified` | The key is saved, but this server did not give a usable answer to the test. The key is not checked. |
| `vendor_error` | The vendor has a problem now. Try again later. |
| `unreachable` | No answer from the server, or the gateway does not permit its address. Check the base URL. |
| `address_refused` | The gateway does not permit this address. Use https and a public address, or ask an operator to permit it. |
| `provider_off` | This provider is not enabled in the gateway. Ask an operator. |
| `key_unreadable` | The gateway cannot open this key. Replace the key. If that does not help, ask an operator. |
| `unknown` | The test gave a result that this console does not know. |

  `keyTestErrorMessage` has a text with gateway words for `MODEL_CREDENTIAL_TEST_NOT_FOUND`, `MODEL_CREDENTIAL_TEST_CALLER_UNSUPPORTED`, `MODEL_CREDENTIAL_DISABLED`, `MODEL_REGISTRY_UNAVAILABLE`, `RATE_LIMITED`, `INSUFFICIENT_PERMISSIONS` and `IAM_UNAVAILABLE`. A literal list in a test holds it. Every other error: `The test did not run. Try again.`
- [ ] **Step 4:** Run the tests and `typecheck`. Expected: PASS. Commit: `feat(ts): test a vendor key from the gateway console`.

### Task 6: Write models

**Files:**
- Create: `M/model-commands.ts`, `GC/app/_components/model-form.tsx`, `GC/app/_components/model-panel.tsx`
- Modify: `M/actions.ts`, `actions-structure.test.ts`
- Test: `GC/tests/integration/model-commands.test.ts`, `GC/tests/unit/model-panel.test.tsx`

**Interfaces:**
- Produces:

```ts
export type ModelSaveState = null | { readonly ok: true; readonly replacedExisting: boolean } | { readonly ok: false; readonly error: PaigasusError };
export async function addModelAction(previous: ModelSaveState, form: FormData): Promise<ModelSaveState>;
export async function editModelAction(previous: ModelSaveState, form: FormData): Promise<ModelSaveState>;
// both: scopePrn, name, credentialId, vendorModel, maxOutputTokens, contextWindowTokens, priceInput, priceOutput, priceCacheRead, priceCacheWrite
export async function setModelStateAction(previous: ActionState, form: FormData): Promise<ActionState>;  // scopePrn, name, state
export async function deleteModelAction(previous: ActionState, form: FormData): Promise<ActionState>;    // scopePrn, name
```

- [ ] **Step 1:** Command tests: `add` refuses an existing name (case-sensitive) with `MODEL_DUPLICATE_NAME` and no write; `created: false` after `add` gives `replacedExisting: true`; `edit` of a disabled model keeps it disabled, and `edit` of a name that is gone gives not-found with no write; `setState` sends all fields and prices of the stored model; an empty price is absent; the name `org/model:v1@beta` works in each command.
- [ ] **Step 2:** Panel tests: with no key, the text `Add a key first.` and no form; `3,50` → `Use a point, for example 3.50.` at that field, with no action call; the name is read-only in edit; delete says `This also removes <n> grants.`, and says `This also removes its grants.` when the count is not known; `replacedExisting` shows `A model with this name already existed. Your values replaced it.`
- [ ] **Step 3:** Run them. Expected: FAIL. Implement. Commit after PASS: `feat(ts): manage models in the gateway console`.

### Task 7: Grants

**Files:**
- Create: `M/grant-commands.ts`, `M/grantees.ts`, `GC/app/_components/grant-panel.tsx`
- Modify: `M/actions.ts`, `GC/app/_components/model-panel.tsx`, `actions-structure.test.ts`
- Test: `GC/tests/integration/grants.test.ts`, `GC/tests/unit/grant-panel.test.tsx`

**Interfaces:**
- Produces:

```ts
export type GranteeChoice = { readonly prn: string; readonly kind: 'team' | 'project'; readonly label: string };
export type GrantPanelData = { readonly ok: true; readonly granted: readonly GranteeChoice[]; readonly choices: readonly GranteeChoice[]; readonly complete: boolean } | { readonly ok: false; readonly error: PaigasusError };
export async function loadGrantPanelAction(input: { readonly scopePrn: string; readonly modelId: string }): Promise<GrantPanelData>;
export async function putGrantAction(previous: ActionState, form: FormData): Promise<ActionState>;       // modelId, granteePrn
export async function deleteGrantAction(previous: ActionState, form: FormData): Promise<ActionState>;    // modelId, granteePrn
export async function loadGrantees(tenancy, scope: { kind: 'organization' | 'team'; prn: string }): Promise<IamResult<{ choices: GranteeChoice[]; complete: boolean }>>;
```

- [ ] **Step 1:** Tests for `loadGrantees`: an organization gives its teams and their projects, a team only its projects; archived nodes are absent; it stops at 500 nodes or 100 calls with `complete: false`; at most 8 calls run at the same time (`lib/concurrency.ts`).
- [ ] **Step 2:** Panel tests: nothing loads before the panel opens; a granted node is not a choice; a grantee with no name shows its PRN and has "Revoke"; the panel reloads after a write; an incomplete list shows `The list is not complete. You can enter a PRN.` with a PRN field; the text `A grant to a team does not include the projects of that team.` is visible.
- [ ] **Step 3:** Run them. Expected: FAIL. Implement. Commit after PASS: `feat(ts): grant models to teams and projects in the gateway console`.

### Task 8: End to end, the leak test and the documents

**Files:**
- Modify: `GC/tests/e2e/support/world.ts`, `model-routes.ts`, `mock-openai.ts`, `harness.ts`
- Create: `GC/tests/e2e/models.spec.ts`
- Modify: `docs/ops/RUNBOOK-model-credentials.md`, `GC/README.md` if it lists the pages

- [ ] **Step 1:** Support: the worlds use `modelWorldHandlers`. `getModelRoutes` reads that world and seals the typed key with the gateway's public key. The AAD helper supports the three levels, checked against the byte layout in `rs/crates/libs/paigasus-model-seal/src/aad.rs`, with one test for each level. The mock answers `GET /v1/models` with 200 for the correct key, with 401 for another key, and with 404 for another path or method. The current chat specs stay green.
- [ ] **Step 2:** Specs:
  - `an admin adds a key, a model and a grant`: add a key → `The server answered.`; add a model; grant it to the team; the team's Models tab shows it under "Granted to this team" and under the available models.
  - `a wrong key shows the vendor's refusal, and the key stays saved`.
  - `the key never comes back`: scan each response body and URL with `response-scan.ts`, and the server output, for the typed key.
  - `a member sees the models, and no keys and no controls`.
  - `an IAM without models explains it`.
  - `a team URL with another organization is not found`.
- [ ] **Step 3:** Run the gateway console's `test-e2e` task (it needs Docker). Expected: PASS, with no skipped spec.
- [ ] **Step 4:** Add "Use the gateway console" to the runbook: the pages, the rights for each role, the key test, and what stays an operator task.
- [ ] **Step 5:** Open the page in a real browser against the dev world, at the three levels. Check the keyboard order, the focus after a save, and a narrow window.
- [ ] **Step 6:** Run the `moon ci` command from the root `CLAUDE.md`. Commit: `test(ts): cover the models page end to end` and `docs(repo): describe the models page`.
