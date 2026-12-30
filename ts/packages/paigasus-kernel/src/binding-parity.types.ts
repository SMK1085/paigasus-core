// SPDX-License-Identifier: Apache-2.0
export {}; // module marker (isolatedModules); no runtime exports.
// Compile-time guard (SMA-427 M5 / SMA-448): the wasm and napi FFI surfaces must stay
// type-identical. Since SMA-634, `@paigasus/kernel`'s `.` export is the wasm binding under every
// condition (since SMA-432, `workerd` selects `src/workerd.ts` and every other condition selects
// `src/wasm.ts`), so an ordinary typecheck of the package (through its export map) only ever sees the
// wasm surface; the napi entry is reached only via the explicit `./napi` subpath. This guard is
// what keeps the two bindings' signatures in lockstep. No runtime effect; `tsc --noEmit` fails the
// build if any binding signature drifts.
//
// `typeof import(...)` is a pure type query (no import statement), safe under verbatimModuleSyntax +
// isolatedModules.
type NapiApi = typeof import('@paigasus/node-bindings');
type WasmApi = typeof import('@paigasus/wasm');

// `Exact<A, B>` is `true` only when A and B are mutually assignable; otherwise `never`, so the
// `: Exact<...> = true` binding fails to compile.
type Exact<A, B> = A extends B ? (B extends A ? true : never) : never;

const _sum: Exact<NapiApi['sum'], WasmApi['sum']> = true;
const _prnCanonicalize: Exact<NapiApi['prnCanonicalize'], WasmApi['prnCanonicalize']> = true;
const _prnBuild: Exact<NapiApi['prnBuild'], WasmApi['prnBuild']> = true;
const _mintUuid7: Exact<NapiApi['mintUuid7'], WasmApi['mintUuid7']> = true;
const _prnCedarEntityType: Exact<NapiApi['prnCedarEntityType'], WasmApi['prnCedarEntityType']> = true;
const _prnCedarEntityId: Exact<NapiApi['prnCedarEntityId'], WasmApi['prnCedarEntityId']> = true;
const _prnParseFields: Exact<NapiApi['prnParseFields'], WasmApi['prnParseFields']> = true;

void _sum;
void _prnCanonicalize;
void _prnBuild;
void _mintUuid7;
void _prnCedarEntityType;
void _prnCedarEntityId;
void _prnParseFields;

// SMA-432: the two entries that `.` can select must have the same surface. `typeof import()` holds
// values only, so the second check compares the `PrnParseResult` type.
// `Exact` distributes over a union, and it then gives `true` for two unequal `PrnParseResult` unions
// (measured, SMA-432). `ExactWhole` compares each type as one unit.
type WasmEntry = typeof import('./wasm');
type WorkerdEntry = typeof import('./workerd');
type ExactWhole<A, B> = [A] extends [B] ? ([B] extends [A] ? true : never) : never;

const _workerdEntry: ExactWhole<WasmEntry, WorkerdEntry> = true;
const _workerdPrnParseResult: ExactWhole<import('./wasm').PrnParseResult, import('./workerd').PrnParseResult> = true;

void _workerdEntry;
void _workerdPrnParseResult;
