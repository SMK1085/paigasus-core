# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.16.0](https://github.com/SMK1085/paigasus-core/compare/paigasus-proto-v0.15.0...paigasus-proto-v0.16.0) - 2027-01-02

### Added

- *(contracts)* add the usage export contracts, rights and seal type (SMA-1179) ([#860](https://github.com/SMK1085/paigasus-core/pull/860))
- *(rs)* the gateway detects the framework of external agents (SMA-1052) ([#866](https://github.com/SMK1085/paigasus-core/pull/866))
- *(rs)* the agent host stores the framework of an external agent (SMA-1050) ([#862](https://github.com/SMK1085/paigasus-core/pull/862))
- *(rs)* the gateway follows a change feed of the external agent routes (SMA-1175) ([#857](https://github.com/SMK1085/paigasus-core/pull/857))

## [0.15.0](https://github.com/SMK1085/paigasus-core/compare/paigasus-proto-v0.14.0...paigasus-proto-v0.15.0) - 2027-01-02

### Added

- *(rs)* record each call to an external agent (SMA-1044) ([#848](https://github.com/SMK1085/paigasus-core/pull/848))
- *(rs)* agent host gives probe work and stores observation reports (SMA-1047, part 1 of 2) ([#846](https://github.com/SMK1085/paigasus-core/pull/846))
- *(rs)* UsageService in the gateway with authorization, listener and capability (SMA-1158) ([#840](https://github.com/SMK1085/paigasus-core/pull/840))

## [0.14.0](https://github.com/SMK1085/paigasus-core/compare/paigasus-proto-v0.13.0...paigasus-proto-v0.14.0) - 2027-01-01

### Added

- *(contracts)* breakdown order and error reasons for the usage read API (SMA-1157) ([#837](https://github.com/SMK1085/paigasus-core/pull/837))
- *(rs)* sort and filter for the IAM list RPCs (SMA-1134) ([#836](https://github.com/SMK1085/paigasus-core/pull/836))

## [0.13.0](https://github.com/SMK1085/paigasus-core/compare/paigasus-proto-v0.12.0...paigasus-proto-v0.13.0) - 2026-12-31

### Added

- *(rs)* model setting ask_stream_usage in IAM and in the model routes (SMA-1124) ([#829](https://github.com/SMK1085/paigasus-core/pull/829))
- *(rs)* IAM refuses a policy that does not compile, a self-lockout and the loss of the last admin (SMA-1120) ([#817](https://github.com/SMK1085/paigasus-core/pull/817))

## [0.12.0](https://github.com/SMK1085/paigasus-core/compare/paigasus-proto-v0.11.0...paigasus-proto-v0.12.0) - 2026-12-31

### Added

- *(rs)* send the sealed credential of an external agent ([#810](https://github.com/SMK1085/paigasus-core/pull/810))
- *(rs)* usage read contract and IAM rights for the gateway usage record (SMA-1121) ([#792](https://github.com/SMK1085/paigasus-core/pull/792))
- *(rs)* store a sealed credential for each external agent ([#800](https://github.com/SMK1085/paigasus-core/pull/800))
- *(rs)* limits, keep-alive and one final event for agent streams (SMA-1043) ([#768](https://github.com/SMK1085/paigasus-core/pull/768))
- *(rs)* call a registered agent over AG-UI through the gateway (SMA-1040) ([#764](https://github.com/SMK1085/paigasus-core/pull/764))
- *(rs)* add the permission for one agent to IAM (SMA-1073) ([#757](https://github.com/SMK1085/paigasus-core/pull/757))
- *(rs)* add the registry of external agents to the agent host (SMA-1039) ([#759](https://github.com/SMK1085/paigasus-core/pull/759))
- *(rs)* seal the stored vendor keys to a new gateway key (SMA-994) ([#746](https://github.com/SMK1085/paigasus-core/pull/746))
- *(rs)* run agents on the responses api ([#729](https://github.com/SMK1085/paigasus-core/pull/729))

## [0.11.0](https://github.com/SMK1085/paigasus-core/compare/paigasus-proto-v0.10.0...paigasus-proto-v0.11.0) - 2026-12-25

### Added

- *(rs)* record the supported OpenAI API of each model ([#719](https://github.com/SMK1085/paigasus-core/pull/719))
- *(rs)* load the model routes of one caller scope only (SMA-1014) ([#716](https://github.com/SMK1085/paigasus-core/pull/716))
- *(rs)* support MCP 2026-07-28 on the MCP gateway (SMA-934) ([#717](https://github.com/SMK1085/paigasus-core/pull/717))
- *(rs)* test a stored vendor key and name the granted models (SMA-995) ([#705](https://github.com/SMK1085/paigasus-core/pull/705))
- *(ts)* set up an agent from the consoles (SMA-1001) ([#693](https://github.com/SMK1085/paigasus-core/pull/693))
- *(rs)* [**breaking**] org models and BYOK provider keys in IAM and the gateway ([#691](https://github.com/SMK1085/paigasus-core/pull/691))
- *(ts)* invite a person with a copyable link (SMA-974) ([#692](https://github.com/SMK1085/paigasus-core/pull/692))
- *(rs)* register the agent timer tools for a run and add the operator timer API ([#690](https://github.com/SMK1085/paigasus-core/pull/690))
- *(repo)* edit the memory of an agent in the agents console (SMA-799) ([#671](https://github.com/SMK1085/paigasus-core/pull/671))
- *(ts)* operate inboxes, replay dead events and approve calls in the agents console ([#669](https://github.com/SMK1085/paigasus-core/pull/669))
- *(repo)* invite a person before the first login (SMA-930) ([#663](https://github.com/SMK1085/paigasus-core/pull/663))
- *(ts)* add the agents console zone with the agent list and detail ([#659](https://github.com/SMK1085/paigasus-core/pull/659))
- *(rs)* team, project and key tool grants in IAM (SMA-917) ([#656](https://github.com/SMK1085/paigasus-core/pull/656))
- *(rs)* run the Bash tool in the OS sandbox through the egress proxy (SMA-925) ([#655](https://github.com/SMK1085/paigasus-core/pull/655))
- *(rs)* bind deferred approvals to approver clients and refuse agent-marked requests (SMA-954) ([#654](https://github.com/SMK1085/paigasus-core/pull/654))
- *(rs)* pause a run for a human approval of a tool call ([#647](https://github.com/SMK1085/paigasus-core/pull/647))

### Fixed

- *(ts)* keep the invite token out of the login URL and limit the member lookup (SMA-974 sweep) ([#703](https://github.com/SMK1085/paigasus-core/pull/703))
- *(repo)* agents console follow-up sweep 2 ([#687](https://github.com/SMK1085/paigasus-core/pull/687))
- *(repo)* agents console follow-up sweep ([#675](https://github.com/SMK1085/paigasus-core/pull/675))

## [0.10.0](https://github.com/SMK1085/paigasus-core/compare/paigasus-proto-v0.9.0...paigasus-proto-v0.10.0) - 2026-12-13

### Added

- *(rs)* refuse to revoke the last admin of a node (SMA-932) ([#620](https://github.com/SMK1085/paigasus-core/pull/620))
- *(rs)* add IAM BatchGetUsers and count role grants in the user directory scope ([#618](https://github.com/SMK1085/paigasus-core/pull/618))
- *(rs)* MCP gateway with SSRF guard, tool policy and result screening (SMA-756) ([#614](https://github.com/SMK1085/paigasus-core/pull/614))
- *(iam)* user search, a Users page and a user picker in Add member ([#608](https://github.com/SMK1085/paigasus-core/pull/608))
- *(rs)* add the credential vault and the Seal sidecar (SMA-919) ([#609](https://github.com/SMK1085/paigasus-core/pull/609))
- *(rs)* add the MCP server registry to IAM and the kernel (SMA-926) ([#610](https://github.com/SMK1085/paigasus-core/pull/610))
- *(rs)* add the agent outbox with webhook and email delivery ([#597](https://github.com/SMK1085/paigasus-core/pull/597))
- *(rs)* per-tool-call Allow, Deny and Defer for unattended agent runs (SMA-793) ([#580](https://github.com/SMK1085/paigasus-core/pull/580))
- *(rs)* [**breaking**] SMA-884 compact agent-host threads with a flush turn and a summary ([#574](https://github.com/SMK1085/paigasus-core/pull/574))

### Fixed

- *(rs)* SMA-793 follow-up sweep: decision records, agent_host grants and screen fixes ([#582](https://github.com/SMK1085/paigasus-core/pull/582))

## [0.9.0](https://github.com/SMK1085/paigasus-core/compare/paigasus-proto-v0.8.0...paigasus-proto-v0.9.0) - 2026-12-04

### Added

- *(rs)* [**breaking**] SMA-883 add Anthropic prompt caching and an overhead budget to the agent host ([#568](https://github.com/SMK1085/paigasus-core/pull/568))
- *(rs)* tenant self-service export of the tool decision trace (SMA-802) ([#565](https://github.com/SMK1085/paigasus-core/pull/565))
- *(rs)* add an optional judge model for suspicious tool calls (SMA-857) ([#550](https://github.com/SMK1085/paigasus-core/pull/550))
- *(rs)* cap the non-stream upstream body while it is read (SMA-759) ([#548](https://github.com/SMK1085/paigasus-core/pull/548))
- *(rs)* add a real model provider to the agent host through the AI Gateway (SMA-851) ([#539](https://github.com/SMK1085/paigasus-core/pull/539))
- *(rs)* add the signed webhook detector for external finding providers (SMA-856) ([#538](https://github.com/SMK1085/paigasus-core/pull/538))
- *(rs)* add the agent-definition registry to the agent host (SMA-852) ([#537](https://github.com/SMK1085/paigasus-core/pull/537))
- *(rs)* evaluate tool-policy history conditions in the gateway (SMA-753) ([#536](https://github.com/SMK1085/paigasus-core/pull/536))
- *(rs)* add tool-call detector findings with severity and the built-in detectors (SMA-855) ([#534](https://github.com/SMK1085/paigasus-core/pull/534))
- *(rs)* add agent-host timers, follow-ups, schedules and the scheduler loop (SMA-788) ([#525](https://github.com/SMK1085/paigasus-core/pull/525))
- *(rs)* add the event inbox of the agent host (SMA-787) ([#518](https://github.com/SMK1085/paigasus-core/pull/518))

### Other

- *(contracts)* name prnParse as the TS/JS read path of the actor resource type (SMA-742) ([#547](https://github.com/SMK1085/paigasus-core/pull/547))

## [0.8.0](https://github.com/SMK1085/paigasus-core/compare/paigasus-proto-v0.7.0...paigasus-proto-v0.8.0) - 2026-11-20

### Added

- *(rs)* add the agent-host M0 skeleton (SMA-786) ([#512](https://github.com/SMK1085/paigasus-core/pull/512))
- *(rs)* add the gateway tool decision log (SMA-755) ([#509](https://github.com/SMK1085/paigasus-core/pull/509))
- *(rs)* re-compile tool policies and hold changed versions (SMA-781)
- *(rs)* IAM tool policy settings and the gateway IAM policy source (SMA-775) ([#485](https://github.com/SMK1085/paigasus-core/pull/485))
- *(rs)* add the IAM tool catalog, tool policy sets and the policy compiler (SMA-774) ([#478](https://github.com/SMK1085/paigasus-core/pull/478))
- *(rs)* add Cedar InvokeTool decisions to the gateway (SMA-752) ([#475](https://github.com/SMK1085/paigasus-core/pull/475))
- *(rs)* add the /v1/responses ingress with tool-call interception (SMA-769) ([#472](https://github.com/SMK1085/paigasus-core/pull/472))

### Fixed

- *(rs)* keep the Responses schema of blocked shell and computer results (SMA-776) ([#484](https://github.com/SMK1085/paigasus-core/pull/484))

## [0.7.0](https://github.com/SMK1085/paigasus-core/compare/paigasus-proto-v0.6.0...paigasus-proto-v0.7.0) - 2026-11-13

### Added

- *(rs)* intercept tool calls in gateway chat completions (SMA-749) ([#453](https://github.com/SMK1085/paigasus-core/pull/453))

## [0.6.0](https://github.com/SMK1085/paigasus-core/compare/paigasus-proto-v0.5.0...paigasus-proto-v0.6.0) - 2026-10-12

### Added

- *(rs)* the gateway accepts a DPoP-bound token and IAM checks the proof (SMA-700) ([#389](https://github.com/SMK1085/paigasus-core/pull/389))

## [0.5.0](https://github.com/SMK1085/paigasus-core/compare/paigasus-proto-v0.4.0...paigasus-proto-v0.5.0) - 2026-10-04

### Added

- *(rs)* rate limit and token budget for gateway chat completions (SMA-677) ([#373](https://github.com/SMK1085/paigasus-core/pull/373))

## [0.4.0](https://github.com/SMK1085/paigasus-core/compare/paigasus-proto-v0.3.0...paigasus-proto-v0.4.0) - 2026-09-27

### Added

- grant gateway_user to a person at org scope in the gateway console (SMA-676) ([#315](https://github.com/SMK1085/paigasus-core/pull/315))

## [0.3.0](https://github.com/SMK1085/paigasus-core/compare/paigasus-proto-v0.2.0...paigasus-proto-v0.3.0) - 2026-09-25

### Added

- *(rs)* interactive-user auth on the gateway chat surface, and the console playground (SMA-635)

## [0.2.0](https://github.com/SMK1085/paigasus-core/compare/paigasus-proto-v0.1.1...paigasus-proto-v0.2.0) - 2026-09-24

### Added

- *(iam)* populate role_grants in Introspect and WhoAmI (SMA-633) ([#278](https://github.com/SMK1085/paigasus-core/pull/278))
- *(iam)* WhoAmI RPC so the consoles provision a principal explicitly (SMA-632) ([#276](https://github.com/SMK1085/paigasus-core/pull/276))
- *(ts)* the iam.deadletters capability and the /iam/dead-letters screen (SMA-629) ([#266](https://github.com/SMK1085/paigasus-core/pull/266))

## [0.1.1](https://github.com/SMK1085/paigasus-core/compare/paigasus-proto-v0.1.0...paigasus-proto-v0.1.1) - 2026-08-30

### Fixed

- *(rs)* answer every Query and Path rejection inside the error envelope (SMA-588)

## [0.1.0](https://github.com/SMK1085/paigasus-core/compare/paigasus-proto-v0.1.0-alpha.1...paigasus-proto-v0.1.0) - 2026-08-29

### Added

- *(rs)* bind and ready-gate iam's listeners before migrating (SMA-571) ([#167](https://github.com/SMK1085/paigasus-core/pull/167))
- *(rs)* answer a refused request body in the error envelope on fourteen routes (SMA-587) ([#166](https://github.com/SMK1085/paigasus-core/pull/166))
- *(contracts)* [**breaking**] structured Actor message for AuditMetadata (SMA-439) ([#165](https://github.com/SMK1085/paigasus-core/pull/165))
- *(rs)* make the proto family publishable at 0.1.0 (SMA-577)
- *(rs)* split the invalid-prn catch-all into a per-kind error taxonomy (SMA-586) ([#164](https://github.com/SMK1085/paigasus-core/pull/164))
- *(rs)* authorize CreateUser on both transports (SMA-584) ([#158](https://github.com/SMK1085/paigasus-core/pull/158))
- *(contracts)* proto services for the HTTP-only IAM ops endpoints (SMA-501) ([#156](https://github.com/SMK1085/paigasus-core/pull/156))
- *(rs)* adopt google.rpc.ErrorInfo, correlation ids and retryable metadata (SMA-504) ([#139](https://github.com/SMK1085/paigasus-core/pull/139))
- *(rs)* derive macro to auto-impl Auditable for DTOs embedding AuditMetadata (SMA-438)
- *(rs)* serve the ServiceInfo capability descriptor in iam and gateway (SMA-505) ([#124](https://github.com/SMK1085/paigasus-core/pull/124))
- *(contracts)* add the ServiceInfo capability descriptor in common/v1 (SMA-499) ([#119](https://github.com/SMK1085/paigasus-core/pull/119))
- *(contracts)* canonical error code registry in common/v1/error.proto (SMA-498) ([#120](https://github.com/SMK1085/paigasus-core/pull/120))
- *(rs)* add AI Gateway M0 walking skeleton + IAM auth (SMA-446) ([#88](https://github.com/SMK1085/paigasus-core/pull/88))
- *(rs)* add iam persistent denial audit log + query api (SMA-446) ([#80](https://github.com/SMK1085/paigasus-core/pull/80))
- *(rs)* add m4 api keys & service accounts (SMA-445) ([#79](https://github.com/SMK1085/paigasus-core/pull/79))
- *(rs)* add m3 authorization cedar policy engine (SMA-444) ([#78](https://github.com/SMK1085/paigasus-core/pull/78))
- *(rs)* add m2 authentication byo-idp oidc (SMA-443) ([#76](https://github.com/SMK1085/paigasus-core/pull/76))
- *(rs)* add m1 tenancy organizations, teams, projects and memberships (SMA-442) ([#71](https://github.com/SMK1085/paigasus-core/pull/71))
- *(rs)* paigasus-iam M0 walking skeleton (SMA-441) ([#68](https://github.com/SMK1085/paigasus-core/pull/68))
- *(contracts)* add common.v1 AuditMetadata + per-language Auditable interface (SMA-425) ([#54](https://github.com/SMK1085/paigasus-core/pull/54))
- *(contracts)* first real proto + wire paigasus-proto build-graph to contracts:generate (SMA-389) ([#37](https://github.com/SMK1085/paigasus-core/pull/37))

### Fixed

- *(rs)* reject a malformed grpc audit timestamp bound (SMA-583) ([#159](https://github.com/SMK1085/paigasus-core/pull/159))
- *(repo)* make the downstream cascade real in moon ci (SMA-528) ([#145](https://github.com/SMK1085/paigasus-core/pull/145))
- *(rs)* propagate clippy across Moon edges so a downstream break can't ship green (SMA-526)
- *(rs)* wire the paigasus-service-info Moon edges + a Cargo/Moon parity gate (SMA-524) ([#127](https://github.com/SMK1085/paigasus-core/pull/127))

### Other

- *(repo)* upgrade moon to 2.5.3 and proto to 0.61.1 (SMA-595) ([#175](https://github.com/SMK1085/paigasus-core/pull/175))
- *(contracts)* bootstrap contracts/ proto workspace with buf scaffold (SMA-360)
