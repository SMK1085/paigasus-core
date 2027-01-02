// SPDX-License-Identifier: Apache-2.0
//
// The testing surface. OUTSIDE src/ and deliberately NOT server-only guarded: vitest and Playwright
// harnesses import it outside a Next server, and so does `ts/tooling/dev-stack.ts` (SMA-641), a
// developer-facing command rather than a test — `dev-env.ts` and `dev-world.ts` exist only for it.
// It also holds `hop-by-hop.ts`, the one hop-by-hop rule that every in-process proxy in ts/ shares:
// the TLS terminator here, gateway-console's counting forwarder, and dev-stack.ts (SMA-640).
// The src/ rule — every file imports 'server-only' — has
// ONE exception: src/global.d.ts declares a type only and imports nothing, so it carries no
// 'server-only' import either, harmlessly, since a .d.ts emits no runtime code. What actually keeps
// a client bundle safe is the package's `exports` map (only '.', './testing' and
// './testing/playwright' are reachable, so no deep import can reach an unguarded module) together
// with src/index.ts's own 'server-only' import.
// The per-file rule is defence in depth on top of that, not the guard itself.
export { buildDevEnv, DEV_ZONES, type DevEnvInput } from './dev-env';
export { DEV_AGENTS_DESCRIPTOR, DEV_GATEWAY_DESCRIPTOR, DEV_IAM_DESCRIPTOR, devAgentsWorld, devWorld } from './dev-world';
export { GATEWAY_CORRELATION_HEADER, startFakeGateway, type FakeGateway, type FakeGatewayCall, type GatewayDescriptorBody } from './fake-gateway';
export {
  denial,
  errorInfoOf,
  FAKE_IAM_ISSUER,
  IAM_ERROR_DOMAIN,
  iamError,
  startFakeIam,
  type FakeIam,
  type FakeIamCall,
  type FakeIamContext,
  type FakeIamHandlers,
  type FakeIamMethod,
  type ServiceDescriptorBody,
} from './fake-iam';
// The enums of the agent host, for a fake that must answer in the proto's own values (the e2e world of an app cannot import the guarded sdk entry).
export {
  AgentCredentialResult,
  AgentEntryPath,
  AgentFrameworkConfidence,
  AgentFrameworkSignal,
  AgentReachability,
  ApprovalDecisionKind,
  ApprovalState,
  EventDeadReason,
  ExternalAgentProtocol,
  InboxAccess,
  InboxEventStatus,
  PendingApprovalHidden,
  TimerKind,
  TimerListFilter,
  TimerStatus,
} from '@paigasus/proto/agents';
export {
  agentsError,
  startFakeAgents,
  type Answer,
  type FakeAgents,
  type FakeAgentsCall,
  type FakeAgentsExternalCall,
  type FakeAgentsHandlers,
  type FakeAgentsOperatorCall,
  type FakeAgentsRegistryCall,
} from './fake-agents';
export {
  createFakeExternalAgents,
  type FakeDetectedFramework,
  type FakeExternalAgentSeed,
  type FakePastFramework,
  type FakeExternalAgentsHandlers,
  type FakeExternalAgentsOptions,
} from './fake-external-agents';
export { createFakeMemory, DEFAULT_MEMORY_LIMITS, isValidMemoryPath, type FakeMemory, type FakeMemoryExpected, type FakeMemoryFile, type FakeMemoryLimits } from './fake-memory';
export { createFakeTimers, timerFor, type FakeTimers, type FakeTimerSeed } from './fake-timers';
export { startFakeIdp, type FakeIdp, type FakeUser } from './fake-idp';
export { modelWorldHandlers, type ModelWorldNodes, type ModelWorldSeed, type SeedCredential, type SeedGrant, type SeedModel } from './model-world';
export { forwardableHeaders } from './hop-by-hop';
export { assertInstalledWasmMatchesCommitted } from './installed-wasm';
export { describeUnread, errorNameOf, type UnreadFacts } from './unread';
export { issuedTestTls, testTls, type IssuedTlsMaterial, type TlsMaterial } from './tls';
export { startTlsTerminator, type TerminatorRoute } from './tls-terminator';
export { devUsageWorld } from './dev-usage';
export { startFakeUsage, usageError, type FakeUsage, type FakeUsageCall, type FakeUsageHandlers } from './fake-usage';
export { probeRecordPage, probeUsageRecord, probeUsageReport, type UsageProbe } from './usage-probe';
