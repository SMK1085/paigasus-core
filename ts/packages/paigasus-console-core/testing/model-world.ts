// SPDX-License-Identifier: Apache-2.0
//
// A STATEFUL `ModelService` of IAM (SMA-1019): vendor keys, models and model grants, in memory. A
// write is visible in each later read of the same world. The app tests, the e2e worlds and the dev
// world share it, so they cannot drift apart.
//
// THE RULES ARE THOSE OF IAM. A fake that accepts more than IAM hides defects in each test. Sources,
// all in rs/crates/:
//   - services/paigasus-iam/src/adapters/grpc/models.rs: the checks of the wire values;
//   - services/paigasus-iam/src/application/models/{credentials,models,grants,routes}.rs;
//   - libs/paigasus-iam-core/src/model_registry/{api_support,validate,resolve}.rs;
//   - services/paigasus-iam/src/application/error.rs: the codes, reasons, messages and metadata.
//
// ARCHIVED SCOPES. IAM's policy `forbid-archived-writes` (libs/paigasus-iam-core/src/authz/roles.rs)
// refuses a write on a node that is archived, or that is below an archived node. So put, replace and
// delete of a key, put and delete of a model, and put and delete of a grant answer `forbidden`. A grant
// call checks the owner of the model, not the grantee. A read is permitted. The seed is not checked.
//
// WHERE IT DIFFERS FROM IAM:
//   - Access: apart from the archived rule, each caller has each permission. To deny one method,
//     replace it: `{ ...world, 'models.putModel': () => { throw denial(); } }`.
//   - It knows no API key, so `ListAvailableModels` is that of an OIDC caller.
//   - It does not report `capability-disabled`.
//   - It does not seal a key, so it does not serve `GetScopeModelRoutes`, `GetRouteCredential` or `GetModelRoutes`.
//   - It has no list of permitted secret source kinds: a clear value is always permitted.
//   - It writes no audit entry and no event.
//   - It accepts a PRN only in the canonical lower-case form.
//   - It accepts a UUID only in the hyphenated form. IAM also accepts the simple, braced and URN forms.
//   - It holds no tenancy. A team or project exists only when `nodes` gives it.
//   - Each organization exists, unless `nodes.organizations` gives the list.
//   - It makes UUIDv4 ids. IAM makes UUIDv7 ids.
//   - It sorts names in byte order. IAM's `ORDER BY name` uses the collation of the database.
//   - It lists grants in the order of their creation. IAM sorts by creation time, then by id.
//   - It accepts a seed secret that the caller did not give: it then stores a placeholder.
//
// It imports NO `server-only` module, for the reason fake-agents.ts gives.
import { randomUUID } from 'node:crypto';
import { Code, type ConnectError } from '@connectrpc/connect';
import { ModelApiSupport, ModelProvider, ModelState } from '@paigasus/sdk/iam/types';
import { iamError, type FakeIamHandlers } from './fake-iam';

export type SeedCredential = {
  readonly id: string;
  readonly scopePrn: string;
  readonly name: string;
  readonly provider: ModelProvider;
  readonly baseUrl?: string;
  /** The default is ACTIVE. */
  readonly state?: ModelState;
  /** The clear key. The default is a placeholder. */
  readonly secret?: string;
};

export type SeedModel = {
  readonly id: string;
  readonly scopePrn: string;
  readonly name: string;
  readonly credentialId: string;
  readonly vendorModel: string;
  /** The default is ACTIVE. */
  readonly state?: ModelState;
  readonly maxOutputTokens?: number;
  readonly contextWindowTokens?: number;
  readonly prices?: Prices;
  /** The stored value. When it is absent, the model stores no value. */
  readonly apiSupport?: ModelApiSupport;
  /** The stored value. The default is false. */
  readonly askStreamUsage?: boolean;
};

export type SeedGrant = { readonly modelId: string; readonly granteePrn: string };

type Node = { readonly prn: string; readonly archived?: boolean };

export type ModelWorldNodes = {
  /** When this list is absent, each organization exists. */
  readonly organizations?: readonly Node[];
  readonly teams?: readonly Node[];
  readonly projects?: readonly (Node & { readonly teamPrn: string })[];
};

export type ModelWorldSeed = {
  readonly credentials?: readonly SeedCredential[];
  readonly models?: readonly SeedModel[];
  readonly grants?: readonly SeedGrant[];
  /** The tenancy nodes. A function is read at each call, so it can show a node that a test made later. */
  readonly nodes?: ModelWorldNodes | (() => ModelWorldNodes);
  /** `models.max_model_credentials`, `max_models` and `max_model_grants`. The defaults are those of IAM. */
  readonly limits?: { readonly credentials?: number; readonly models?: number; readonly grants?: number };
};

type Prices = { readonly input?: string | undefined; readonly output?: string | undefined; readonly cacheRead?: string | undefined; readonly cacheWrite?: string | undefined };
type Timestamp = { seconds: bigint; nanos: number };
type ScopeKind = 'organization' | 'team' | 'project';
type Scope = { prn: string; kind: ScopeKind; orgId: string; id: string };

type Credential = {
  id: string;
  scope: Scope;
  name: string;
  provider: ModelProvider;
  baseUrl: string | undefined;
  state: ModelState;
  secretHint: string;
  generation: bigint;
  createdAt: Timestamp;
  updatedAt: Timestamp;
};

type Model = {
  id: string;
  scope: Scope;
  name: string;
  credentialId: string;
  vendorModel: string;
  state: ModelState;
  maxOutputTokens: number;
  contextWindowTokens: number;
  prices: Prices;
  /** The STORED value. A read gives the value that applies (`effectiveApiSupport`). */
  apiSupport: ModelApiSupport | undefined;
  /** The STORED value. A read gives false for a model of an Anthropic key. */
  askStreamUsage: boolean;
  createdAt: Timestamp;
  updatedAt: Timestamp;
};

type Grant = { modelId: string; grantee: Scope; createdAt: Timestamp };

type Secret = { readonly source?: { readonly case?: string | undefined; readonly value?: string | undefined } | undefined } | undefined;

const MAX_SECRET_BYTES = 8192;
const UUID = '[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}';
const ORGANIZATION_PRN = new RegExp(`^prn:pgs:iam:::organization/(${UUID})$`);
const CHILD_PRN = new RegExp(`^prn:pgs:iam::(${UUID}):(team|project)/(${UUID})$`);
const ANY_PRN = /^prn:[a-z0-9-]+:[a-z0-9-]+:[a-z0-9-]*:[0-9a-f-]*:[a-z0-9-]+\/\S+$/;

// ---- The errors of IAM (application/error.rs) ----

const invalid = (reason: string, message: string, metadata: Record<string, string> = {}): ConnectError => iamError(Code.InvalidArgument, reason, message, undefined, metadata);
const precondition = (reason: string, message: string, metadata: Record<string, string> = {}): ConnectError => iamError(Code.FailedPrecondition, reason, message, undefined, metadata);
const notFound = (): ConnectError => iamError(Code.NotFound, 'not-found', 'resource not found');
const forbidden = (): ConnectError => iamError(Code.PermissionDenied, 'forbidden', 'access denied');
const missing = (field: string): ConnectError => invalid('missing-required-field', `${field} is required`, { field });
const badField = (field: string): ConnectError => invalid('model-field-invalid', `the field ${field} is not valid`, { field });
const badName = (): ConnectError => invalid('model-name-invalid', 'the name breaks the name rules or is reserved', { field: 'name' });
const badBaseUrl = (why: string): ConnectError => invalid('model-base-url-invalid', `the base URL of the vendor key is not valid: ${why}`, { field: 'base_url' });
const badGrant = (): ConnectError => invalid('model-grant-invalid', 'the grantee is not valid for this model');
const badPrn = (): ConnectError => invalid('invalid-prn', 'invalid resource prn');
const credentialNotFound = (): ConnectError => iamError(Code.NotFound, 'model-credential-not-found', 'the vendor key does not exist in the owner scope');

// ---- The rules of the values (model_registry/validate.rs, application/models/credentials.rs) ----

/** A credential name compares without case. It returns the lower-case key. */
function credentialNameKey(name: string): string {
  if (!/^[A-Za-z0-9_-]{1,64}$/.test(name)) throw badName();
  return name.toLowerCase();
}

/** A model name compares WITH case. `scripted` is reserved. */
function checkModelName(name: string): void {
  if (!/^[A-Za-z0-9][A-Za-z0-9._:/@-]{0,127}$/.test(name) || name === 'scripted') throw badName();
}

/** The URL rule of the MCP servers, and no `/v1` at the end of the path. It returns the stored form. */
function storedBaseUrl(raw: string): string {
  const tooLong = 'the URL is longer than 2048 bytes';
  if (Buffer.byteLength(raw) > 2048) throw badBaseUrl(tooLong);
  if (/[\p{White_Space}\p{Cc}]/u.test(raw)) throw badBaseUrl('the URL holds a space or a control character');
  if (raw.includes('?')) throw badBaseUrl('the URL has a query');
  if (raw.includes('#')) throw badBaseUrl('the URL has a fragment');
  let url: URL;
  try {
    url = new URL(raw);
  } catch {
    throw badBaseUrl('the URL does not parse');
  }
  if (url.protocol !== 'https:' && url.protocol !== 'http:') throw badBaseUrl('the scheme must be https or http');
  const authority = raw.includes('://') ? (raw.slice(raw.indexOf('://') + 3).split('/')[0] ?? '') : '';
  if (authority === '' || url.hostname === '') throw badBaseUrl('the URL has no host');
  if (url.username !== '' || url.password !== '' || authority.includes('@')) throw badBaseUrl('the URL has user info');
  if (Buffer.byteLength(url.href) > 2048) throw badBaseUrl(tooLong);
  if (url.pathname.replace(/\/+$/, '').endsWith('/v1')) throw badBaseUrl('remove /v1 from the base_url: the gateway adds it');
  return url.href;
}

function checkBaseUrlFor(provider: ModelProvider, baseUrl: string | undefined): void {
  if (provider === ModelProvider.OPENAI_COMPATIBLE && baseUrl === undefined) throw badBaseUrl('openai_compatible needs a base_url');
}

/** The clear key of a request. */
function checkSecret(secret: NonNullable<Secret>): string {
  const value = secret.source?.case === 'value' ? secret.source.value : undefined;
  if (value === undefined) throw invalid('model-credential-source-unsupported', 'the secret source of the vendor key is not supported', { field: 'secret' });
  if (Buffer.byteLength(value) > MAX_SECRET_BYTES) throw invalid('model-secret-too-large', 'the secret is longer than 8192 bytes', { field: 'secret' });
  if (value === '' || /^\p{White_Space}|\p{White_Space}$|\p{Cc}/u.test(value)) throw badField('secret');
  return value;
}

/** The last four characters, or `''` for a secret with fewer than 8 characters. */
function hintOf(secret: string): string {
  const chars = [...secret];
  return chars.length >= 8 ? chars.slice(-4).join('') : '';
}

function canonicalPrice(raw: string | undefined, field: string): string | undefined {
  if (raw === undefined) return undefined;
  if (!/^(0|[1-9][0-9]{0,8})(\.[0-9]{1,6})?$/.test(raw)) throw badField(field);
  return raw.includes('.') ? raw.replace(/0+$/, '').replace(/\.$/, '') : raw;
}

// The wire value is a number. It can be a number that the enum does not have.
const PROVIDERS: readonly number[] = [ModelProvider.ANTHROPIC, ModelProvider.OPENAI, ModelProvider.OPENAI_COMPATIBLE];
const STATES: readonly number[] = [ModelState.ACTIVE, ModelState.DISABLED];
const API_SUPPORTS: readonly number[] = [ModelApiSupport.UNSPECIFIED, ModelApiSupport.CHAT_COMPLETIONS, ModelApiSupport.RESPONSES, ModelApiSupport.BOTH];

function providerOf(raw: number): ModelProvider {
  if (!PROVIDERS.includes(raw)) throw missing('provider');
  return raw;
}

function stateOf(raw: number): ModelState {
  if (!STATES.includes(raw)) throw missing('state');
  return raw;
}

/** `effective_api_support`: the value that a read gives. An Anthropic model has none. */
function effectiveApiSupport(provider: ModelProvider, stored: ModelApiSupport | undefined): ModelApiSupport {
  if (provider === ModelProvider.ANTHROPIC) return ModelApiSupport.UNSPECIFIED;
  return stored ?? ModelApiSupport.BOTH;
}

function uuidOf(text: string, field: string): string {
  if (text === '') throw missing(field);
  if (!new RegExp(`^${UUID}$`, 'i').test(text)) throw invalid('invalid-uuid', `${field} must be a uuid`, { field });
  return text.toLowerCase();
}

/** The tenancy node that a PRN text names, or null for a PRN of another resource. */
function parseScope(text: string, field: string): Scope | null {
  if (text === '') throw missing(field);
  const organization = ORGANIZATION_PRN.exec(text);
  if (organization !== null) return { prn: text, kind: 'organization', orgId: organization[1]!, id: organization[1]! };
  const child = CHILD_PRN.exec(text);
  if (child !== null) return { prn: text, kind: child[2] as ScopeKind, orgId: child[1]!, id: child[3]! };
  if (!ANY_PRN.test(text)) throw badPrn();
  return null;
}

const resourceId = (prn: string): string => prn.slice(prn.lastIndexOf('/') + 1);
const sameScope = (a: Scope, b: Scope): boolean => a.kind === b.kind && a.id === b.id;
const byteOrder = (a: string, b: string): number => Buffer.compare(Buffer.from(a), Buffer.from(b));

function now(): Timestamp {
  const millis = Date.now();
  return { seconds: BigInt(Math.floor(millis / 1000)), nanos: (millis % 1000) * 1_000_000 };
}

/** Stateful ModelService handlers: a write is visible in each later read of the same world. */
export function modelWorldHandlers(seed: ModelWorldSeed = {}): FakeIamHandlers & { readonly secrets: ReadonlyMap<string, string> } {
  const credentials = new Map<string, Credential>();
  const models = new Map<string, Model>();
  // In the order of their creation, as IAM lists them.
  let grants: Grant[] = [];
  const secrets = new Map<string, string>();
  const limits = { credentials: 50, models: 200, grants: 1000, ...seed.limits };
  const nodes = (): ModelWorldNodes => (typeof seed.nodes === 'function' ? seed.nodes() : (seed.nodes ?? {}));

  const childrenOf = (kind: 'team' | 'project'): readonly Node[] => (kind === 'team' ? nodes().teams : nodes().projects) ?? [];

  /** The team of a stored project. */
  const teamOfProject = (projectId: string): string | undefined => {
    const project = (nodes().projects ?? []).find((node) => resourceId(node.prn) === projectId);
    return project === undefined ? undefined : resourceId(project.teamPrn);
  };

  const archived = (scope: Scope): boolean => {
    const { organizations, teams, projects } = nodes();
    if (organizations?.some((node) => resourceId(node.prn) === scope.orgId && node.archived === true) === true) return true;
    const teamArchived = (id: string | undefined): boolean => (teams ?? []).some((node) => resourceId(node.prn) === id && node.archived === true);
    if (scope.kind === 'team') return teamArchived(scope.id);
    if (scope.kind !== 'project') return false;
    return (projects ?? []).some((node) => resourceId(node.prn) === scope.id && node.archived === true) || teamArchived(teamOfProject(scope.id));
  };

  // The seed is not a request, so no access rule applies to it.
  let seeding = true;

  /** IAM's `forbid-archived-writes`: no write on a node with an archived effective status. */
  const authorizeWrite = (scope: Scope): void => {
    if (!seeding && archived(scope)) throw forbidden();
  };

  /** `owner_of` (application/models/mod.rs): the stored node of a scope PRN. A write also authorizes it. */
  const ownerScope = (text: string, field: string, access: 'read' | 'write' = 'read'): Scope => {
    const scope = parseScope(text, field);
    if (scope === null) throw badPrn();
    if (scope.kind === 'organization') {
      const known = nodes().organizations;
      if (known !== undefined && !known.some((node) => node.prn === scope.prn)) throw notFound();
      if (access === 'write') authorizeWrite(scope);
      return scope;
    }
    const stored = childrenOf(scope.kind).find((node) => resourceId(node.prn) === scope.id);
    if (stored === undefined) throw notFound();
    // IAM authorizes at the stored PRN before it compares the two PRNs.
    if (access === 'write') authorizeWrite(parseScope(stored.prn, field)!);
    if (stored.prn !== scope.prn) throw invalid('prn-mismatch', 'prn does not match stored resource');
    return scope;
  };

  const credentialsOf = (scope: Scope): Credential[] => [...credentials.values()].filter((c) => sameScope(c.scope, scope)).sort((a, b) => byteOrder(a.name.toLowerCase(), b.name.toLowerCase()));
  const modelsOf = (scope: Scope): Model[] => [...models.values()].filter((m) => sameScope(m.scope, scope)).sort((a, b) => byteOrder(a.name, b.name));

  const credentialView = (c: Credential) => ({
    id: c.id,
    scopePrn: c.scope.prn,
    name: c.name,
    provider: c.provider,
    ...(c.baseUrl !== undefined && { baseUrl: c.baseUrl }),
    state: c.state,
    sourceKind: 1,
    secretHint: c.secretHint,
    generation: c.generation,
    createdAt: c.createdAt,
    updatedAt: c.updatedAt,
  });

  // A model cannot exist without its key: the delete of a used key is refused.
  const apiSupportOf = (m: Model): ModelApiSupport => effectiveApiSupport(credentials.get(m.credentialId)!.provider, m.apiSupport);

  const asksForUsage = (m: Model): boolean => credentials.get(m.credentialId)!.provider !== ModelProvider.ANTHROPIC && m.askStreamUsage;

  const modelView = (m: Model) => ({
    id: m.id,
    scopePrn: m.scope.prn,
    name: m.name,
    credentialId: m.credentialId,
    vendorModel: m.vendorModel,
    state: m.state,
    maxOutputTokens: m.maxOutputTokens,
    contextWindowTokens: m.contextWindowTokens,
    prices: { ...m.prices },
    apiSupport: apiSupportOf(m),
    askStreamUsage: asksForUsage(m),
    createdAt: m.createdAt,
    updatedAt: m.updatedAt,
  });

  const grantView = (g: Grant) => ({ modelId: g.modelId, granteePrn: g.grantee.prn, createdAt: g.createdAt });

  type CredentialWrite = { scopePrn: string; id?: string | undefined; name: string; provider: number; baseUrl?: string | undefined; state: number; secret?: Secret };

  /** `put_credential`. `newId` is the id of a credential that the call makes. */
  const putCredential = (req: CredentialWrite, newId: () => string): { credential: Credential; created: boolean } => {
    // The wire values first (adapters/grpc/models.rs), then the service.
    if (req.scopePrn === '') throw missing('scope_prn');
    parseScope(req.scopePrn, 'scope_prn');
    const id = req.id === undefined ? undefined : uuidOf(req.id, 'id');
    const provider = providerOf(req.provider);
    const state = stateOf(req.state);
    const scope = ownerScope(req.scopePrn, 'scope_prn', 'write');
    const nameKey = credentialNameKey(req.name);
    const baseUrl = req.baseUrl === undefined ? undefined : storedBaseUrl(req.baseUrl);
    checkBaseUrlFor(provider, baseUrl);
    const clear = req.secret === undefined ? undefined : checkSecret(req.secret);

    const current = credentialsOf(scope);
    const existing = id === undefined ? current.find((c) => c.name.toLowerCase() === nameKey) : current.find((c) => c.id === id);
    if (id !== undefined && existing === undefined) throw credentialNotFound();
    const clash = id === undefined ? existing !== undefined && existing.name !== req.name : current.some((c) => c.id !== existing?.id && c.name.toLowerCase() === nameKey);
    if (clash) throw iamError(Code.AlreadyExists, 'model-duplicate-name', 'a record with this name exists in the owner scope');

    if (existing !== undefined) {
      if (clear !== undefined) throw badField('secret');
      if (existing.provider !== provider || existing.baseUrl !== baseUrl) throw badBaseUrl('change provider or base_url with ReplaceModelCredentialSecret');
      const credential = { ...existing, name: req.name, state, updatedAt: now() };
      credentials.set(credential.id, credential);
      return { credential, created: false };
    }
    if (current.length >= limits.credentials) throw precondition('model-credential-limit-exceeded', 'the owner scope already holds the maximum number of vendor keys');
    if (clear === undefined) throw badField('secret');
    const at = now();
    const credential: Credential = { id: newId(), scope, name: req.name, provider, baseUrl, state, secretHint: hintOf(clear), generation: 1n, createdAt: at, updatedAt: at };
    credentials.set(credential.id, credential);
    secrets.set(credential.id, clear);
    return { credential, created: true };
  };

  type ModelWrite = {
    scopePrn: string;
    name: string;
    credentialId: string;
    vendorModel: string;
    state: number;
    maxOutputTokens: number;
    contextWindowTokens: number;
    prices?: Prices | undefined;
    apiSupport?: number | undefined;
    askStreamUsage?: boolean | undefined;
  };

  /** `put_model`. `newId` is the id of a model that the call makes. */
  const putModel = (req: ModelWrite, newId: () => string): { model: Model; created: boolean } => {
    if (req.scopePrn === '') throw missing('scope_prn');
    parseScope(req.scopePrn, 'scope_prn');
    const credentialId = uuidOf(req.credentialId, 'credential_id');
    const state = stateOf(req.state);
    const written = req.apiSupport;
    if (written !== undefined && !API_SUPPORTS.includes(written)) throw badField('api_support');
    const scope = ownerScope(req.scopePrn, 'scope_prn', 'write');
    checkModelName(req.name);
    if (req.vendorModel === '' || Buffer.byteLength(req.vendorModel) > 256 || /[\p{White_Space}\p{Cc}]/u.test(req.vendorModel)) throw badField('vendor_model');
    const { maxOutputTokens, contextWindowTokens } = req;
    if (maxOutputTokens < 1 || maxOutputTokens > 128_000) throw badField('max_output_tokens');
    if (contextWindowTokens < maxOutputTokens + 2 || contextWindowTokens > 2_000_000) throw badField('context_window_tokens');
    const input = canonicalPrice(req.prices?.input, 'prices.input');
    const output = canonicalPrice(req.prices?.output, 'prices.output');
    const cacheRead = canonicalPrice(req.prices?.cacheRead, 'prices.cache_read');
    const cacheWrite = canonicalPrice(req.prices?.cacheWrite, 'prices.cache_write');
    const prices: Prices = {
      ...(input !== undefined && { input }),
      ...(output !== undefined && { output }),
      ...(cacheRead !== undefined && { cacheRead }),
      ...(cacheWrite !== undefined && { cacheWrite }),
    };

    const credential = credentials.get(credentialId);
    if (credential === undefined || credential.scope.orgId !== scope.orgId) throw credentialNotFound();
    if (!sameScope(credential.scope, scope)) throw invalid('model-credential-scope-mismatch', 'the vendor key is not in the owner scope of the model');
    const current = modelsOf(scope);
    // The exact name only: a model name compares with case.
    const existing = current.find((m) => m.name === req.name);
    // No field keeps the stored value. UNSPECIFIED stores no value.
    let apiSupport = existing?.apiSupport;
    if (written === ModelApiSupport.UNSPECIFIED) apiSupport = undefined;
    else if (written !== undefined) {
      if (credential.provider === ModelProvider.ANTHROPIC) throw badField('api_support');
      apiSupport = written;
    }
    // No field keeps the stored value, and a create with no field stores false.
    if (req.askStreamUsage === true && credential.provider === ModelProvider.ANTHROPIC) throw badField('ask_stream_usage');
    const askStreamUsage = req.askStreamUsage ?? existing?.askStreamUsage ?? false;
    const fields = { credentialId, vendorModel: req.vendorModel, state, maxOutputTokens, contextWindowTokens, prices, apiSupport, askStreamUsage };
    if (existing !== undefined) {
      const model = { ...existing, ...fields, updatedAt: now() };
      models.set(model.id, model);
      return { model, created: false };
    }
    if (current.length >= limits.models) throw precondition('model-limit-exceeded', 'the owner scope already holds the maximum number of models');
    const at = now();
    const model: Model = { id: newId(), scope, name: req.name, ...fields, createdAt: at, updatedAt: at };
    models.set(model.id, model);
    return { model, created: true };
  };

  /** The model of a grant call. */
  const modelById = (id: string): Model => {
    const model = models.get(id);
    if (model === undefined) throw notFound();
    return model;
  };

  /** `stored_grantee` (application/models/grants.rs): a stored team or project. */
  const storedGrantee = (text: string): Scope => {
    const scope = parseScope(text, 'grantee_prn');
    if (scope === null) throw badPrn();
    if (scope.kind === 'organization' || !childrenOf(scope.kind).some((node) => node.prn === scope.prn)) throw badGrant();
    return scope;
  };

  /** An org model goes to a team or a project of the org, a team model only to a project of that team. */
  const checkGrantRule = (owner: Scope, grantee: Scope): void => {
    if (grantee.orgId !== owner.orgId) throw badGrant();
    if (owner.kind === 'organization') return;
    if (owner.kind === 'team' && grantee.kind === 'project' && teamOfProject(grantee.id) === owner.id) return;
    throw badGrant();
  };

  const putGrant = (req: { modelId: string; granteePrn: string }): { grant: Grant; created: boolean } => {
    const modelId = uuidOf(req.modelId, 'model_id');
    parseScope(req.granteePrn, 'grantee_prn');
    const owner = modelById(modelId).scope;
    authorizeWrite(owner);
    const grantee = storedGrantee(req.granteePrn);
    checkGrantRule(owner, grantee);
    const found = grants.find((g) => g.modelId === modelId && sameScope(g.grantee, grantee));
    if (found !== undefined) return { grant: found, created: false };
    if (grants.filter((g) => g.grantee.orgId === owner.orgId).length >= limits.grants) {
      throw precondition('model-grant-limit-exceeded', 'the organization already holds the maximum number of model grants');
    }
    const grant = { modelId, grantee, createdAt: now() };
    grants.push(grant);
    return { grant, created: true };
  };

  /** `resolve` (model_registry/resolve.rs): the models of a caller by name. A later level wins. */
  const resolve = (caller: Scope): Model[] => {
    const out = new Map<string, Model>();
    const add = (keep: (m: Model) => boolean): void => {
      for (const model of models.values()) {
        if (model.scope.orgId !== caller.orgId || archived(model.scope) || !keep(model)) continue;
        out.set(model.name, model);
      }
    };
    const granted = (model: Model): boolean => grants.some((g) => g.modelId === model.id && sameScope(g.grantee, caller) && !archived(g.grantee));
    if (caller.kind === 'organization') {
      add((m) => m.scope.kind === 'organization');
    } else if (caller.kind === 'team') {
      add((m) => m.scope.kind === 'organization' && granted(m));
      add((m) => sameScope(m.scope, caller));
    } else {
      // A grant to the team of the project does not count: only a grant to the project.
      const team = teamOfProject(caller.id);
      add((m) => m.scope.kind === 'organization' && granted(m));
      add((m) => m.scope.kind === 'team' && m.scope.id === team && granted(m));
      add((m) => sameScope(m.scope, caller));
    }
    return [...out.values()];
  };

  // ---- The seed, through the same rules as a request ----

  /** A seed id is a new id in the canonical form, or a later read cannot find the record. */
  const seedId = (id: string, taken: ReadonlyMap<string, unknown>): string => {
    if (!new RegExp(`^${UUID}$`).test(id)) throw new Error(`model world seed: ${id} is not a lower-case hyphenated uuid`);
    if (taken.has(id)) throw new Error(`model world seed: the id ${id} is there two times`);
    return id;
  };
  /** A seed record must be a new record, not a change of an earlier one. */
  const seedCreated = (created: boolean, what: string): void => {
    if (!created) throw new Error(`model world seed: ${what} replaces an earlier record`);
  };

  for (const c of seed.credentials ?? []) {
    const secret = { source: { case: 'value', value: c.secret ?? 'fake-seed-value-0000' } };
    const newId = seedId(c.id, credentials);
    seedCreated(putCredential({ ...c, id: undefined, state: c.state ?? ModelState.ACTIVE, secret }, () => newId).created, `the key ${c.name}`);
  }
  for (const m of seed.models ?? []) {
    const newId = seedId(m.id, models);
    // The rules of IAM refuse this too, but their error does not name the model or the key.
    if (!credentials.has(uuidOf(m.credentialId, 'credential_id'))) throw new Error(`model world seed: the model ${m.name} names the key ${m.credentialId}, which is not in the seed`);
    const req = { ...m, state: m.state ?? ModelState.ACTIVE, maxOutputTokens: m.maxOutputTokens ?? 8192, contextWindowTokens: m.contextWindowTokens ?? 200_000 };
    seedCreated(putModel(req, () => newId).created, `the model ${m.name}`);
  }
  for (const g of seed.grants ?? []) seedCreated(putGrant(g).created, `the grant of ${g.modelId}`);
  seeding = false;

  return {
    secrets,
    'models.putModelCredential': (req) => {
      const { credential, created } = putCredential(req, randomUUID);
      return { credential: credentialView(credential), created };
    },
    'models.replaceModelCredentialSecret': (req) => {
      if (req.scopePrn === '') throw missing('scope_prn');
      parseScope(req.scopePrn, 'scope_prn');
      if (req.secret === undefined) throw missing('secret');
      const newProvider = req.provider === undefined ? undefined : providerOf(req.provider);
      if (req.clearBaseUrl && req.baseUrl !== undefined) throw invalid('mutually-exclusive-fields', 'provide exactly one of base_url', { field: 'base_url' });
      const scope = ownerScope(req.scopePrn, 'scope_prn', 'write');
      const nameKey = credentialNameKey(req.name);
      const newUrl = req.baseUrl === undefined ? undefined : storedBaseUrl(req.baseUrl);
      const clear = checkSecret(req.secret);
      const stored = credentialsOf(scope).find((c) => c.name.toLowerCase() === nameKey);
      if (stored === undefined) throw credentialNotFound();
      const provider = newProvider ?? stored.provider;
      const baseUrl = req.clearBaseUrl ? undefined : (newUrl ?? stored.baseUrl);
      checkBaseUrlFor(provider, baseUrl);
      const credential = { ...stored, provider, baseUrl, secretHint: hintOf(clear), generation: stored.generation + 1n, updatedAt: now() };
      credentials.set(credential.id, credential);
      secrets.set(credential.id, clear);
      return { credential: credentialView(credential) };
    },
    'models.deleteModelCredential': (req) => {
      const scope = ownerScope(req.scopePrn, 'scope_prn', 'write');
      const nameKey = credentialNameKey(req.name);
      const stored = credentialsOf(scope).find((c) => c.name.toLowerCase() === nameKey);
      if (stored === undefined) return { deleted: false };
      const users = [...models.values()]
        .filter((m) => m.credentialId === stored.id)
        .map((m) => m.name)
        .sort(byteOrder);
      if (users.length > 0) throw precondition('model-credential-in-use', 'a model uses the vendor key; delete or change the models first', { models: users.join(',') });
      credentials.delete(stored.id);
      secrets.delete(stored.id);
      return { deleted: true };
    },
    'models.listModelCredentials': (req) => ({ credentials: credentialsOf(ownerScope(req.scopePrn, 'scope_prn')).map(credentialView) }),
    'models.putModel': (req) => {
      const { model, created } = putModel(req, randomUUID);
      return { model: modelView(model), created };
    },
    'models.deleteModel': (req) => {
      const scope = ownerScope(req.scopePrn, 'scope_prn', 'write');
      checkModelName(req.name);
      const stored = modelsOf(scope).find((m) => m.name === req.name);
      if (stored === undefined) return { deleted: false };
      models.delete(stored.id);
      grants = grants.filter((g) => g.modelId !== stored.id);
      return { deleted: true };
    },
    'models.listModels': (req) => ({ models: modelsOf(ownerScope(req.scopePrn, 'scope_prn')).map(modelView) }),
    'models.putModelGrant': (req) => {
      const { grant, created } = putGrant(req);
      return { grant: grantView(grant), created };
    },
    'models.deleteModelGrant': (req) => {
      const modelId = uuidOf(req.modelId, 'model_id');
      parseScope(req.granteePrn, 'grantee_prn');
      const owner = modelById(modelId).scope;
      authorizeWrite(owner);
      const grantee = storedGrantee(req.granteePrn);
      if (grantee.orgId !== owner.orgId) throw badGrant();
      const before = grants.length;
      grants = grants.filter((g) => g.modelId !== modelId || !sameScope(g.grantee, grantee));
      return { deleted: grants.length < before };
    },
    'models.listModelGrants': (req) => {
      const subject = req.subject;
      let keep: (g: Grant) => boolean;
      if (subject?.case === 'modelId') {
        const id = modelById(uuidOf(subject.value, 'model_id')).id;
        keep = (g) => g.modelId === id;
      } else if (subject?.case === 'granteePrn') {
        const grantee = ownerScope(subject.value, 'grantee_prn');
        if (grantee.kind === 'organization') throw badGrant();
        keep = (g) => sameScope(g.grantee, grantee);
      } else if (subject?.case === 'ownerScopePrn') {
        const owner = ownerScope(subject.value, 'owner_scope_prn');
        keep = (g) => sameScope(modelById(g.modelId).scope, owner);
      } else {
        throw missing('subject');
      }
      const found = grants.filter(keep);
      const granted = [...new Set(found.map((g) => g.modelId))].map(modelById).sort((a, b) => byteOrder(a.name, b.name) || byteOrder(a.id, b.id));
      return {
        grants: found.map(grantView),
        models: granted.map((m) => {
          // A model cannot exist without its key: the delete of a used key is refused.
          const credential = credentials.get(m.credentialId)!;
          return { id: m.id, name: m.name, provider: credential.provider, ownerScopePrn: m.scope.prn, state: m.state, credentialState: credential.state };
        }),
      };
    },
    'models.listAvailableModels': (req) => {
      if (req.scopePrn === '') throw missing('scope_prn');
      // Root, or a PRN of another resource, has no models.
      if (parseScope(req.scopePrn, 'scope_prn') === null) throw forbidden();
      const caller = ownerScope(req.scopePrn, 'scope_prn');
      return {
        models: resolve(caller)
          .filter((m) => m.state === ModelState.ACTIVE && credentials.get(m.credentialId)?.state === ModelState.ACTIVE)
          .sort((a, b) => byteOrder(a.name, b.name))
          .map((m) => ({
            name: m.name,
            provider: credentials.get(m.credentialId)!.provider,
            maxOutputTokens: m.maxOutputTokens,
            contextWindowTokens: m.contextWindowTokens,
            ownerScopePrn: m.scope.prn,
            apiSupport: apiSupportOf(m),
          })),
      };
    },
  };
}
