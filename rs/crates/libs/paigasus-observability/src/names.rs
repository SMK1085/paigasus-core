// SPDX-License-Identifier: Apache-2.0
//! Canonical metric-name registry — the single source of truth for instrumentation AND the
//! dashboard/alert name-drift test (Task B4).

// Gateway HTTP
pub const GATEWAY_HTTP_REQUESTS_TOTAL: &str = "gateway_http_requests_total";
pub const GATEWAY_HTTP_REQUEST_DURATION_SECONDS: &str = "gateway_http_request_duration_seconds";
pub const GATEWAY_HTTP_INFLIGHT_REQUESTS: &str = "gateway_http_inflight_requests";
// Gateway dependencies
pub const GATEWAY_IAM_CALLS_TOTAL: &str = "gateway_iam_calls_total";
pub const GATEWAY_IAM_CALL_DURATION_SECONDS: &str = "gateway_iam_call_duration_seconds";
pub const GATEWAY_UPSTREAM_REQUESTS_TOTAL: &str = "gateway_upstream_requests_total";
pub const GATEWAY_UPSTREAM_REQUEST_DURATION_SECONDS: &str = "gateway_upstream_request_duration_seconds";
// Gateway limits (SMA-677). No label carries a principal or an org id (unbounded).
/// Chat requests refused before egress, one per request; `reason` = `principal_rate` |
/// `org_rate` | `org_budget`, chosen by the D8 precedence.
pub const GATEWAY_LIMIT_REFUSALS_TOTAL: &str = "gateway_limit_refusals_total";
/// Tokens the charge guard sent to the limit store; `source` = `reported` | `estimated`.
pub const GATEWAY_TOKENS_CHARGED_TOTAL: &str = "gateway_tokens_charged_total";
/// Cached input tokens that an upstream reported. Labels: `route` (`chat_completions`,
/// `responses`, `messages`) and `kind` (`read`, `write`; the OpenAI routes report only `read`).
/// The charge guard records it, so it exists only with `[limits]`.
pub const GATEWAY_CACHE_TOKENS_TOTAL: &str = "gateway_cache_tokens_total";
/// Chat requests whose scope PRN names no organization (D2). Expected 0.
pub const GATEWAY_LIMIT_UNSCOPED_REQUESTS_TOTAL: &str = "gateway_limit_unscoped_requests_total";
/// Limit-store calls that failed or met an open breaker; `op` = `check` | `charge`, `kind` = `io` |
/// `server` | `decode`. A `check` here is a request admitted with no limit (fail-open, D10).
pub const GATEWAY_LIMIT_STORE_UNAVAILABLE_TOTAL: &str = "gateway_limit_store_unavailable_total";
/// Charges that were not sent; `reason` = `no_runtime` | `shutdown` | `period_expired`.
pub const GATEWAY_LIMIT_CHARGES_DROPPED_TOTAL: &str = "gateway_limit_charges_dropped_total";
/// A Redis circuit breaker of the gateway: 0 closed, 1 half-open, 2 open; `role` = `limits` |
/// `decision_log` | `agent_call_log` | `tool_history`.
/// Emitted by `paigasus-redis` with this name. Set by every replica: aggregate
/// `max by (job, role)`, never `sum`.
pub const GATEWAY_REDIS_BREAKER_STATE: &str = "gateway_redis_breaker_state";
/// One increment per breaker transition; `role` = `limits` | `decision_log` | `agent_call_log` |
/// `tool_history`, `to` = `closed` | `half_open` | `open`.
pub const GATEWAY_REDIS_BREAKER_TRANSITIONS_TOTAL: &str = "gateway_redis_breaker_transitions_total";
// Gateway tool-call interception (SMA-749). No label carries a tool name, an argument, a principal
// or an org id.
/// Upstream SSE records the interceptor did not forward; `reason` = `malformed` | `oversized` |
/// `after_done` | `late_fragment`. A conforming upstream keeps this at 0.
pub const GATEWAY_TOOL_INTERCEPTION_RECORDS_DROPPED_TOTAL: &str = "gateway_tool_interception_records_dropped_total";
/// One per decided tool call; `decision` = `allow` | `block`, `basis` = `decider` | `on_failure`.
pub const GATEWAY_TOOL_INTERCEPTION_DECISIONS_TOTAL: &str = "gateway_tool_interception_decisions_total";
/// Failures that took the `on_failure` path; `code` = `hold_limit` | `truncated` |
/// `decider_error` | `malformed`.
pub const GATEWAY_TOOL_INTERCEPTION_ON_FAILURE_TOTAL: &str = "gateway_tool_interception_on_failure_total";
/// Seconds from a hold's first tool-call frame to its completion.
pub const GATEWAY_TOOL_INTERCEPTION_HOLD_SECONDS: &str = "gateway_tool_interception_hold_seconds";
/// Tool-policy loads (SMA-752). `result` = `ok` | `source_error` | `compile_error` | `timeout`.
/// A `timeout` is counted once per load, not once per waiter.
pub const GATEWAY_TOOL_POLICY_CACHE_LOADS_TOTAL: &str = "gateway_tool_policy_cache_loads_total";
/// Seconds one policy source call takes (floor or tenant).
pub const GATEWAY_TOOL_POLICY_LOAD_SECONDS: &str = "gateway_tool_policy_load_seconds";
/// Seconds one policy compile takes (floor or tenant).
pub const GATEWAY_TOOL_POLICY_COMPILE_SECONDS: &str = "gateway_tool_policy_compile_seconds";
/// Cache entries whose last refresh failed. They are served until `max_stale_secs`. Set by each refresh pass.
pub const GATEWAY_TOOL_POLICY_STALE_ENTRIES: &str = "gateway_tool_policy_stale_entries";
/// Tenant entries evicted because nobody used them for `idle_evict_secs`.
pub const GATEWAY_TOOL_POLICY_EVICTIONS_TOTAL: &str = "gateway_tool_policy_evictions_total";
/// Entries whose refresh failed (source error, compile error or timeout).
pub const GATEWAY_TOOL_POLICY_REFRESH_ERRORS_TOTAL: &str = "gateway_tool_policy_refresh_errors_total";
/// Tool-policy decisions (SMA-752 § 6.7). `side` = `request` | `response`; `mode` = `off` |
/// `log_only` | `enforce`; `effect` = `allow` | `observe` | `block`; `basis` = `policy` |
/// `errored_forbid` | `unavailable`.
pub const GATEWAY_TOOL_POLICY_DECISIONS_TOTAL: &str = "gateway_tool_policy_decisions_total";
/// Requests that the tool policy refused, and refusals that the mode did not enforce (D17, P-10,
/// SMA-776 G5). `mode` = `off` | `log_only` | `enforce`; `reason` = `unreadable_turn` |
/// `unknown_tool_choice` | `unreplaceable_result`; `refused` = `true` (a 400) | `false`
/// (forwarded; enforce mode would refuse it). The metric never counts an unreadable turn in mode
/// `off`. An unknown `tool_choice` with an enforced floor removal is refused in every mode.
pub const GATEWAY_TOOL_POLICY_REQUEST_REFUSALS_TOTAL: &str = "gateway_tool_policy_request_refusals_total";
/// Seconds the tool policy adds to one request: the request side plus the decider (preflight F14).
pub const GATEWAY_TOOL_POLICY_OVERHEAD_SECONDS: &str = "gateway_tool_policy_overhead_seconds";
/// Tool-policy cache invalidations from NATS (SMA-752 § 6.3.5). `cause` = `message` (an event on
/// `iam.policy.>`) | `connect` (a connect or a reconnect, because messages may have been missed) |
/// `resubscribe` (a new subscription after the old one ended) | `slow_consumer` (the client
/// dropped messages).
pub const GATEWAY_TOOL_POLICY_NATS_INVALIDATIONS_TOTAL: &str = "gateway_tool_policy_nats_invalidations_total";
/// 1 while the tool-policy NATS client is connected, else 0. Set on each connect and disconnect event.
pub const GATEWAY_TOOL_POLICY_NATS_CONNECTED: &str = "gateway_tool_policy_nats_connected";
/// Tool-policy findings (SMA-755 § 5.9, SMA-753, SMA-855 § 6.11.3). `side` = `request` | `response`; the
/// labels `kind`, `detector` and `severity` come from a closed table of 16 valid triples. A finding
/// outside the table counts as `kind="other", detector="other"` with its severity.
pub const GATEWAY_TOOL_POLICY_FINDINGS_TOTAL: &str = "gateway_tool_policy_findings_total";
/// Seconds one detector stage of the tool-call detector pipeline takes (SMA-855 § 6.11.3).
/// `side` = `request` | `response`; `stage` = `built_in` | `webhook` | `judge`. No label carries a
/// detector name, a host or any content.
pub const GATEWAY_TOOL_POLICY_DETECTOR_SECONDS: &str = "gateway_tool_policy_detector_seconds";
/// Tool calls whose webhook provider failed (SMA-856 D17). `provider` = the configured provider name
/// (at most 8, set by the operator, never tenant content; `unknown` for `unknown_provider`);
/// `reason` = one of the 16 fixed failure reasons. No label carries tenant content.
pub const GATEWAY_TOOL_POLICY_WEBHOOK_FAILURES_TOTAL: &str = "gateway_tool_policy_webhook_failures_total";
/// Tool calls that the judge model saw (SMA-857 D18). `outcome` = `block` | `allow` | `cache_block` |
/// `cache_allow` | one of the ten fixed judge failures | `panicked`. Calls that the pipeline did not
/// select are not counted. No label carries tenant content.
pub const GATEWAY_TOOL_POLICY_JUDGE_CALLS_TOTAL: &str = "gateway_tool_policy_judge_calls_total";
/// Judge model tokens (SMA-857 D10, D18). `billing` = `tenant` | `operator`: who pays. No label
/// carries tenant content.
pub const GATEWAY_TOOL_POLICY_JUDGE_TOKENS_TOTAL: &str = "gateway_tool_policy_judge_tokens_total";
/// Judges that the agent screen route skipped because the org token budget refused them
/// (SMA-793). The screen still answers 200 with a judge `detector_error` finding, so the skip is
/// not a request refusal and is not in `gateway_limit_refusals_total`. No label.
pub const GATEWAY_AGENT_SCREEN_JUDGE_BUDGET_SKIPS_TOTAL: &str = "gateway_agent_screen_judge_budget_skips_total";
/// Sealed model credentials that the gateway could not open (SMA-986). `reason` = `unknown_key_id` |
/// `aad_mismatch` | `format` | `internal`. No label carries an org, a key or a blob. Primed at 0 for all four.
pub const GATEWAY_MODEL_CREDENTIAL_OPEN_FAILURES_TOTAL: &str = "gateway_model_credential_open_failures_total";
/// Sealed agent credentials that the gateway could not open (SMA-1045). `reason` = `unknown_key_id` |
/// `aad_mismatch` | `format` | `internal`. No label carries an org, an agent, a URL, a credential or a
/// blob. Primed at 0 for all four.
pub const GATEWAY_AGENT_CREDENTIAL_OPEN_FAILURES_TOTAL: &str = "gateway_agent_credential_open_failures_total";
/// Tests of a stored vendor key that ran (SMA-995). `provider` = `anthropic` | `openai` |
/// `openai_compatible`; `outcome` = the outcome of the test, for example `accepted` or
/// `unreachable`. No label carries an org, a key or a URL. Primed at 0 for each pair.
pub const GATEWAY_MODEL_CREDENTIAL_TESTS_TOTAL: &str = "gateway_model_credential_tests_total";
/// Model route lookups of the gateway calls (SMA-986). `outcome` = `hit` | `not_configured` | `disabled` |
/// `protocol_mismatch` | `api_unsupported` | `registry_unavailable`. No label carries an org, a model name or a
/// key. Primed at 0 for all six.
pub const GATEWAY_MODEL_ROUTE_LOOKUPS_TOTAL: &str = "gateway_model_route_lookups_total";
/// Loads of the external agent routes of one org from the agent host (SMA-1063). `result` = `ok` | `unavailable` |
/// `unresolved` | `unsupported` | `decode` | `timeout`. No label carries an org or an agent. Primed at 0 for all six.
pub const GATEWAY_AGENT_ROUTE_LOADS_TOTAL: &str = "gateway_agent_route_loads_total";
/// Reads of the change feed of the agent routes (SMA-1175). `result` = `ok` | `reset` | `stale` | `unavailable` |
/// `unresolved` | `unsupported` | `decode` | `timeout`. Primed at 0 for all eight.
pub const GATEWAY_AGENT_ROUTE_PULLS_TOTAL: &str = "gateway_agent_route_pulls_total";
/// The age in seconds of the last complete read of the change feed (SMA-1175), set after each pull. Before the
/// first good pull, the age counts from the start of the gateway.
pub const GATEWAY_AGENT_ROUTES_VERIFIED_AGE_SECONDS: &str = "gateway_agent_routes_verified_age_seconds";
/// The agent route entries that wait for a reload (SMA-1175), set after each pull. `kind` = `route` | `polled` |
/// `reseal`. `reseal` also counts an entry that waits only for a new credential result. Primed at 0 for all three.
pub const GATEWAY_AGENT_ROUTES_BEHIND: &str = "gateway_agent_routes_behind";
/// Route change events of the agent host that the gateway read (SMA-1175). `result` = `applied` (an org in the
/// cache must be loaded again) | `ignored` (the cache needs nothing for it) | `invalid` (not a route change event; the
/// gateway reads the change feed). No label carries an org. Primed at 0 for all three with the subscription.
pub const GATEWAY_AGENT_ROUTE_EVENTS_TOTAL: &str = "gateway_agent_route_events_total";
/// The largest time in seconds since the gateway knew that an agent route entry was current (SMA-1063, SMA-1175),
/// set after each pull. The gateway serves an entry below 300 s only, but the age goes on in a longer outage. 0
/// with no entry.
pub const GATEWAY_AGENT_ROUTES_OLDEST_ENTRY_AGE_SECONDS: &str = "gateway_agent_routes_oldest_entry_age_seconds";
/// Calls to external agents that ended (SMA-1040). The metric also counts the calls that the gateway did not
/// send, with `credential_unavailable` (SMA-1045) or `address`. `outcome` = `completed` |
/// `agent_error` | `client_closed` | `address` | `connect` | `timeout` | `redirect` | `credential` | `status` | `not_sse` |
/// `broken` | `stream_limit` | `event_refused` | `idle_limit` | `route_changed` | `registry_unavailable` (the last three:
/// SMA-1043) | `credential_unavailable`. No label carries an org or an agent. Primed at 0 for all 17.
pub const GATEWAY_AGENT_RUNS_TOTAL: &str = "gateway_agent_runs_total";
/// Seconds from the start of a call to an external agent to its end, with the stream (SMA-1040). `outcome` as above.
/// A call with `credential_unavailable` adds a sample of almost 0 s, because the gateway does not send it.
pub const GATEWAY_AGENT_RUN_DURATION_SECONDS: &str = "gateway_agent_run_duration_seconds";
/// Runs of external agents that hold a slot of the stream caps now, over every org and principal (SMA-1043). No label.
/// Primed at 0.
pub const GATEWAY_AGENT_STREAMS_OPEN: &str = "gateway_agent_streams_open";
/// Events that the gateway read from external agents (SMA-1043). `result` = `passed` | `dropped`. Primed at 0 for both.
pub const GATEWAY_AGENT_EVENTS_TOTAL: &str = "gateway_agent_events_total";
/// Probes of external agents that ended. `kind` = `health` (SMA-1047) with `result` = `reachable` | `not_reachable` |
/// `skipped`; `kind` = `detection` (SMA-1052) with `result` = `identified` | `unknown` | `incomplete` | `skipped`. No label
/// carries an org, an agent, a URL or a framework. Primed at 0 for each pair.
pub const GATEWAY_AGENT_PROBES_TOTAL: &str = "gateway_agent_probes_total";
/// Starts of a state in which a probe worker makes no claim (SMA-1047). Each kind has its own worker. `reason` = `not_ready` |
/// `host_unimplemented` | `task_ended`. `task_ended` counts each probe task or report task that ended before the
/// shutdown. Primed at 0 for all three.
pub const GATEWAY_AGENT_PROBE_WORKER_PAUSES_TOTAL: &str = "gateway_agent_probe_worker_pauses_total";
/// Seconds of one probe of an external agent (SMA-1047). `kind` = `health` | `detection` (SMA-1052: all requests of a run).
pub const GATEWAY_AGENT_PROBE_DURATION_SECONDS: &str = "gateway_agent_probe_duration_seconds";
/// Claims of probe work at the agent host (SMA-1047). `kind` = `health` | `detection`; `result` = `ok` | `full` | `failed`.
/// Primed at 0 for each pair.
pub const GATEWAY_AGENT_PROBE_CLAIMS_TOTAL: &str = "gateway_agent_probe_claims_total";
/// Observations of external agents for the agent host (SMA-1047). `kind` = `health` | `credential` | `framework`
/// (SMA-1052); `result` = `sent` | `failed` | `held_back` | `dropped`. No label carries an org, an agent or a URL. Primed
/// at 0 for each pair.
pub const GATEWAY_AGENT_OBSERVATION_REPORTS_TOTAL: &str = "gateway_agent_observation_reports_total";
/// Tool-history store calls that failed or ran past the request budget (SMA-753 D13). `op` = `lookup` |
/// `write` | `reserve` | `settle` | `append`; `kind` = `io` | `server` | `decode` | `deadline`. Primed at 0
/// for all twenty pairs.
pub const GATEWAY_TOOL_HISTORY_STORE_ERRORS_TOTAL: &str = "gateway_tool_history_store_errors_total";
/// Call, result or `ref=` ids that a request sent past the cap of 128 per list (SMA-753 D4). `list` =
/// `calls` | `results` | `refs`. Primed at 0 for all three values.
pub const GATEWAY_TOOL_HISTORY_IDS_CAPPED_TOTAL: &str = "gateway_tool_history_ids_capped_total";
/// History events that a write removed (SMA-753 D11). `reason` = `retention` (older than the retention) |
/// `cap` (past 10,000 events for one tool). Primed at 0 for both values.
pub const GATEWAY_TOOL_HISTORY_EVENTS_TRIMMED_TOTAL: &str = "gateway_tool_history_events_trimmed_total";
/// History event copies that a write could not find (SMA-867 § 6.3): an append under a reserved id
/// with no old member in a set, or a settle of an event with no body. An expiry race or an
/// eviction. No label. Primed at 0.
pub const GATEWAY_TOOL_HISTORY_EVENTS_MISSING_TOTAL: &str = "gateway_tool_history_events_missing_total";
/// History slots with no value in a decision (SMA-753 spec P7), once per call and slot. Labels
/// `part` (`floor`, `tenant`) and `reason` (`disabled`, `store`, `no_session`, `truncated`,
/// `unknown`, `retention`, `no_key`, `catalog`). All 16 pairs are primed at 0.
pub const GATEWAY_TOOL_HISTORY_SLOTS_MISSING_TOTAL: &str = "gateway_tool_history_slots_missing_total";
// Gateway tool decision log (SMA-755 § 5.9). No label carries a tool name, an org or an argument.
/// Records that the decision log accepted from the recorder (counted before the queue).
pub const GATEWAY_DECISION_LOG_RECORDED_TOTAL: &str = "gateway_decision_log_recorded_total";
/// Events that the writer put into the Redis stream.
pub const GATEWAY_DECISION_LOG_WRITTEN_TOTAL: &str = "gateway_decision_log_written_total";
/// Events that the gateway dropped; `reason` = `queue_full` | `closed` | `redis_unavailable` |
/// `write_error` | `breaker_open` | `backlog_full` | `publish_rejected` | `redis_deleted` | `shutdown`.
pub const GATEWAY_DECISION_LOG_DROPPED_TOTAL: &str = "gateway_decision_log_dropped_total";
/// Panics that a decision-log task caught and survived; `task` = `writer` | `relay`.
pub const GATEWAY_DECISION_LOG_TASK_RESTARTS_TOTAL: &str = "gateway_decision_log_task_restarts_total";
/// Events with a JetStream PubAck (the relay).
pub const GATEWAY_DECISION_LOG_PUBLISHED_TOTAL: &str = "gateway_decision_log_published_total";
/// Losses of entries of the Redis decision stream that the relays detected: a lost stream, or a return to an
/// older state (SMA-821). One per incident over all relays.
pub const GATEWAY_DECISION_LOG_REDIS_RESETS_TOTAL: &str = "gateway_decision_log_redis_resets_total";
/// An estimate of the events in the Redis losses. The estimate is the last stored `XLEN` sample. It can undercount
/// (writes after the sample) or overcount (publishes after the sample).
pub const GATEWAY_DECISION_LOG_LOST_ESTIMATE_TOTAL: &str = "gateway_decision_log_lost_estimate_total";
/// Seconds from the publish of an event to its PubAck.
pub const GATEWAY_DECISION_LOG_PUBLISH_SECONDS: &str = "gateway_decision_log_publish_seconds";
/// `XLEN` of the decision stream, sampled every 15 s by the relay.
pub const GATEWAY_DECISION_LOG_BACKLOG: &str = "gateway_decision_log_backlog";
/// Failed Redis reset checks of the relay against the NATS KV bucket `GATEWAY_DECISIONS_GEN`; `kind` = `timeout` |
/// `permission` | `no_bucket` | `redis` | `foreign_writer` | `other` (SMA-821).
pub const GATEWAY_DECISION_LOG_GENERATION_CHECK_ERRORS_TOTAL: &str = "gateway_decision_log_generation_check_errors_total";
/// Unix time in seconds of the last Redis reset that a relay of this pod detected (SMA-821). The gauge is not primed.
pub const GATEWAY_DECISION_LOG_LAST_RESET_TIMESTAMP_SECONDS: &str = "gateway_decision_log_last_reset_timestamp_seconds";
// Gateway agent call records (SMA-1044 § 10). No label carries an agent, an org or a value of the caller.
/// Records that the call record log accepted from the recorder (counted before the queue).
pub const GATEWAY_AGENT_CALL_LOG_RECORDED_TOTAL: &str = "gateway_agent_call_log_recorded_total";
/// Call record events that the writer put into the Redis stream.
pub const GATEWAY_AGENT_CALL_LOG_WRITTEN_TOTAL: &str = "gateway_agent_call_log_written_total";
/// Call record events that the gateway dropped; `reason` has the values of the decision log that apply.
pub const GATEWAY_AGENT_CALL_LOG_DROPPED_TOTAL: &str = "gateway_agent_call_log_dropped_total";
/// Panics that a task of the call lane caught and survived; `task` = `writer` | `relay`.
pub const GATEWAY_AGENT_CALL_LOG_TASK_RESTARTS_TOTAL: &str = "gateway_agent_call_log_task_restarts_total";
/// Call record events with a JetStream PubAck (the relay).
pub const GATEWAY_AGENT_CALL_LOG_PUBLISHED_TOTAL: &str = "gateway_agent_call_log_published_total";
/// Full losses of the Redis data of the call lane that the relay detected. The limits are in spec § 8.1.
pub const GATEWAY_AGENT_CALL_LOG_REDIS_RESETS_TOTAL: &str = "gateway_agent_call_log_redis_resets_total";
/// Seconds from the publish of a call record event to its PubAck.
pub const GATEWAY_AGENT_CALL_LOG_PUBLISH_SECONDS: &str = "gateway_agent_call_log_publish_seconds";
/// `XLEN` of the call record stream in Redis, sampled every 15 s by the relay.
pub const GATEWAY_AGENT_CALL_LOG_BACKLOG: &str = "gateway_agent_call_log_backlog";
/// Tenant decision trace export requests (SMA-802 § 5.7); `outcome` = `ok` | `bad_request` |
/// `denied` | `busy` | `too_many` | `timeout` | `unavailable` | `wrong_org`.
pub const GATEWAY_DECISION_TRACE_EXPORTS_TOTAL: &str = "gateway_decision_trace_exports_total";
/// MCP upstream requests that the gateway refused or did not forward (SMA-756 § 5.8, § 5.2.5); `reason` = `address` |
/// `redirect` | `cap` | `status`. A connect failure and a timeout count only under the upstream duration family.
pub const GATEWAY_MCP_UPSTREAM_REFUSALS_TOTAL: &str = "gateway_mcp_upstream_refusals_total";
/// MCP messages that the gateway classified (SMA-756 § 5.4.2, SMA-934 § 5.16); `era` = `legacy` | `modern`, `direction` =
/// `to_server` | `to_client`, `class` = `Class::as_str()` or `malformed`, `outcome` = what the gateway did. No label
/// carries a server label, a tool name, an org or a principal.
pub const GATEWAY_MCP_MESSAGES_TOTAL: &str = "gateway_mcp_messages_total";
/// Seconds from the start of one MCP upstream request to its response headers, or to its failure (SMA-756 § 5.11);
/// `outcome` = `ok` (the server answered a status that the gateway handles, 404 and 429 included) | `address` |
/// `redirect` | `status` (a 401, 403, 5xx or other status that maps to an error) | `connect` | `timeout`. The body read
/// is not in it. No label carries a server label, a tool, an org or a principal.
pub const GATEWAY_MCP_UPSTREAM_DURATION_SECONDS: &str = "gateway_mcp_upstream_duration_seconds";
/// The MCP streams that are open now (SMA-756 § 5.10), over every org and principal. Unlabelled.
pub const GATEWAY_MCP_STREAMS_OPEN: &str = "gateway_mcp_streams_open";
/// MCP tools that the gateway removed from a `tools/list` page (SMA-756 §§ 5.1.3, 5.5.2); `mode` =
/// `off` | `log_only` | `enforce` (the tenant mode of the request), `reason` = `policy` | `invalid_name`.
/// No label carries a server label, a tool, an org or a principal.
pub const GATEWAY_MCP_TOOLS_HIDDEN_TOTAL: &str = "gateway_mcp_tools_hidden_total";
/// Tool exports of `GET /mcp/{label}/tools` (SMA-756 § 5.1.4); `outcome` = `ok` | `unauthorized` | `limit` | `too_many` | `unavailable`.
/// No label carries a server label, a tool, an org or a principal.
pub const GATEWAY_MCP_TOOL_EXPORTS_TOTAL: &str = "gateway_mcp_tool_exports_total";
// Gateway usage capture (SMA-1122). The families exist only when usage is on. No label carries an
// organization, a key or a model.
/// Usage records that the capture made; `kind` = `model` | `judge`.
pub const GATEWAY_USAGE_RECORDS_TOTAL: &str = "gateway_usage_records_total";
/// Usage records that a backend accepted; `sink` = `store`.
pub const GATEWAY_USAGE_WRITTEN_TOTAL: &str = "gateway_usage_written_total";
/// Usage records that were lost; `sink` = `store`, `reason` = `queue_full` | `refusal_shed` | `system_shed` | `rejected` | `backend_panic` | `worker_dead` | `shutdown` | `loss_rejected`.
pub const GATEWAY_USAGE_DROPPED_TOTAL: &str = "gateway_usage_dropped_total";
/// Usage records that wait in the queue and in the batch of the worker; `sink` = `store`.
pub const GATEWAY_USAGE_QUEUE_DEPTH: &str = "gateway_usage_queue_depth";
/// 1 when the usage store is migrated, the last ping was good and the last write of records did not fail (SMA-1148).
pub const GATEWAY_USAGE_STORE_UP: &str = "gateway_usage_store_up";
/// Maintenance ticks of the usage store that deleted nothing because the clock of the gateway and the clock
/// of the database differ (SMA-1148).
pub const GATEWAY_USAGE_RETENTION_BLOCKED_TOTAL: &str = "gateway_usage_retention_blocked_total";
/// SMA-1158: usage reads of `UsageService`, labeled `method` and `result`.
pub const GATEWAY_USAGE_READS_TOTAL: &str = "gateway_usage_reads_total";
/// SMA-1158: the time of one usage read, labeled `method`.
pub const GATEWAY_USAGE_READ_DURATION_SECONDS: &str = "gateway_usage_read_duration_seconds";
/// Reads of the usage store whose call was gone when they ended (SMA-1158).
pub const GATEWAY_USAGE_ABANDONED_READS_TOTAL: &str = "gateway_usage_abandoned_reads_total";
/// SMA-1158: the TLS of the gRPC listener of the gateway. The families exist only with `[grpc_tls]`.
pub const GATEWAY_GRPC_TLS_CERTIFICATE_EXPIRY_TIMESTAMP_SECONDS: &str = "gateway_grpc_tls_certificate_expiry_timestamp_seconds";
pub const GATEWAY_GRPC_TLS_RELOAD_FAILURES_TOTAL: &str = "gateway_grpc_tls_reload_failures_total";
pub const GATEWAY_GRPC_TLS_HANDSHAKE_FAILURES_TOTAL: &str = "gateway_grpc_tls_handshake_failures_total";
// Agent host HTTP
pub const AGENT_HOST_HTTP_REQUESTS_TOTAL: &str = "agent_host_http_requests_total";
pub const AGENT_HOST_HTTP_REQUEST_DURATION_SECONDS: &str = "agent_host_http_request_duration_seconds";
pub const AGENT_HOST_HTTP_INFLIGHT_REQUESTS: &str = "agent_host_http_inflight_requests";
// Agent host inbox. Each series carries the label `channel` (`http` or `nats`).
/// Events stored as new rows by the one insert path.
pub const AGENT_HOST_INBOX_EVENTS_INSERTED_TOTAL: &str = "agent_host_inbox_events_inserted_total";
/// Inserts that found a stored row with the same key.
pub const AGENT_HOST_INBOX_EVENTS_DUPLICATE_TOTAL: &str = "agent_host_inbox_events_duplicate_total";
/// Duplicates whose type or data differ from the stored row.
pub const AGENT_HOST_INBOX_EVENTS_PAYLOAD_MISMATCH_TOTAL: &str = "agent_host_inbox_events_payload_mismatch_total";
/// Lease losses of the agent host. The label `operation` is one value of `LeaseLostOperation`: `heartbeat`, `claim`, `commit`, `screen_out`, `back_off`, `host_fault`, `release_after_shutdown`, `deadline`, `flush`, `compaction`, `close_thread` or `compaction_guard`.
pub const AGENT_HOST_LEASE_LOST_TOTAL: &str = "agent_host_lease_lost_total";
/// Lease takes that found an expired lease that no release ended: a crash, a kill, a lost lease, a dropped lease or a re-take by the same holder. During a rolling deploy, each lease that an older binary released counts once. No label.
pub const AGENT_HOST_LEASE_TAKEOVERS_TOTAL: &str = "agent_host_lease_takeovers_total";
/// Claims that committed with at least one event. Each claim opens one run.
pub const AGENT_HOST_CLAIMS_TOTAL: &str = "agent_host_claims_total";
/// Inbox events moved to dead. Label: `reason` (`max_attempts`: a claim moved the event after the last attempt, `claim.rs`; `screened`: the screen moved it, `run_commit/screen.rs`).
pub const AGENT_HOST_INBOX_EVENTS_DEAD_TOTAL: &str = "agent_host_inbox_events_dead_total";
/// The Unix time in seconds of the last inbox event that a claim moved to dead after the maximum attempts. A screened event does not set it. No label.
pub const AGENT_HOST_INBOX_LAST_DEAD_TIMESTAMP_SECONDS: &str = "agent_host_inbox_last_dead_timestamp_seconds";
// Agent host NATS source (spec §9.3).
/// NATS messages ended with `term` because the body does not parse.
pub const AGENT_HOST_NATS_MESSAGES_TERMINATED_TOTAL: &str = "agent_host_nats_messages_terminated_total";
/// NATS messages acked and skipped because the event does not name the inbox org (spec §9.4).
pub const AGENT_HOST_NATS_MESSAGES_TENANCY_SKIPPED_TOTAL: &str = "agent_host_nats_messages_tenancy_skipped_total";
/// NATS messages on a subject that no channel maps. Each one is a boot-check gap.
pub const AGENT_HOST_NATS_MESSAGES_UNMAPPED_TOTAL: &str = "agent_host_nats_messages_unmapped_total";
// Agent host timers and scheduler (SMA-788 spec §13).
/// Timer firings. Labels: `kind` (`follow_up` or `schedule`), `origin` (`agent` or `system`), `outcome` (`inserted` or `duplicate`).
pub const AGENT_HOST_TIMER_FIRED_TOTAL: &str = "agent_host_timer_fired_total";
/// Timer rows that a pass could not fire. Label: `class` (`permanent` or `transient`).
pub const AGENT_HOST_TIMER_FIRE_ERRORS_TOTAL: &str = "agent_host_timer_fire_errors_total";
/// Timer rows that a pass set to `failed`. Labels: `kind`, `origin`.
pub const AGENT_HOST_TIMER_FAILED_TOTAL: &str = "agent_host_timer_failed_total";
/// Buffered timer cancels that found the timer not live.
pub const AGENT_HOST_TIMER_CANCEL_NOT_ACTIVE_TOTAL: &str = "agent_host_timer_cancel_not_active_total";
/// External agents that a route answer left out. There are two causes: the row holds a word that this
/// binary does not know (SMA-1039), or the agent has a credential and the gateway does not accept a
/// sealed credential (SMA-1045). It counts one for each agent and each answer. No label.
pub const AGENT_HOST_AGENT_ROUTES_SKIPPED_TOTAL: &str = "agent_host_agent_routes_skipped_total";
/// Route change events of the writes of external agents (SMA-1175), one for each committed change and one for each credential report that changed the stored result. Label: `result` (`published`: handed to the NATS client; `dropped`: the queue was full or the client refused it; `off`: no `[nats]` section).
pub const AGENT_HOST_AGENT_ROUTE_EVENTS_TOTAL: &str = "agent_host_agent_route_events_total";
/// Report entries of a gateway about external agents (SMA-1047). Labels: `kind` (`health`, `credential` or `framework`), `result` (`applied` or `ignored`). An entry with no kind is not counted.
pub const AGENT_HOST_AGENT_OBSERVATION_REPORTS_TOTAL: &str = "agent_host_agent_observation_reports_total";
/// The age in seconds of the oldest due time of the last probe claim that returned a row (SMA-1047). No label.
pub const AGENT_HOST_AGENT_PROBE_LAG_SECONDS: &str = "agent_host_agent_probe_lag_seconds";
/// The duration of one scheduler pass, in seconds.
pub const AGENT_HOST_SCHEDULER_PASS_DURATION_SECONDS: &str = "agent_host_scheduler_pass_duration_seconds";
/// The age of the oldest due active timer after a pass, in seconds. It is 0 when nothing is due.
pub const AGENT_HOST_SCHEDULER_LAG_SECONDS: &str = "agent_host_scheduler_lag_seconds";
/// The Unix time in seconds of the last scheduler pass that finished.
pub const AGENT_HOST_SCHEDULER_LAST_PASS_TIMESTAMP_SECONDS: &str = "agent_host_scheduler_last_pass_timestamp_seconds";
/// The Unix time in seconds of the last scheduler pass whose lag read succeeded. The loop sets it
/// at its start, and after each lag read that succeeds. A failed lag read does not move it
/// (SMA-910). No label. The series exists only when `timers.enabled` is true.
pub const AGENT_HOST_SCHEDULER_LAST_SUCCESS_TIMESTAMP_SECONDS: &str = "agent_host_scheduler_last_success_timestamp_seconds";
/// The time in seconds from the `scheduled_at` of a timer to the fire that inserted its event.
/// It is recorded after the commit, and only when the fire inserted an event. Label: `kind`
/// (`follow_up` or `schedule`). The series exists only when `timers.enabled` is true.
pub const AGENT_HOST_TIMER_FIRE_LAG_SECONDS: &str = "agent_host_timer_fire_lag_seconds";
/// Calls of the timer tools. Labels: `tool`, `outcome` (`ok` or `refused`).
pub const AGENT_HOST_TIMER_TOOL_CALLS_TOTAL: &str = "agent_host_timer_tool_calls_total";
// Agent host worker run loop (SMA-790 spec §6.14).
/// Runs that ended. Label: `class` (`completed`, `stopped`, `deferred`, `waiting`, `skipped`, `deterministic`, `transient`, `host_fault`, `screened`, `discarded` or `shutdown`).
pub const AGENT_HOST_RUNS_TOTAL: &str = "agent_host_runs_total";
/// The duration of one run, from just before the claim to the end of the commit, in seconds. No label.
pub const AGENT_HOST_RUN_DURATION_SECONDS: &str = "agent_host_run_duration_seconds";
// Agent host trace export (SMA-798 spec 7.2, R10).
/// Spans that a trace exporter dropped. Labels: `exporter` (a configured name, bounded by
/// config), `reason` (`queue_full` or `shutdown`). Primed at 0 for each exporter and reason.
pub const AGENT_HOST_TRACE_SPANS_DROPPED_TOTAL: &str = "agent_host_trace_spans_dropped_total";
/// Failed trace exports. Label: `exporter` (a configured name). Primed at 0 for each exporter.
pub const AGENT_HOST_TRACE_EXPORT_FAILURES_TOTAL: &str = "agent_host_trace_export_failures_total";
/// Inbox events that the screen flagged. No label.
pub const AGENT_HOST_EVENTS_SCREENED_TOTAL: &str = "agent_host_events_screened_total";
/// Run commits that the memory store refused with a version conflict. No label.
pub const AGENT_HOST_COMMIT_MEMORY_CONFLICTS_TOTAL: &str = "agent_host_commit_memory_conflicts_total";
/// Run commits and compaction writes whose COMMIT statement failed, so the outcome is unknown.
/// No label.
pub const AGENT_HOST_COMMIT_OUTCOME_UNKNOWN_TOTAL: &str = "agent_host_commit_outcome_unknown_total";
/// Restarts of a worker of the pool. No label.
pub const AGENT_HOST_WORKER_RESTARTS_TOTAL: &str = "agent_host_worker_restarts_total";
/// A gauge: 1 while the worker pool pauses after host-wide host faults in a row, else 0. A
/// model-scoped fault does not set it (see `AGENT_HOST_WORKER_MODELS_PAUSED`). No label.
pub const AGENT_HOST_WORKER_HOST_FAULT_PAUSED: &str = "agent_host_worker_host_fault_paused";
/// A gauge: the number of models whose runs pause after model-scoped host faults in a row (spec
/// D16). No label: a model name is org data. Primed at 0.
pub const AGENT_HOST_WORKER_MODELS_PAUSED: &str = "agent_host_worker_models_paused";
/// The age in seconds of the oldest due pending event (`status = 'pending'`, `not_before <= now()`)
/// of every inbox of an active agent with a model this binary has, on the database clock, or 0 when there is
/// none. The base time is `GREATEST(received_at, not_before)`: the age is the time since the event
/// became due, so an event that comes back after a retry delay does not look old at once. An event
/// in a leased or locked inbox counts too. The inbox sampler reads it every
/// `inbox_sampler.interval_secs` (SMA-910). No label.
pub const AGENT_HOST_INBOX_LAG_SECONDS: &str = "agent_host_inbox_lag_seconds";
/// The number of `pending` events of the inboxes of an active agent with a model this binary has,
/// due or not, capped at 100001 (the sampler stops the count there). An event that a run holds
/// stays `pending` until the run commit, so it counts. The inbox sampler reads it in the same
/// statement as the lag (SMA-910). No label.
pub const AGENT_HOST_INBOX_PENDING_EVENTS: &str = "agent_host_inbox_pending_events";
/// The number of `pending` events of the inboxes whose agent is archived (SMA-852). No worker takes
/// these inboxes, so the events stay pending. The inbox sampler reads it in the same statement as
/// the lag (SMA-910). No label.
pub const AGENT_HOST_ARCHIVED_PENDING_EVENTS: &str = "agent_host_archived_pending_events";
/// The Unix time in seconds of the last inbox sample that succeeded. The sampler sets it at its
/// start, and after each read that succeeds. A failed or timed-out read does not move it (SMA-910).
/// No label.
pub const AGENT_HOST_INBOX_SAMPLER_LAST_SUCCESS_TIMESTAMP_SECONDS: &str = "agent_host_inbox_sampler_last_success_timestamp_seconds";
/// A histogram of the `attempts` of an event when it goes to `done` or `dead`. No label.
pub const AGENT_HOST_EVENT_ATTEMPTS: &str = "agent_host_event_attempts";
/// Replays of a dead inbox event that reached the store (SMA-799). One count for each call. Label:
/// `result` (see [`EventReplayResult`]). Primed at 0 for each result.
pub const AGENT_HOST_EVENT_REPLAYS_TOTAL: &str = "agent_host_event_replays_total";
/// Memory file writes of the operator API that passed the access check (SMA-799). One count for
/// each write. Labels: `action` (see [`MemoryEditAction`]) and `result` (see [`MemoryEditResult`]).
/// No label holds a path. Primed at 0 for each pair.
pub const AGENT_HOST_MEMORY_EDITS_TOTAL: &str = "agent_host_memory_edits_total";
/// Operator changes of agent timers (pause, resume, cancel). One count for each call, a refused
/// caller included (`forbidden`). Labels: `action` (see [`TimerOperatorAction`]) and `result` (see
/// [`TimerOperatorResult`]). No label holds a note, a cron text or a zone text. Primed at 0 for
/// each pair.
pub const AGENT_HOST_TIMER_OPERATOR_CHANGES_TOTAL: &str = "agent_host_timer_operator_changes_total";
// Agent host S3 memory store (SMA-829 spec §6.11). No label holds a path or a key.
/// Objects under a memory scope that a read skipped or refused. Label: `reason` (`key`, `size`,
/// `header` or `unparsable`). It counts events at each read, not distinct objects.
pub const AGENT_HOST_MEMORY_S3_SKIPPED_OBJECTS_TOTAL: &str = "agent_host_memory_s3_skipped_objects_total";
/// S3 memory change sets that were partly applied. The store may hold part of the set. No label.
pub const AGENT_HOST_MEMORY_S3_PARTIAL_APPLIES_TOTAL: &str = "agent_host_memory_s3_partial_applies_total";
/// Memory tool commands that the agent host refused. Label: `kind` (`conflict`, `cap`, `path`,
/// `sealed`, `store`).
pub const AGENT_HOST_MEMORY_REFUSALS_TOTAL: &str = "agent_host_memory_refusals_total";
// Agent host context window: the token counters and the fixed overhead of a run. No label holds an agent.
/// Input tokens of agent model calls. Labels: `kind` (`uncached`, `cache_read`, `cache_write`),
/// `phase` (`run`, `flush`, `summary`).
pub const AGENT_HOST_INPUT_TOKENS_TOTAL: &str = "agent_host_input_tokens_total";
/// Output tokens of agent model calls. Label: `phase`.
pub const AGENT_HOST_OUTPUT_TOKENS_TOTAL: &str = "agent_host_output_tokens_total";
/// The estimated fixed overhead of one run, in tokens: the instructions, the tool definitions and
/// the memory text of the run start. A histogram. No label.
pub const AGENT_HOST_RUN_OVERHEAD_TOKENS: &str = "agent_host_run_overhead_tokens";
/// The input tokens of the run phase of one run, cache reads and writes included. A histogram. No
/// label. Flush and summary tokens stay in the aggregate counters.
pub const AGENT_HOST_RUN_INPUT_TOKENS: &str = "agent_host_run_input_tokens";
/// The output tokens of the run phase of one run. A histogram. No label. Flush and summary tokens
/// stay in the aggregate counters.
pub const AGENT_HOST_RUN_OUTPUT_TOKENS: &str = "agent_host_run_output_tokens";
/// Runs whose fixed overhead is above the overhead budget of the agent. No label.
pub const AGENT_HOST_OVERHEAD_BUDGET_BREACHES_TOTAL: &str = "agent_host_overhead_budget_breaches_total";
/// Compactions of agent threads. Labels: `policy` (`summarize`, `rotate`), `outcome` (`done`,
/// `failed`, `ineffective`, `context_exceeded`, `no_memory_tool`). No label holds an agent.
pub const AGENT_HOST_COMPACTIONS_TOTAL: &str = "agent_host_compactions_total";
// Agent host outbox (SMA-792). No label holds an org, a principal, a target or a message text.
/// Outbox messages that a committed run wrote. Label: `kind` (`message` or `approval_request`).
pub const AGENT_HOST_OUTBOX_MESSAGES_TOTAL: &str = "agent_host_outbox_messages_total";
// Agent host deferred tool call approvals. No label holds a token, an org, a principal, a tool
// name or an argument.
/// Deferred tool calls that a run commit wrote as approval requests. No label.
pub const AGENT_HOST_APPROVAL_REQUESTS_TOTAL: &str = "agent_host_approval_requests_total";
/// Replies to approval requests. Label: `result` (`recorded`, `repeated`, `closed`, `expired`,
/// `forbidden` or `not_found`). Primed at 0 for each result.
pub const AGENT_HOST_APPROVAL_REPLIES_TOTAL: &str = "agent_host_approval_replies_total";
/// Approval reads and decisions refused before the token check. Label: `reason` (`client` or
/// `agent_marker`).
/// Primed at 0 for each reason.
pub const AGENT_HOST_APPROVAL_REFUSALS_TOTAL: &str = "agent_host_approval_refusals_total";
/// Approval rows that reached `resolved`, counted once each after the commit that resolved them.
/// Label: `outcome` (`executed`, `denied`, `expired`, `superseded`, `outcome_unknown`, `refused` or
/// `abandoned`). Primed at 0 for each outcome.
pub const AGENT_HOST_APPROVAL_RESOLUTIONS_TOTAL: &str = "agent_host_approval_resolutions_total";
/// The time in seconds from `created_at` to `decided_at` of an approval that a person decided
/// (approve or deny). No label.
pub const AGENT_HOST_APPROVAL_WAIT_SECONDS: &str = "agent_host_approval_wait_seconds";
/// Approval rows in the state `open`. The outbox housekeeping pass sets it. No label.
pub const AGENT_HOST_APPROVALS_OPEN: &str = "agent_host_approvals_open";
/// The age in seconds of the oldest approval row in the state `open`, by the database clock. It
/// is 0 when no row is open. The outbox housekeeping pass sets it. No label.
pub const AGENT_HOST_APPROVAL_OLDEST_OPEN_SECONDS: &str = "agent_host_approval_oldest_open_seconds";
/// Outbox messages that a committed run wrote with no delivery, because the principal has no
/// enabled channel. No label.
pub const AGENT_HOST_OUTBOX_UNDELIVERABLE_TOTAL: &str = "agent_host_outbox_undeliverable_total";
/// Run commits whose host line for `/messages/recent.md` was dropped, because a cap or a
/// conflict refused it. The messages stay queued. No label.
pub const AGENT_HOST_OUTBOX_RECENT_SKIPPED_TOTAL: &str = "agent_host_outbox_recent_skipped_total";
/// Outbox deliveries that reached a result. Labels: `kind` (`webhook`, `email`), `result` (`sent`,
/// `retry`, `dead`). `dead` counts a permanent error and an expiry by the age rule.
pub const AGENT_HOST_OUTBOX_DELIVERIES_TOTAL: &str = "agent_host_outbox_deliveries_total";
/// Channel faults of outbox sends. Labels: `kind` (`webhook`, `email`), `reason` (`auth`,
/// `target`, `secret`, `tls`, `connect`, `redirect`).
pub const AGENT_HOST_OUTBOX_CHANNEL_FAULTS_TOTAL: &str = "agent_host_outbox_channel_faults_total";
/// Outbox digests that were sent: one send of the held messages of one lane. Label: `kind`
/// (`webhook`, `email`). The send also counts once in `agent_host_outbox_deliveries_total`.
pub const AGENT_HOST_OUTBOX_DIGESTS_TOTAL: &str = "agent_host_outbox_digests_total";
/// The age in seconds of the oldest not-final outbox delivery. A gauge. Label: `kind`. It is 0
/// when no delivery of the kind is pending.
pub const AGENT_HOST_OUTBOX_OLDEST_PENDING_AGE_SECONDS: &str = "agent_host_outbox_oldest_pending_age_seconds";
/// The count of `dead` outbox deliveries. A gauge. No label.
pub const AGENT_HOST_OUTBOX_DEAD_DELIVERIES: &str = "agent_host_outbox_dead_deliveries";
/// Seconds from the base time of an outbox delivery to its recorded `sent`. A histogram. Label: `kind`. The base time is the later of the redrive time and the message creation time. It includes any delay that pacing or a digest adds later.
pub const AGENT_HOST_OUTBOX_DELIVERY_LATENCY_SECONDS: &str = "agent_host_outbox_delivery_latency_seconds";
/// The Unix time in seconds of the last outbox delivery that went to dead (a permanent result or an expiry). A gauge. No label.
pub const AGENT_HOST_OUTBOX_LAST_DEAD_TIMESTAMP_SECONDS: &str = "agent_host_outbox_last_dead_timestamp_seconds";
/// Committed full run commits, labeled by the run report. Label: `report` (`message`, `silent`).
pub const AGENT_HOST_RUN_REPORTS_TOTAL: &str = "agent_host_run_reports_total";
// Agent host tool-call permissions (SMA-793 spec §5.7). No label holds a tool name, an org or an
// argument.
/// Final decisions of agent tool calls. Labels: `decision` (`allow`, `deny`, `defer`), `tier`
/// (`read_only`, `internal_write`, `external_write`, `destructive`, or `none` for a tool that the
/// agent does not have). `defer` also counts the re-check of a call that a person approved: that
/// call runs, and its decision record is `allow` with the basis `APPROVAL`. So `defer` is not the
/// number of approval requests; `agent_host_approval_requests_total` counts them.
pub const AGENT_HOST_TOOL_DECISIONS_TOTAL: &str = "agent_host_tool_decisions_total";
/// The time of one tool-call decision, from the start of the check to the end of the record
/// write, in seconds. A histogram. No label.
pub const AGENT_HOST_TOOL_DECISION_SECONDS: &str = "agent_host_tool_decision_seconds";
/// Decision records that the agent host could not write. Each one gave a Deny. No label.
pub const AGENT_HOST_TOOL_DECISION_RECORD_FAILURES_TOTAL: &str = "agent_host_tool_decision_record_failures_total";
// The egress-proxy sidecar (SMA-921, spec §8.10). No label holds an org, a principal, a host or a
// credential id.
/// Requests through a run proxy. Label: `outcome` (the `Outcome` strings of `paigasus-egress-core`).
pub const AGENT_HOST_EGRESS_REQUESTS_TOTAL: &str = "agent_host_egress_requests_total";
/// Credentials left out of a run at registration or at a reload. Label: `reason` (`unknown_key`,
/// `auth_failed`, `invalid_binding`).
pub const AGENT_HOST_EGRESS_CREDENTIALS_SKIPPED_TOTAL: &str = "agent_host_egress_credentials_skipped_total";
/// OAuth token refreshes. Label: `outcome` (`ok`, `reused`, `invalid_grant`, `error`, `commit_failed`).
pub const AGENT_HOST_EGRESS_REFRESHES_TOTAL: &str = "agent_host_egress_refreshes_total";
/// The runs that the sidecar holds. A gauge. No label.
pub const AGENT_HOST_EGRESS_RUNS_REGISTERED: &str = "agent_host_egress_runs_registered";
/// Refused `RegisterRun` calls. Label: `reason` (`refused`, `capacity`, `store_unavailable`,
/// `bad_request`, `internal`).
pub const AGENT_HOST_EGRESS_REGISTRATION_FAILURES_TOTAL: &str = "agent_host_egress_registration_failures_total";
/// Credential rows in each state. A gauge. Label: `state`.
pub const AGENT_HOST_EGRESS_CREDENTIALS: &str = "agent_host_egress_credentials";
/// Denied-request log lines that the per-run rate limit dropped. No label.
pub const AGENT_HOST_EGRESS_LOG_LINES_DROPPED_TOTAL: &str = "agent_host_egress_log_lines_dropped_total";
/// 1 while every run of the sidecar is suspended (the store checks fail, or the re-check task
/// ended), else 0. A gauge. No label.
pub const AGENT_HOST_EGRESS_SUSPENDED: &str = "agent_host_egress_suspended";
/// The Unix time in seconds of the last refused `RegisterRun` call. A gauge. No label. It is 0
/// until the first failure. An alert reads it for a failure before the first scrape of a pod.
pub const AGENT_HOST_EGRESS_LAST_REGISTRATION_FAILURE_TIMESTAMP_SECONDS: &str = "agent_host_egress_last_registration_failure_timestamp_seconds";
/// The Unix time in seconds of the last failed OAuth token refresh (`invalid_grant`, `error` or
/// `commit_failed`). A gauge. No label. It is 0 until the first failure.
pub const AGENT_HOST_EGRESS_LAST_REFRESH_FAILURE_TIMESTAMP_SECONDS: &str = "agent_host_egress_last_refresh_failure_timestamp_seconds";
/// 1 when the sandbox of the Bash tool passed the boot probe, 0 when it failed. Exported only with
/// `[sandbox]`. A gauge. No label.
pub const AGENT_HOST_SANDBOX_AVAILABLE: &str = "agent_host_sandbox_available";
// Agent host gRPC TLS (SMA-1064). Only a replica with `[grpc_tls]` set has these series.
/// The `notAfter` of the leaf that new handshakes get, in Unix seconds.
pub const AGENT_HOST_GRPC_TLS_CERTIFICATE_EXPIRY_TIMESTAMP_SECONDS: &str = "agent_host_grpc_tls_certificate_expiry_timestamp_seconds";
/// Reload attempts that kept the old certificate.
pub const AGENT_HOST_GRPC_TLS_RELOAD_FAILURES_TOTAL: &str = "agent_host_grpc_tls_reload_failures_total";
/// Handshakes that did not complete, by `reason` (`failed`, `timeout`, `evicted`).
pub const AGENT_HOST_GRPC_TLS_HANDSHAKE_FAILURES_TOTAL: &str = "agent_host_grpc_tls_handshake_failures_total";
// IAM HTTP
pub const IAM_HTTP_REQUESTS_TOTAL: &str = "iam_http_requests_total";
pub const IAM_HTTP_REQUEST_DURATION_SECONDS: &str = "iam_http_request_duration_seconds";
pub const IAM_HTTP_INFLIGHT_REQUESTS: &str = "iam_http_inflight_requests";
// IAM gRPC
pub const IAM_GRPC_REQUESTS_TOTAL: &str = "iam_grpc_requests_total";
pub const IAM_GRPC_REQUEST_DURATION_SECONDS: &str = "iam_grpc_request_duration_seconds";
// IAM gRPC TLS (SMA-972). Only a replica with `[grpc_tls]` set has these series.
/// The `notAfter` of the leaf that new handshakes get, in Unix seconds.
pub const IAM_GRPC_TLS_CERTIFICATE_EXPIRY_TIMESTAMP_SECONDS: &str = "iam_grpc_tls_certificate_expiry_timestamp_seconds";
/// Reload attempts that kept the old certificate.
pub const IAM_GRPC_TLS_RELOAD_FAILURES_TOTAL: &str = "iam_grpc_tls_reload_failures_total";
/// Handshakes that did not complete, by `reason` (`failed`, `timeout`, `evicted`).
pub const IAM_GRPC_TLS_HANDSHAKE_FAILURES_TOTAL: &str = "iam_grpc_tls_handshake_failures_total";
// IAM authz / audit
pub const IAM_AUTHZ_DECISIONS_TOTAL: &str = "iam_authz_decisions_total";
pub const IAM_AUTHZ_POLICY_SNAPSHOT_RELOADS_TOTAL: &str = "iam_authz_policy_snapshot_reloads_total";
/// Role grants that a policy load left out, because this binary does not know their scope kind
/// (SMA-1073). One per grant and load. A later version wrote them.
pub const IAM_AUTHZ_ROLE_GRANTS_SKIPPED_TOTAL: &str = "iam_authz_role_grants_skipped_total";
/// Rewinds of a Redis authz generation counter (`iam:authz:policy_gen`/`iam:authz:entity_gen`),
/// by `counter`, `outcome` (`repaired`/`repair_failed`/`ceiling`) and `reason`
/// (`missing`/`lower`). Non-zero means a counter was observed to have **rewound** — read back
/// below what the process had already seen. `reason` says which kind: `missing` is the key
/// itself gone (most often `allkeys-*` eviction, which the RUNBOOK's `maxmemory-policy` mandate
/// exists to prevent), while `lower` is a key that still exists at a smaller value, e.g. a
/// failover to a replica carrying stale data. Only `missing` implies key loss (SMA-474).
pub const IAM_AUTHZ_GENERATION_REWINDS_TOTAL: &str = "iam_authz_generation_rewinds_total";
pub const IAM_AUDIT_RECORDS_TOTAL: &str = "iam_audit_records_total";
pub const IAM_DENIAL_AUDITS_DROPPED_TOTAL: &str = "iam_denial_audits_dropped_total";
pub const IAM_DENIAL_AUDITS_ENQUEUED_TOTAL: &str = "iam_denial_audits_enqueued_total";
/// SMA-468: a bootstrap-admin seed attempt that failed and was swallowed. `stage="list"` is
/// the pre-seed existence check, `stage="txn"` the grant+audit+event transaction. A lost
/// `policy_gen` bump is NOT counted — `PolicyGenBumper::bump` returns `()` and swallows
/// internally, so it is structurally invisible here. A low nonzero value is not necessarily
/// pathological: two concurrent first authentications by the same admin race, and the loser
/// rolls back on the unique constraint with the net state still correct.
pub const IAM_BOOTSTRAP_ADMIN_SEED_FAILURES_TOTAL: &str = "iam_bootstrap_admin_seed_failures_total";
/// SMA-698: a just-in-time provisioning attempt that IAM refused, by `defect`
/// (`missing_email` | `email_conflict`). It counts refused REQUESTS, not identities: one person
/// with a bad token makes several refused requests, because a console session makes several IAM
/// calls. The log rate limit (one `warn` line per issuer and defect in 10 s) does NOT apply to
/// this counter. A lost race between two first logins of one identity is a success and is not
/// counted. Both series are primed at zero when metrics are on
/// (`authenticate_token::prime_jit_provisioning_failures`).
pub const IAM_JIT_PROVISIONING_FAILURES_TOTAL: &str = "iam_jit_provisioning_failures_total";
/// SMA-477: one increment per starter policy per boot, labelled by what reconciliation did —
/// PLUS one `failed` increment per system ROLE reconciliation error (`bootstrap::
/// reconcile_roles`'s own `count("failed")` call). A role's successful outcome
/// (seeded/converged/unchanged) is never counted here, only its failure. `outcome` is a closed
/// set — `unchanged` | `seeded` | `adopted` | `reconciled` | `externally_modified` |
/// `stale_binary` | `orphaned` | `failed` | `operator_collision` — never derived from anything
/// caller-supplied, so it cannot mint cardinality.
///
/// `externally_modified` is the one worth alerting on: it means something other than this
/// service wrote a system-owned policy row, which boot has just reverted. `stale_binary` means
/// an older replica declined to overwrite a newer release's row — expected briefly during a
/// deploy, suspicious if it persists. `orphaned` counts system POLICY rows whose id is no longer
/// code-defined; nothing can delete those automatically — an orphaned system ROLE row is
/// WARN-logged but NOT counted here, an asymmetry with the policy half.
///
/// `operator_collision` means that boot refused to start, because an operator policy uses a
/// starter policy id. It is counted once for each such id. Alert on it: the replica does not start.
///
/// `failed` is the one label the two halves share: a starter-policy AND a system-role
/// reconciliation error both land here under the identical label, distinguishable only via the
/// accompanying ERROR log's `policy_id` vs `role_key` field, never via this metric alone.
pub const IAM_STARTER_POLICY_RECONCILES_TOTAL: &str = "iam_starter_policy_reconciles_total";
/// The tool policy re-compile job (SMA-781): one increment per set result, labeled `result`
/// (`identical`, `held_different`, `held_failed`, `conflict`, `error`). `held_*` means an admin
/// must accept or discard a held version. `error` also covers a per-set storage or decode fault
/// (SMA-781).
pub const IAM_TOOL_POLICY_RECOMPILE_RESULTS_TOTAL: &str = "iam_tool_policy_recompile_results_total";
// IAM Redis circuit breaker (SMA-476)
/// The circuit-breaker state for one Redis connection: `0` = closed (commands pass through),
/// `1` = half_open (one probe admitted), `2` = open (every command short-circuits instantly).
///
/// `role` is a CLOSED set — `authz` | `api_keys` | `jwks` — derived from a Rust enum, never from
/// anything caller-supplied, so it cannot mint cardinality.
///
/// Three attribution caveats, all consequences of how `AppState::new` shares connections rather
/// than of the breaker itself:
/// - `role="api_keys"` exists ONLY when the API-key cache holds its own connection: either
///   `authz.cache.backend = "memory"` while `api_keys.introspect_cache.backend = "redis"`, or
///   both are redis-backed with `redis_url`s that differ textually after trimming (SMA-485 D1).
///   Otherwise the API-key cache reuses the authz connection and its commands are attributed to
///   `role="authz"` — a missing `api_keys` series does NOT mean the API-key cache is idle.
///   Conversely, because the comparison is textual, two spellings of ONE endpoint produce an
///   `api_keys` series fronting the same physical Redis — see the next caveat.
/// - Two roles may front the SAME physical Redis with independent breakers, so `authz` at 0 while
///   `jwks` is at 2 does not imply two backends.
/// - Set independently by every replica — aggregate `max by (job, role)`, never `sum`.
pub const IAM_REDIS_BREAKER_STATE: &str = "iam_redis_breaker_state";
/// `1` when IAM's gRPC health for the service `""` is `SERVING`, `0` when it is `NOT_SERVING`
/// (SMA-937). `0` before the migration, `1` at `BootSlot::install`. Per-replica: aggregate
/// `min` or `max by (job)`, never `sum`.
pub const IAM_GRPC_HEALTH_SERVING: &str = "iam_grpc_health_serving";
/// One increment per circuit-breaker state transition; `to` = `closed` | `half_open` | `open`.
///
/// NOT redundant with [`IAM_REDIS_BREAKER_STATE`]. The open window is 2 s while scrapes are
/// 15–30 s apart, so a breaker that opens and re-closes between two scrapes is invisible to the
/// gauge — `changes()` over it undercounts by construction. A chronically sick backend that flaps
/// is exactly the condition worth catching early, and this counter is the only artifact that
/// survives a sub-scrape-interval state.
pub const IAM_REDIS_BREAKER_TRANSITIONS_TOTAL: &str = "iam_redis_breaker_transitions_total";
// IAM outbox relay
pub const IAM_OUTBOX_RELAY_TICKS_TOTAL: &str = "iam_outbox_relay_ticks_total";
pub const IAM_OUTBOX_RELAY_DRAINED_TOTAL: &str = "iam_outbox_relay_drained_total";
pub const IAM_OUTBOX_RELAY_PUBLISHED_TOTAL: &str = "iam_outbox_relay_published_total";
pub const IAM_OUTBOX_RELAY_PUBLISH_FAILURES_TOTAL: &str = "iam_outbox_relay_publish_failures_total";
pub const IAM_OUTBOX_RELAY_PARKED_TOTAL: &str = "iam_outbox_relay_parked_total";
pub const IAM_OUTBOX_OLDEST_UNPUBLISHED_AGE_SECONDS: &str = "iam_outbox_oldest_unpublished_age_seconds";
// IAM outbox retention + dead letters (SMA-469)
pub const IAM_OUTBOX_RETENTION_TICKS_TOTAL: &str = "iam_outbox_retention_ticks_total";
pub const IAM_OUTBOX_ROWS_DELETED_TOTAL: &str = "iam_outbox_rows_deleted_total";
/// Current parked-row count — the dead-letter backlog. Refreshed by every
/// `PgOutboxMaintainer` tick, INCLUDING when `[outbox.retention].enabled = false` (the tick
/// still runs for this gauge), so disabling deletion never blinds the backlog alert.
/// Every replica sets the same global count, so this is PER-REPLICA: aggregate it
/// `max by (job)` in alerts and dashboards, never `sum`.
pub const IAM_OUTBOX_PARKED_ROWS: &str = "iam_outbox_parked_rows";
/// Labelled `scope` = `one` | `bulk` (which `DeadLetterService` call replayed the row(s)) and
/// `beyond_dedup_window` = `true` | `false` | `unknown` (SMA-471 D4) — a CLOSED set, never
/// derived from anything caller-supplied, so it cannot mint cardinality.
///
/// `beyond_dedup_window` exists because `REPLAY_ONE_SQL` un-parks a row by its EXISTING id,
/// which `NatsEventPublisher` sends as `Nats-Msg-Id`, and JetStream only deduplicates within
/// its `duplicate_window_secs` of the row's first publish. `scope="one"` computes the label
/// from the replayed row's own `parked_at` against a constant mirroring the shipped
/// `duplicate_window_secs` default (not plumbed config — see `ASSUMED_DEDUP_WINDOW_SECS`'s doc
/// in `dead_letters.rs`): `true` means the row parked longer ago than that window, so the
/// replay may republish an event the stream already holds; `false` means it parked recently
/// enough that JetStream's dedup almost certainly still covers it — when the stream's window is
/// at least 3600s; IAM logs a WARN at startup for a narrower stream (SMA-488). `scope="bulk"` is always
/// `unknown` — `replay_matching_in` returns only a row COUNT, never the rows, so no per-row
/// `parked_at` exists to compare.
pub const IAM_OUTBOX_DEAD_LETTERS_REPLAYED_TOTAL: &str = "iam_outbox_dead_letters_replayed_total";
pub const IAM_OUTBOX_DEAD_LETTERS_DISCARDED_TOTAL: &str = "iam_outbox_dead_letters_discarded_total";
/// Relay ticks, labeled by what woke them: `notify` (a Postgres `LISTEN` notification),
/// `poll` (the `poll_interval_secs` timer) or `backlog` (SMA-489 D9's continuation after a
/// full batch that made progress).
///
/// **One increment per TICK, not per wakeup** — so
/// `sum without (source) (iam_outbox_relay_wakeups_total)` equals
/// `sum without (result) (iam_outbox_relay_ticks_total)`, an invariant the integration tests
/// assert. All three label values are primed at zero when the relay starts: a metrics-rs series
/// first appears already at 1, so an `increase()` rule could otherwise never fire on the first
/// occurrence of a label value.
pub const IAM_OUTBOX_RELAY_WAKEUPS_TOTAL: &str = "iam_outbox_relay_wakeups_total";
/// End-to-end outbox latency: `now - occurred_at` at the moment a row is successfully
/// published. **This is the only signal that proves the SMA-489 nudge is working in
/// production.** [`IAM_OUTBOX_OLDEST_UNPUBLISHED_AGE_SECONDS`] cannot: it is reset to 0 on
/// every empty tick, and the nudge makes empty ticks far more frequent.
pub const IAM_OUTBOX_PUBLISH_LAG_SECONDS: &str = "iam_outbox_publish_lag_seconds";
/// Notifications the `PgOutboxListener` actually received. Distinguishes "Postgres never
/// notified us — e.g. a transaction-mode pooler silently swallowed `LISTEN`" from "the relay
/// never observed the permit", which `iam_outbox_relay_wakeups_total{source="notify"}` alone
/// cannot (SMA-489 §1.5).
pub const IAM_OUTBOX_LISTENER_NOTIFICATIONS_TOTAL: &str = "iam_outbox_listener_notifications_total";
/// Enqueues that emitted a `pg_notify` — the write-side twin of
/// [`IAM_OUTBOX_LISTENER_NOTIFICATIONS_TOTAL`], and the control term
/// `IamOutboxNotificationsAbsent` gates on (SMA-495). It answers "was a nudge emitted at all in
/// this window", which `IAM_OUTBOX_RELAY_DRAINED_TOTAL` only ever approximated: a drain counts
/// every row the relay processes, including SMA-469 dead-letter replays, whose `REPLAY_ONE_SQL`
/// un-parks a row with a direct `UPDATE` and emits NO notification (SMA-489 D2). A replay during a
/// quiet period therefore used to satisfy that alert with a perfectly healthy listener.
///
/// **NOT 1:1 with [`IAM_OUTBOX_LISTENER_NOTIFICATIONS_TOTAL`] — do not build a ratio from the
/// pair.** Postgres collapses notifications carrying an identical channel AND payload within one
/// transaction, and this payload is always empty (SMA-489 D3), so a transaction enqueuing N events
/// increments this counter N times while delivering exactly ONE notification. The alert is
/// unaffected: it asks only `> 0` of this counter and `== 0` of the listener's, never a rate
/// comparison.
///
/// **Counted pre-commit.** The outbox writes on a transaction it RECOVERS rather than owns, so
/// there is no post-commit hook to count from; this counts *attempted* notifying enqueues and can
/// only ever over-count delivered notifications, never under-count. A rolled-back mutation
/// increments it while delivering no notification and draining no row —
/// `IamOutboxNotificationsAbsent` absorbs that through its separate `drained` term, which is why
/// that term is retained rather than replaced.
///
/// Primed at zero in `main.rs` iff `[outbox].wake_on_commit = true`, so the series means "this
/// replica is configured to nudge" and an `increase()` control can fire on the very first
/// enqueue. `[outbox].relay_enabled = false` does NOT gate it: that deployment emits and primes
/// this counter while running no relay and no listener, and the alert stays silent there anyway
/// because the listener series is absent.
pub const IAM_OUTBOX_NOTIFYING_ENQUEUES_TOTAL: &str = "iam_outbox_notifying_enqueues_total";
/// 1 when the outbox listener holds a live `LISTEN` connection, 0 otherwise.
///
/// **Per-replica, and the replicas do NOT agree** — the same caveat [`IAM_NATS_CONNECTED`]
/// carries. `max by (job)` returns 1 while any single replica is still connected, hiding
/// exactly the partial outage worth knowing about. Use `min by (job)` to ask "are all replicas
/// listening", or keep `instance` to see which one is down. Never `sum`.
pub const IAM_OUTBOX_LISTENER_CONNECTED: &str = "iam_outbox_listener_connected";
/// Successful re-establishments of the outbox listener's `LISTEN` connection. `PgOutboxListener`
/// increments this at a single site in its reconnect path, so it counts identically however the
/// loss surfaced — `try_recv() -> Ok(None)` and an `Err` both break to that one path (SMA-489).
///
/// **This counts recoveries, not failures**, which inverts the usual reading of a `_total`. A
/// listener down through a long outage increments this ONCE, on recovery — never once per failed
/// attempt — so a value that stops climbing mid-incident means "still down", and only
/// [`IAM_OUTBOX_LISTENER_CONNECTED`] separates that from "healthy and quiet". The alertable shape
/// is therefore a steadily CLIMBING value: it means Postgres is churning the listener connection,
/// and every cycle is a window in which notifications were dropped and delivery fell back to the
/// poll.
pub const IAM_OUTBOX_LISTENER_RECONNECTS_TOTAL: &str = "iam_outbox_listener_reconnects_total";
// IAM audit partition maintenance
pub const IAM_AUDIT_PARTITION_MAINTENANCE_TICKS_TOTAL: &str = "iam_audit_partition_maintenance_ticks_total";
pub const IAM_AUDIT_PARTITIONS_CREATED_TOTAL: &str = "iam_audit_partitions_created_total";
pub const IAM_AUDIT_PARTITIONS_DROPPED_TOTAL: &str = "iam_audit_partitions_dropped_total";
pub const IAM_AUDIT_DEFAULT_PARTITION_ROWS: &str = "iam_audit_default_partition_rows";
// IAM system row retirement (SMA-481)
/// Labelled `outcome` = `refused` | `blocked` | `retired` — but this is NOT one increment per
/// `SystemRetirementService::retire` call. Four outcomes return without touching this counter
/// at all: `Forbidden` (the Root-only check), `SystemImmutable` (still code-defined),
/// `NotFound`, and `NotSystemOwned` — none of them are the fleet-skew/decision-change/
/// blast-radius concerns this metric exists to page on, so they are not instrumented here.
/// `refused` fires for `FleetNotConverged` (before any transaction opens) AND for an
/// unacknowledged static-policy retirement (`NeedsAcknowledgement` — this one DOES open a
/// transaction and lock the policy row before refusing; `lock_role_in` still runs
/// unconditionally, but a static policy has no `role` row to lock, so only the policy row is
/// actually held — "refused" describes the outcome, not "never opened a transaction"). `blocked`
/// fires when surviving grants stop a retirement after a transaction opened. `retired` fires
/// once the deletes, event and audit entry all committed.
/// Retirement is a destructive, Root-only, operator-triggered action, and unlike a routine
/// reconciliation drift, nothing else alerts on it: the `audit_log` row this call also writes is
/// durable evidence, but durable is not the same as monitored — nothing polls `audit_log` for
/// this action today, so this counter is the only thing that can page anyone on it.
pub const IAM_SYSTEM_ROWS_RETIRED_TOTAL: &str = "iam_system_rows_retired_total";
// IAM NATS publisher (SMA-471)
/// Acks returned with `duplicate = true` — JetStream collapsing a relay redelivery. A rising
/// rate means publish acks are being lost and the relay is retrying. Primed at zero by
/// `NatsEventPublisher::connect` so the FIRST duplicate can satisfy an `increase() > 0` alert.
pub const IAM_NATS_PUBLISH_DUPLICATES_TOTAL: &str = "iam_nats_publish_duplicates_total";
/// Ack round-trip latency. On the critical path of a lock-holding relay transaction, so this is
/// a database-health metric as much as a broker one.
pub const IAM_NATS_PUBLISH_DURATION_SECONDS: &str = "iam_nats_publish_duration_seconds";
/// 1 when the client reports a live connection, 0 otherwise. Sampled by a BACKGROUND task, not
/// set inside `publish`: during a total outage every row eventually parks, `publish` stops being
/// called, and a publish-driven gauge would freeze exactly when it matters.
///
/// **Per-replica, and unlike [`IAM_OUTBOX_PARKED_ROWS`] the replicas do NOT agree.** That gauge
/// reports one global fact every replica computes identically, so `max by (job)` is right there.
/// This one reports each replica's own connection state, so `max by (job)` returns 1 while any
/// single replica is still connected — hiding exactly the partial outage worth paging on
/// (CodeRabbit, PR 112). Keep `instance` to see which replica is down, or use `min by (job)` to
/// ask "are all replicas connected". Never `sum`.
pub const IAM_NATS_CONNECTED: &str = "iam_nats_connected";

/// The `operation` label of `AGENT_HOST_LEASE_LOST_TOTAL`. Every lost lease is counted through
/// this type, so `ALL` lists every value that can be emitted and `prime_all` sets each series to 0.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LeaseLostOperation {
    Heartbeat,
    Claim,
    Commit,
    ScreenOut,
    BackOff,
    HostFault,
    ReleaseAfterShutdown,
    Deadline,
    Flush,
    Compaction,
    CloseThread,
    CompactionGuard,
}

impl LeaseLostOperation {
    /// Every value of the label.
    pub const ALL: [Self; 12] = [
        Self::Heartbeat,
        Self::Claim,
        Self::Commit,
        Self::ScreenOut,
        Self::BackOff,
        Self::HostFault,
        Self::ReleaseAfterShutdown,
        Self::Deadline,
        Self::Flush,
        Self::Compaction,
        Self::CloseThread,
        Self::CompactionGuard,
    ];

    /// The label value.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Heartbeat => "heartbeat",
            Self::Claim => "claim",
            Self::Commit => "commit",
            Self::ScreenOut => "screen_out",
            Self::BackOff => "back_off",
            Self::HostFault => "host_fault",
            Self::ReleaseAfterShutdown => "release_after_shutdown",
            Self::Deadline => "deadline",
            Self::Flush => "flush",
            Self::Compaction => "compaction",
            Self::CloseThread => "close_thread",
            Self::CompactionGuard => "compaction_guard",
        }
    }

    /// Counts one lost lease of this operation.
    pub fn count(self) {
        metrics::counter!(AGENT_HOST_LEASE_LOST_TOTAL, "operation" => self.as_str()).increment(1);
    }

    /// Sets the series of every operation to 0, so that the first loss of each is visible to `increase()`.
    pub fn prime_all() {
        for operation in Self::ALL {
            metrics::counter!(AGENT_HOST_LEASE_LOST_TOTAL, "operation" => operation.as_str()).increment(0);
        }
    }
}

/// The `reason` label of `AGENT_HOST_INBOX_EVENTS_DEAD_TOTAL`. Every dead inbox event is counted
/// through this type, so `ALL` lists every value that can be emitted and `prime_all` sets each series to 0.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InboxDeadReason {
    /// A claim moved the event to dead after the last attempt.
    MaxAttempts,
    /// The screen moved the event to dead.
    Screened,
}

impl InboxDeadReason {
    /// Every value of the label.
    pub const ALL: [Self; 2] = [Self::MaxAttempts, Self::Screened];

    /// The label value.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::MaxAttempts => "max_attempts",
            Self::Screened => "screened",
        }
    }

    /// Counts `n` dead events of this reason. A `MaxAttempts` count also sets the last-dead gauge
    /// to the Unix time in seconds. A `Screened` count does not. A count of 0 does nothing.
    pub fn count(self, n: u64) {
        if n == 0 {
            return;
        }
        metrics::counter!(AGENT_HOST_INBOX_EVENTS_DEAD_TOTAL, "reason" => self.as_str()).increment(n);
        if self == Self::MaxAttempts {
            let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0.0, |d| d.as_secs_f64());
            metrics::gauge!(AGENT_HOST_INBOX_LAST_DEAD_TIMESTAMP_SECONDS).set(now);
        }
    }

    /// Sets the series of every reason to 0, so that the first dead event of each is visible to `increase()`.
    pub fn prime_all() {
        for reason in Self::ALL {
            metrics::counter!(AGENT_HOST_INBOX_EVENTS_DEAD_TOTAL, "reason" => reason.as_str()).increment(0);
        }
    }
}

/// The `result` label of `AGENT_HOST_EVENT_REPLAYS_TOTAL`. A call that reaches the store counts
/// exactly one result, so `ALL` lists every value and `prime_all` sets each series to 0.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EventReplayResult {
    /// The event went back to `pending`.
    Replayed,
    /// The event was not `dead`.
    NotDead,
    /// The agent of the inbox is archived.
    Archived,
    /// The replay would end an open approval, and the caller did not confirm it.
    EndsApproval,
    /// The inbox has no event with this id.
    NotFound,
    /// The store failed.
    Error,
}

impl EventReplayResult {
    /// Every value of the label.
    pub const ALL: [Self; 6] = [Self::Replayed, Self::NotDead, Self::Archived, Self::EndsApproval, Self::NotFound, Self::Error];

    /// The label value.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Replayed => "replayed",
            Self::NotDead => "not_dead",
            Self::Archived => "archived",
            Self::EndsApproval => "ends_approval",
            Self::NotFound => "not_found",
            Self::Error => "error",
        }
    }

    /// Counts one replay with this result.
    pub fn count(self) {
        metrics::counter!(AGENT_HOST_EVENT_REPLAYS_TOTAL, "result" => self.as_str()).increment(1);
    }

    /// Sets the series of every result to 0, so that the first replay of each is visible to `increase()`.
    pub fn prime_all() {
        for result in Self::ALL {
            metrics::counter!(AGENT_HOST_EVENT_REPLAYS_TOTAL, "result" => result.as_str()).increment(0);
        }
    }
}

/// The `action` label of `AGENT_HOST_MEMORY_EDITS_TOTAL`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MemoryEditAction {
    /// A create or an update of a file.
    Put,
    /// A delete of a file.
    Delete,
}

impl MemoryEditAction {
    /// Every value of the label.
    pub const ALL: [Self; 2] = [Self::Put, Self::Delete];

    /// The label value.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Put => "put",
            Self::Delete => "delete",
        }
    }
}

/// The `result` label of `AGENT_HOST_MEMORY_EDITS_TOTAL`. A write that passed the access check
/// counts exactly one result, so `ALL` lists every value and `prime_all` sets each series to 0.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MemoryEditResult {
    /// The store applied the change.
    Done,
    /// The file has another version than the client sent, or it does not exist.
    Conflict,
    /// The request is not valid: a missing field or a broken file rule.
    Invalid,
    /// A size limit refused the change.
    Limit,
    /// The agent is archived.
    Archived,
    /// The store failed.
    Error,
}

impl MemoryEditResult {
    /// Every value of the label.
    pub const ALL: [Self; 6] = [Self::Done, Self::Conflict, Self::Invalid, Self::Limit, Self::Archived, Self::Error];

    /// The label value.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Done => "done",
            Self::Conflict => "conflict",
            Self::Invalid => "invalid",
            Self::Limit => "limit",
            Self::Archived => "archived",
            Self::Error => "error",
        }
    }

    /// Counts one write with this result.
    pub fn count(self, action: MemoryEditAction) {
        metrics::counter!(AGENT_HOST_MEMORY_EDITS_TOTAL, "action" => action.as_str(), "result" => self.as_str()).increment(1);
    }

    /// Sets the series of every action and result to 0 (12 series), so that the first write of
    /// each kind is visible to `increase()`.
    pub fn prime_all() {
        for action in MemoryEditAction::ALL {
            for result in Self::ALL {
                metrics::counter!(AGENT_HOST_MEMORY_EDITS_TOTAL, "action" => action.as_str(), "result" => result.as_str()).increment(0);
            }
        }
    }
}

/// The `action` label of `AGENT_HOST_TIMER_OPERATOR_CHANGES_TOTAL`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TimerOperatorAction {
    /// A pause of an active timer.
    Pause,
    /// A resume of a paused timer.
    Resume,
    /// A cancel of a live timer.
    Cancel,
}

impl TimerOperatorAction {
    /// Every value of the label.
    pub const ALL: [Self; 3] = [Self::Pause, Self::Resume, Self::Cancel];

    /// The label value.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Pause => "pause",
            Self::Resume => "resume",
            Self::Cancel => "cancel",
        }
    }
}

/// The `result` label of `AGENT_HOST_TIMER_OPERATOR_CHANGES_TOTAL`. Each call counts exactly one
/// result, so `ALL` lists every value and `prime_all` sets each series to 0.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TimerOperatorResult {
    /// The store changed the timer.
    Changed,
    /// The timer is not in a status that allows the change.
    NotActive,
    /// The timer does not exist.
    NotFound,
    /// The agent is archived.
    Archived,
    /// The access rule refused the caller (an API key, a caller with no right, or an unknown
    /// inbox).
    Forbidden,
    /// The store failed.
    Error,
}

impl TimerOperatorResult {
    /// Every value of the label.
    pub const ALL: [Self; 6] = [Self::Changed, Self::NotActive, Self::NotFound, Self::Archived, Self::Forbidden, Self::Error];

    /// The label value.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Changed => "changed",
            Self::NotActive => "not_active",
            Self::NotFound => "not_found",
            Self::Archived => "archived",
            Self::Forbidden => "forbidden",
            Self::Error => "error",
        }
    }

    /// Counts one change with this result.
    pub fn count(self, action: TimerOperatorAction) {
        metrics::counter!(AGENT_HOST_TIMER_OPERATOR_CHANGES_TOTAL, "action" => action.as_str(), "result" => self.as_str()).increment(1);
    }

    /// Sets the series of every action and result to 0 (18 series), so that the first change of
    /// each kind is visible to `increase()`.
    pub fn prime_all() {
        for action in TimerOperatorAction::ALL {
            for result in Self::ALL {
                metrics::counter!(AGENT_HOST_TIMER_OPERATOR_CHANGES_TOTAL, "action" => action.as_str(), "result" => result.as_str()).increment(0);
            }
        }
    }
}

/// Every metric family this workspace emits — the drift test (`tests/drift.rs`) extracts every
/// `iam_`/`gateway_`/`agent_host_`-prefixed identifier from the committed dashboard/rule `expr`s, strips a
/// trailing `_bucket`/`_sum`/`_count` histogram/summary suffix, and asserts each one is in `ALL`.
/// Label keys, PromQL function/keyword tokens, and template vars never match the prefix filter,
/// so they need no separate allowlist.
pub const ALL: &[&str] = &[
    AGENT_HOST_HTTP_REQUESTS_TOTAL,
    AGENT_HOST_HTTP_REQUEST_DURATION_SECONDS,
    AGENT_HOST_HTTP_INFLIGHT_REQUESTS,
    AGENT_HOST_INBOX_EVENTS_INSERTED_TOTAL,
    AGENT_HOST_INBOX_EVENTS_DUPLICATE_TOTAL,
    AGENT_HOST_INBOX_EVENTS_PAYLOAD_MISMATCH_TOTAL,
    AGENT_HOST_LEASE_LOST_TOTAL,
    AGENT_HOST_LEASE_TAKEOVERS_TOTAL,
    AGENT_HOST_CLAIMS_TOTAL,
    AGENT_HOST_INBOX_EVENTS_DEAD_TOTAL,
    AGENT_HOST_INBOX_LAST_DEAD_TIMESTAMP_SECONDS,
    AGENT_HOST_NATS_MESSAGES_TERMINATED_TOTAL,
    AGENT_HOST_NATS_MESSAGES_TENANCY_SKIPPED_TOTAL,
    AGENT_HOST_NATS_MESSAGES_UNMAPPED_TOTAL,
    AGENT_HOST_TIMER_FIRED_TOTAL,
    AGENT_HOST_TIMER_FIRE_ERRORS_TOTAL,
    AGENT_HOST_TIMER_FAILED_TOTAL,
    AGENT_HOST_TIMER_CANCEL_NOT_ACTIVE_TOTAL,
    AGENT_HOST_SCHEDULER_PASS_DURATION_SECONDS,
    AGENT_HOST_SCHEDULER_LAG_SECONDS,
    AGENT_HOST_SCHEDULER_LAST_PASS_TIMESTAMP_SECONDS,
    AGENT_HOST_SCHEDULER_LAST_SUCCESS_TIMESTAMP_SECONDS,
    AGENT_HOST_TIMER_FIRE_LAG_SECONDS,
    AGENT_HOST_TIMER_TOOL_CALLS_TOTAL,
    AGENT_HOST_RUNS_TOTAL,
    AGENT_HOST_RUN_DURATION_SECONDS,
    AGENT_HOST_TRACE_SPANS_DROPPED_TOTAL,
    AGENT_HOST_TRACE_EXPORT_FAILURES_TOTAL,
    AGENT_HOST_EVENTS_SCREENED_TOTAL,
    AGENT_HOST_COMMIT_MEMORY_CONFLICTS_TOTAL,
    AGENT_HOST_COMMIT_OUTCOME_UNKNOWN_TOTAL,
    AGENT_HOST_WORKER_RESTARTS_TOTAL,
    AGENT_HOST_WORKER_HOST_FAULT_PAUSED,
    AGENT_HOST_WORKER_MODELS_PAUSED,
    AGENT_HOST_INBOX_LAG_SECONDS,
    AGENT_HOST_INBOX_PENDING_EVENTS,
    AGENT_HOST_ARCHIVED_PENDING_EVENTS,
    AGENT_HOST_INBOX_SAMPLER_LAST_SUCCESS_TIMESTAMP_SECONDS,
    AGENT_HOST_EVENT_ATTEMPTS,
    AGENT_HOST_EVENT_REPLAYS_TOTAL,
    AGENT_HOST_MEMORY_EDITS_TOTAL,
    AGENT_HOST_TIMER_OPERATOR_CHANGES_TOTAL,
    AGENT_HOST_MEMORY_S3_SKIPPED_OBJECTS_TOTAL,
    AGENT_HOST_MEMORY_S3_PARTIAL_APPLIES_TOTAL,
    AGENT_HOST_MEMORY_REFUSALS_TOTAL,
    AGENT_HOST_INPUT_TOKENS_TOTAL,
    AGENT_HOST_OUTPUT_TOKENS_TOTAL,
    AGENT_HOST_RUN_OVERHEAD_TOKENS,
    AGENT_HOST_RUN_INPUT_TOKENS,
    AGENT_HOST_RUN_OUTPUT_TOKENS,
    AGENT_HOST_OVERHEAD_BUDGET_BREACHES_TOTAL,
    AGENT_HOST_COMPACTIONS_TOTAL,
    AGENT_HOST_OUTBOX_MESSAGES_TOTAL,
    AGENT_HOST_OUTBOX_UNDELIVERABLE_TOTAL,
    AGENT_HOST_OUTBOX_RECENT_SKIPPED_TOTAL,
    AGENT_HOST_OUTBOX_DELIVERIES_TOTAL,
    AGENT_HOST_OUTBOX_CHANNEL_FAULTS_TOTAL,
    AGENT_HOST_OUTBOX_DIGESTS_TOTAL,
    AGENT_HOST_OUTBOX_OLDEST_PENDING_AGE_SECONDS,
    AGENT_HOST_OUTBOX_DEAD_DELIVERIES,
    AGENT_HOST_OUTBOX_DELIVERY_LATENCY_SECONDS,
    AGENT_HOST_OUTBOX_LAST_DEAD_TIMESTAMP_SECONDS,
    AGENT_HOST_RUN_REPORTS_TOTAL,
    AGENT_HOST_APPROVAL_REQUESTS_TOTAL,
    AGENT_HOST_APPROVAL_REPLIES_TOTAL,
    AGENT_HOST_APPROVAL_REFUSALS_TOTAL,
    AGENT_HOST_APPROVAL_RESOLUTIONS_TOTAL,
    AGENT_HOST_APPROVAL_WAIT_SECONDS,
    AGENT_HOST_APPROVALS_OPEN,
    AGENT_HOST_APPROVAL_OLDEST_OPEN_SECONDS,
    AGENT_HOST_TOOL_DECISIONS_TOTAL,
    AGENT_HOST_TOOL_DECISION_SECONDS,
    AGENT_HOST_TOOL_DECISION_RECORD_FAILURES_TOTAL,
    AGENT_HOST_EGRESS_REQUESTS_TOTAL,
    AGENT_HOST_EGRESS_CREDENTIALS_SKIPPED_TOTAL,
    AGENT_HOST_EGRESS_REFRESHES_TOTAL,
    AGENT_HOST_EGRESS_RUNS_REGISTERED,
    AGENT_HOST_EGRESS_REGISTRATION_FAILURES_TOTAL,
    AGENT_HOST_EGRESS_CREDENTIALS,
    AGENT_HOST_EGRESS_LOG_LINES_DROPPED_TOTAL,
    AGENT_HOST_EGRESS_SUSPENDED,
    AGENT_HOST_EGRESS_LAST_REGISTRATION_FAILURE_TIMESTAMP_SECONDS,
    AGENT_HOST_EGRESS_LAST_REFRESH_FAILURE_TIMESTAMP_SECONDS,
    AGENT_HOST_AGENT_ROUTES_SKIPPED_TOTAL,
    AGENT_HOST_AGENT_ROUTE_EVENTS_TOTAL,
    AGENT_HOST_AGENT_OBSERVATION_REPORTS_TOTAL,
    AGENT_HOST_AGENT_PROBE_LAG_SECONDS,
    AGENT_HOST_SANDBOX_AVAILABLE,
    AGENT_HOST_GRPC_TLS_CERTIFICATE_EXPIRY_TIMESTAMP_SECONDS,
    AGENT_HOST_GRPC_TLS_RELOAD_FAILURES_TOTAL,
    AGENT_HOST_GRPC_TLS_HANDSHAKE_FAILURES_TOTAL,
    GATEWAY_HTTP_REQUESTS_TOTAL,
    GATEWAY_HTTP_REQUEST_DURATION_SECONDS,
    GATEWAY_HTTP_INFLIGHT_REQUESTS,
    GATEWAY_IAM_CALLS_TOTAL,
    GATEWAY_IAM_CALL_DURATION_SECONDS,
    GATEWAY_UPSTREAM_REQUESTS_TOTAL,
    GATEWAY_UPSTREAM_REQUEST_DURATION_SECONDS,
    GATEWAY_LIMIT_REFUSALS_TOTAL,
    GATEWAY_TOKENS_CHARGED_TOTAL,
    GATEWAY_CACHE_TOKENS_TOTAL,
    GATEWAY_LIMIT_UNSCOPED_REQUESTS_TOTAL,
    GATEWAY_LIMIT_STORE_UNAVAILABLE_TOTAL,
    GATEWAY_LIMIT_CHARGES_DROPPED_TOTAL,
    GATEWAY_REDIS_BREAKER_STATE,
    GATEWAY_REDIS_BREAKER_TRANSITIONS_TOTAL,
    GATEWAY_TOOL_INTERCEPTION_RECORDS_DROPPED_TOTAL,
    GATEWAY_TOOL_INTERCEPTION_DECISIONS_TOTAL,
    GATEWAY_TOOL_INTERCEPTION_ON_FAILURE_TOTAL,
    GATEWAY_TOOL_INTERCEPTION_HOLD_SECONDS,
    GATEWAY_TOOL_POLICY_CACHE_LOADS_TOTAL,
    GATEWAY_TOOL_POLICY_LOAD_SECONDS,
    GATEWAY_TOOL_POLICY_COMPILE_SECONDS,
    GATEWAY_TOOL_POLICY_STALE_ENTRIES,
    GATEWAY_TOOL_POLICY_EVICTIONS_TOTAL,
    GATEWAY_TOOL_POLICY_REFRESH_ERRORS_TOTAL,
    GATEWAY_TOOL_POLICY_DECISIONS_TOTAL,
    GATEWAY_TOOL_POLICY_REQUEST_REFUSALS_TOTAL,
    GATEWAY_TOOL_POLICY_OVERHEAD_SECONDS,
    GATEWAY_TOOL_POLICY_NATS_INVALIDATIONS_TOTAL,
    GATEWAY_TOOL_POLICY_NATS_CONNECTED,
    GATEWAY_TOOL_POLICY_FINDINGS_TOTAL,
    GATEWAY_TOOL_POLICY_DETECTOR_SECONDS,
    GATEWAY_TOOL_POLICY_WEBHOOK_FAILURES_TOTAL,
    GATEWAY_TOOL_POLICY_JUDGE_CALLS_TOTAL,
    GATEWAY_TOOL_POLICY_JUDGE_TOKENS_TOTAL,
    GATEWAY_AGENT_SCREEN_JUDGE_BUDGET_SKIPS_TOTAL,
    GATEWAY_AGENT_CREDENTIAL_OPEN_FAILURES_TOTAL,
    GATEWAY_MODEL_CREDENTIAL_OPEN_FAILURES_TOTAL,
    GATEWAY_MODEL_CREDENTIAL_TESTS_TOTAL,
    GATEWAY_MODEL_ROUTE_LOOKUPS_TOTAL,
    GATEWAY_AGENT_ROUTE_LOADS_TOTAL,
    GATEWAY_AGENT_ROUTE_PULLS_TOTAL,
    GATEWAY_AGENT_ROUTE_EVENTS_TOTAL,
    GATEWAY_AGENT_ROUTES_VERIFIED_AGE_SECONDS,
    GATEWAY_AGENT_ROUTES_BEHIND,
    GATEWAY_AGENT_ROUTES_OLDEST_ENTRY_AGE_SECONDS,
    GATEWAY_AGENT_RUNS_TOTAL,
    GATEWAY_AGENT_RUN_DURATION_SECONDS,
    GATEWAY_AGENT_STREAMS_OPEN,
    GATEWAY_AGENT_EVENTS_TOTAL,
    GATEWAY_AGENT_PROBES_TOTAL,
    GATEWAY_AGENT_PROBE_WORKER_PAUSES_TOTAL,
    GATEWAY_AGENT_PROBE_DURATION_SECONDS,
    GATEWAY_AGENT_PROBE_CLAIMS_TOTAL,
    GATEWAY_AGENT_OBSERVATION_REPORTS_TOTAL,
    GATEWAY_TOOL_HISTORY_STORE_ERRORS_TOTAL,
    GATEWAY_TOOL_HISTORY_IDS_CAPPED_TOTAL,
    GATEWAY_TOOL_HISTORY_EVENTS_TRIMMED_TOTAL,
    GATEWAY_TOOL_HISTORY_EVENTS_MISSING_TOTAL,
    GATEWAY_TOOL_HISTORY_SLOTS_MISSING_TOTAL,
    GATEWAY_DECISION_LOG_RECORDED_TOTAL,
    GATEWAY_DECISION_LOG_WRITTEN_TOTAL,
    GATEWAY_DECISION_LOG_DROPPED_TOTAL,
    GATEWAY_DECISION_LOG_TASK_RESTARTS_TOTAL,
    GATEWAY_DECISION_LOG_PUBLISHED_TOTAL,
    GATEWAY_DECISION_LOG_REDIS_RESETS_TOTAL,
    GATEWAY_DECISION_LOG_LOST_ESTIMATE_TOTAL,
    GATEWAY_DECISION_LOG_PUBLISH_SECONDS,
    GATEWAY_DECISION_LOG_BACKLOG,
    GATEWAY_DECISION_LOG_GENERATION_CHECK_ERRORS_TOTAL,
    GATEWAY_DECISION_LOG_LAST_RESET_TIMESTAMP_SECONDS,
    GATEWAY_AGENT_CALL_LOG_RECORDED_TOTAL,
    GATEWAY_AGENT_CALL_LOG_WRITTEN_TOTAL,
    GATEWAY_AGENT_CALL_LOG_DROPPED_TOTAL,
    GATEWAY_AGENT_CALL_LOG_TASK_RESTARTS_TOTAL,
    GATEWAY_AGENT_CALL_LOG_PUBLISHED_TOTAL,
    GATEWAY_AGENT_CALL_LOG_REDIS_RESETS_TOTAL,
    GATEWAY_AGENT_CALL_LOG_PUBLISH_SECONDS,
    GATEWAY_AGENT_CALL_LOG_BACKLOG,
    GATEWAY_DECISION_TRACE_EXPORTS_TOTAL,
    GATEWAY_MCP_UPSTREAM_REFUSALS_TOTAL,
    GATEWAY_MCP_MESSAGES_TOTAL,
    GATEWAY_MCP_UPSTREAM_DURATION_SECONDS,
    GATEWAY_MCP_STREAMS_OPEN,
    GATEWAY_MCP_TOOLS_HIDDEN_TOTAL,
    GATEWAY_MCP_TOOL_EXPORTS_TOTAL,
    GATEWAY_USAGE_RECORDS_TOTAL,
    GATEWAY_USAGE_WRITTEN_TOTAL,
    GATEWAY_USAGE_DROPPED_TOTAL,
    GATEWAY_USAGE_QUEUE_DEPTH,
    GATEWAY_USAGE_STORE_UP,
    GATEWAY_USAGE_RETENTION_BLOCKED_TOTAL,
    GATEWAY_USAGE_READS_TOTAL,
    GATEWAY_USAGE_READ_DURATION_SECONDS,
    GATEWAY_USAGE_ABANDONED_READS_TOTAL,
    GATEWAY_GRPC_TLS_CERTIFICATE_EXPIRY_TIMESTAMP_SECONDS,
    GATEWAY_GRPC_TLS_RELOAD_FAILURES_TOTAL,
    GATEWAY_GRPC_TLS_HANDSHAKE_FAILURES_TOTAL,
    IAM_HTTP_REQUESTS_TOTAL,
    IAM_HTTP_REQUEST_DURATION_SECONDS,
    IAM_HTTP_INFLIGHT_REQUESTS,
    IAM_GRPC_REQUESTS_TOTAL,
    IAM_GRPC_REQUEST_DURATION_SECONDS,
    IAM_GRPC_TLS_CERTIFICATE_EXPIRY_TIMESTAMP_SECONDS,
    IAM_GRPC_TLS_RELOAD_FAILURES_TOTAL,
    IAM_GRPC_TLS_HANDSHAKE_FAILURES_TOTAL,
    IAM_AUTHZ_DECISIONS_TOTAL,
    IAM_AUTHZ_POLICY_SNAPSHOT_RELOADS_TOTAL,
    IAM_AUTHZ_ROLE_GRANTS_SKIPPED_TOTAL,
    IAM_AUTHZ_GENERATION_REWINDS_TOTAL,
    IAM_REDIS_BREAKER_STATE,
    IAM_GRPC_HEALTH_SERVING,
    IAM_REDIS_BREAKER_TRANSITIONS_TOTAL,
    IAM_AUDIT_RECORDS_TOTAL,
    IAM_DENIAL_AUDITS_DROPPED_TOTAL,
    IAM_DENIAL_AUDITS_ENQUEUED_TOTAL,
    IAM_BOOTSTRAP_ADMIN_SEED_FAILURES_TOTAL,
    IAM_JIT_PROVISIONING_FAILURES_TOTAL,
    IAM_STARTER_POLICY_RECONCILES_TOTAL,
    IAM_TOOL_POLICY_RECOMPILE_RESULTS_TOTAL,
    IAM_OUTBOX_RELAY_TICKS_TOTAL,
    IAM_OUTBOX_RELAY_DRAINED_TOTAL,
    IAM_OUTBOX_RELAY_PUBLISHED_TOTAL,
    IAM_OUTBOX_RELAY_PUBLISH_FAILURES_TOTAL,
    IAM_OUTBOX_RELAY_PARKED_TOTAL,
    IAM_OUTBOX_OLDEST_UNPUBLISHED_AGE_SECONDS,
    IAM_OUTBOX_RETENTION_TICKS_TOTAL,
    IAM_OUTBOX_ROWS_DELETED_TOTAL,
    IAM_OUTBOX_PARKED_ROWS,
    IAM_OUTBOX_DEAD_LETTERS_REPLAYED_TOTAL,
    IAM_OUTBOX_DEAD_LETTERS_DISCARDED_TOTAL,
    IAM_OUTBOX_RELAY_WAKEUPS_TOTAL,
    IAM_OUTBOX_PUBLISH_LAG_SECONDS,
    IAM_OUTBOX_LISTENER_NOTIFICATIONS_TOTAL,
    IAM_OUTBOX_NOTIFYING_ENQUEUES_TOTAL,
    IAM_OUTBOX_LISTENER_CONNECTED,
    IAM_OUTBOX_LISTENER_RECONNECTS_TOTAL,
    IAM_AUDIT_PARTITION_MAINTENANCE_TICKS_TOTAL,
    IAM_AUDIT_PARTITIONS_CREATED_TOTAL,
    IAM_AUDIT_PARTITIONS_DROPPED_TOTAL,
    IAM_AUDIT_DEFAULT_PARTITION_ROWS,
    IAM_SYSTEM_ROWS_RETIRED_TOTAL,
    IAM_NATS_PUBLISH_DUPLICATES_TOTAL,
    IAM_NATS_PUBLISH_DURATION_SECONDS,
    IAM_NATS_CONNECTED,
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_agent_host_context_families_are_registered() {
        for name in [
            AGENT_HOST_INPUT_TOKENS_TOTAL,
            AGENT_HOST_OUTPUT_TOKENS_TOTAL,
            AGENT_HOST_RUN_OVERHEAD_TOKENS,
            AGENT_HOST_RUN_INPUT_TOKENS,
            AGENT_HOST_RUN_OUTPUT_TOKENS,
            AGENT_HOST_OVERHEAD_BUDGET_BREACHES_TOTAL,
            AGENT_HOST_COMPACTIONS_TOTAL,
        ] {
            assert!(ALL.contains(&name), "{name} is missing from ALL");
        }
    }

    #[test]
    fn the_agent_host_outbox_families_are_registered() {
        for name in [
            AGENT_HOST_OUTBOX_MESSAGES_TOTAL,
            AGENT_HOST_OUTBOX_UNDELIVERABLE_TOTAL,
            AGENT_HOST_OUTBOX_RECENT_SKIPPED_TOTAL,
            AGENT_HOST_OUTBOX_DELIVERIES_TOTAL,
            AGENT_HOST_OUTBOX_CHANNEL_FAULTS_TOTAL,
            AGENT_HOST_OUTBOX_DIGESTS_TOTAL,
            AGENT_HOST_OUTBOX_OLDEST_PENDING_AGE_SECONDS,
            AGENT_HOST_OUTBOX_DEAD_DELIVERIES,
            AGENT_HOST_OUTBOX_DELIVERY_LATENCY_SECONDS,
            AGENT_HOST_OUTBOX_LAST_DEAD_TIMESTAMP_SECONDS,
            AGENT_HOST_RUN_REPORTS_TOTAL,
        ] {
            assert!(ALL.contains(&name), "{name} is missing from ALL");
        }
    }

    #[test]
    fn the_agent_host_approval_families_are_registered() {
        for name in [
            AGENT_HOST_APPROVAL_REQUESTS_TOTAL,
            AGENT_HOST_APPROVAL_REPLIES_TOTAL,
            AGENT_HOST_APPROVAL_REFUSALS_TOTAL,
            AGENT_HOST_APPROVAL_RESOLUTIONS_TOTAL,
            AGENT_HOST_APPROVAL_WAIT_SECONDS,
            AGENT_HOST_APPROVALS_OPEN,
            AGENT_HOST_APPROVAL_OLDEST_OPEN_SECONDS,
        ] {
            assert!(ALL.contains(&name), "{name} is missing from ALL");
        }
    }

    #[test]
    fn the_agent_host_egress_families_are_registered() {
        for name in [
            AGENT_HOST_EGRESS_REQUESTS_TOTAL,
            AGENT_HOST_EGRESS_CREDENTIALS_SKIPPED_TOTAL,
            AGENT_HOST_EGRESS_REFRESHES_TOTAL,
            AGENT_HOST_EGRESS_RUNS_REGISTERED,
            AGENT_HOST_EGRESS_REGISTRATION_FAILURES_TOTAL,
            AGENT_HOST_EGRESS_CREDENTIALS,
            AGENT_HOST_EGRESS_LOG_LINES_DROPPED_TOTAL,
            AGENT_HOST_EGRESS_SUSPENDED,
            AGENT_HOST_EGRESS_LAST_REGISTRATION_FAILURE_TIMESTAMP_SECONDS,
            AGENT_HOST_EGRESS_LAST_REFRESH_FAILURE_TIMESTAMP_SECONDS,
        ] {
            assert!(ALL.contains(&name), "{name} is missing from ALL");
        }
    }

    #[test]
    fn the_agent_host_sandbox_family_is_registered() {
        assert_eq!(AGENT_HOST_SANDBOX_AVAILABLE, "agent_host_sandbox_available");
        assert!(ALL.contains(&AGENT_HOST_SANDBOX_AVAILABLE), "the sandbox gauge is missing from ALL");
    }

    #[test]
    fn the_agent_host_agent_routes_family_is_registered() {
        assert!(ALL.contains(&AGENT_HOST_AGENT_ROUTES_SKIPPED_TOTAL), "the counter is missing from ALL");
    }

    #[test]
    fn the_agent_host_agent_observation_families_are_registered() {
        for name in [AGENT_HOST_AGENT_OBSERVATION_REPORTS_TOTAL, AGENT_HOST_AGENT_PROBE_LAG_SECONDS] {
            assert!(ALL.contains(&name), "{name} is missing from ALL");
        }
    }

    #[test]
    fn the_agent_host_tool_decision_families_are_registered() {
        for name in [AGENT_HOST_TOOL_DECISIONS_TOTAL, AGENT_HOST_TOOL_DECISION_SECONDS, AGENT_HOST_TOOL_DECISION_RECORD_FAILURES_TOTAL] {
            assert!(ALL.contains(&name), "{name} is missing from ALL");
        }
    }

    #[test]
    fn the_agent_host_timer_families_are_registered() {
        for name in [
            AGENT_HOST_TIMER_FIRED_TOTAL,
            AGENT_HOST_TIMER_FIRE_ERRORS_TOTAL,
            AGENT_HOST_TIMER_FAILED_TOTAL,
            AGENT_HOST_TIMER_CANCEL_NOT_ACTIVE_TOTAL,
            AGENT_HOST_SCHEDULER_PASS_DURATION_SECONDS,
            AGENT_HOST_SCHEDULER_LAG_SECONDS,
            AGENT_HOST_SCHEDULER_LAST_PASS_TIMESTAMP_SECONDS,
            AGENT_HOST_SCHEDULER_LAST_SUCCESS_TIMESTAMP_SECONDS,
            AGENT_HOST_TIMER_FIRE_LAG_SECONDS,
            AGENT_HOST_TIMER_TOOL_CALLS_TOTAL,
        ] {
            assert!(ALL.contains(&name), "{name} is missing from ALL");
        }
    }

    #[test]
    fn the_agent_host_worker_families_are_registered() {
        for name in [
            AGENT_HOST_RUNS_TOTAL,
            AGENT_HOST_RUN_DURATION_SECONDS,
            AGENT_HOST_EVENTS_SCREENED_TOTAL,
            AGENT_HOST_COMMIT_MEMORY_CONFLICTS_TOTAL,
            AGENT_HOST_COMMIT_OUTCOME_UNKNOWN_TOTAL,
            AGENT_HOST_WORKER_RESTARTS_TOTAL,
            AGENT_HOST_WORKER_HOST_FAULT_PAUSED,
            AGENT_HOST_WORKER_MODELS_PAUSED,
            AGENT_HOST_INBOX_LAG_SECONDS,
            AGENT_HOST_INBOX_PENDING_EVENTS,
            AGENT_HOST_ARCHIVED_PENDING_EVENTS,
            AGENT_HOST_INBOX_SAMPLER_LAST_SUCCESS_TIMESTAMP_SECONDS,
            AGENT_HOST_EVENT_ATTEMPTS,
        ] {
            assert!(ALL.contains(&name), "{name} is missing from ALL");
        }
    }

    #[test]
    fn the_agent_host_trace_export_families_are_registered() {
        assert_eq!(AGENT_HOST_TRACE_SPANS_DROPPED_TOTAL, "agent_host_trace_spans_dropped_total");
        assert_eq!(AGENT_HOST_TRACE_EXPORT_FAILURES_TOTAL, "agent_host_trace_export_failures_total");
        for name in [AGENT_HOST_TRACE_SPANS_DROPPED_TOTAL, AGENT_HOST_TRACE_EXPORT_FAILURES_TOTAL] {
            assert!(ALL.contains(&name), "{name} is missing from ALL");
        }
    }

    #[test]
    fn the_agent_host_memory_s3_families_are_registered() {
        assert!(ALL.contains(&AGENT_HOST_MEMORY_S3_SKIPPED_OBJECTS_TOTAL), "the S3 skipped counter is missing from ALL");
        assert!(ALL.contains(&AGENT_HOST_MEMORY_S3_PARTIAL_APPLIES_TOTAL), "the S3 partial counter is missing from ALL");
        assert!(ALL.contains(&AGENT_HOST_MEMORY_REFUSALS_TOTAL), "the memory refusals counter is missing from ALL");
    }

    #[test]
    fn the_gateway_limit_families_are_registered() {
        for name in [
            GATEWAY_LIMIT_REFUSALS_TOTAL,
            GATEWAY_TOKENS_CHARGED_TOTAL,
            GATEWAY_CACHE_TOKENS_TOTAL,
            GATEWAY_LIMIT_UNSCOPED_REQUESTS_TOTAL,
            GATEWAY_LIMIT_STORE_UNAVAILABLE_TOTAL,
            GATEWAY_LIMIT_CHARGES_DROPPED_TOTAL,
            GATEWAY_REDIS_BREAKER_STATE,
            GATEWAY_REDIS_BREAKER_TRANSITIONS_TOTAL,
        ] {
            assert!(ALL.contains(&name), "{name} is missing from ALL");
        }
    }

    #[test]
    fn the_gateway_tool_interception_families_are_registered() {
        for name in [
            GATEWAY_TOOL_INTERCEPTION_RECORDS_DROPPED_TOTAL,
            GATEWAY_TOOL_INTERCEPTION_DECISIONS_TOTAL,
            GATEWAY_TOOL_INTERCEPTION_ON_FAILURE_TOTAL,
            GATEWAY_TOOL_INTERCEPTION_HOLD_SECONDS,
        ] {
            assert!(ALL.contains(&name), "{name} is missing from ALL");
        }
    }

    #[test]
    fn the_gateway_tool_policy_cache_families_are_registered() {
        for name in [
            GATEWAY_TOOL_POLICY_CACHE_LOADS_TOTAL,
            GATEWAY_TOOL_POLICY_LOAD_SECONDS,
            GATEWAY_TOOL_POLICY_COMPILE_SECONDS,
            GATEWAY_TOOL_POLICY_STALE_ENTRIES,
            GATEWAY_TOOL_POLICY_EVICTIONS_TOTAL,
            GATEWAY_TOOL_POLICY_REFRESH_ERRORS_TOTAL,
        ] {
            assert!(ALL.contains(&name), "{name} is missing from ALL");
        }
    }

    #[test]
    fn the_gateway_tool_policy_decision_families_are_registered() {
        for name in [
            GATEWAY_TOOL_POLICY_DECISIONS_TOTAL,
            GATEWAY_TOOL_POLICY_REQUEST_REFUSALS_TOTAL,
            GATEWAY_TOOL_POLICY_OVERHEAD_SECONDS,
            GATEWAY_TOOL_POLICY_FINDINGS_TOTAL,
            GATEWAY_TOOL_POLICY_DETECTOR_SECONDS,
            GATEWAY_TOOL_POLICY_WEBHOOK_FAILURES_TOTAL,
            GATEWAY_TOOL_POLICY_JUDGE_CALLS_TOTAL,
            GATEWAY_TOOL_POLICY_JUDGE_TOKENS_TOTAL,
            GATEWAY_AGENT_SCREEN_JUDGE_BUDGET_SKIPS_TOTAL,
        ] {
            assert!(ALL.contains(&name), "{name} is missing from ALL");
        }
    }

    #[test]
    fn the_gateway_model_credential_family_is_registered() {
        assert!(ALL.contains(&GATEWAY_MODEL_CREDENTIAL_OPEN_FAILURES_TOTAL), "the open failure counter is missing from ALL");
        assert!(ALL.contains(&GATEWAY_MODEL_ROUTE_LOOKUPS_TOTAL), "the route lookup counter is missing from ALL");
        assert!(ALL.contains(&GATEWAY_MODEL_CREDENTIAL_TESTS_TOTAL), "the credential test counter is missing from ALL");
    }

    #[test]
    fn the_gateway_agent_credential_family_is_registered() {
        assert_eq!(GATEWAY_AGENT_CREDENTIAL_OPEN_FAILURES_TOTAL, "gateway_agent_credential_open_failures_total");
        assert!(ALL.contains(&GATEWAY_AGENT_CREDENTIAL_OPEN_FAILURES_TOTAL), "the open failure counter is missing from ALL");
    }

    #[test]
    fn the_gateway_agent_route_families_are_registered() {
        assert!(ALL.contains(&GATEWAY_AGENT_ROUTE_LOADS_TOTAL));
        assert!(ALL.contains(&GATEWAY_AGENT_ROUTE_PULLS_TOTAL));
        assert!(ALL.contains(&GATEWAY_AGENT_ROUTE_EVENTS_TOTAL));
        assert!(ALL.contains(&GATEWAY_AGENT_ROUTES_VERIFIED_AGE_SECONDS));
        assert!(ALL.contains(&GATEWAY_AGENT_ROUTES_BEHIND));
        assert!(ALL.contains(&GATEWAY_AGENT_ROUTES_OLDEST_ENTRY_AGE_SECONDS));
        assert!(ALL.contains(&GATEWAY_AGENT_STREAMS_OPEN));
        assert!(ALL.contains(&GATEWAY_AGENT_EVENTS_TOTAL));
    }

    #[test]
    fn the_gateway_agent_probe_families_are_registered() {
        for (name, want) in [
            (GATEWAY_AGENT_PROBES_TOTAL, "gateway_agent_probes_total"),
            (GATEWAY_AGENT_PROBE_WORKER_PAUSES_TOTAL, "gateway_agent_probe_worker_pauses_total"),
            (GATEWAY_AGENT_PROBE_DURATION_SECONDS, "gateway_agent_probe_duration_seconds"),
            (GATEWAY_AGENT_PROBE_CLAIMS_TOTAL, "gateway_agent_probe_claims_total"),
            (GATEWAY_AGENT_OBSERVATION_REPORTS_TOTAL, "gateway_agent_observation_reports_total"),
        ] {
            assert_eq!(name, want);
            assert!(ALL.contains(&name), "{name} is missing from ALL");
        }
    }

    #[test]
    fn the_gateway_tool_history_families_are_registered() {
        for name in [
            GATEWAY_TOOL_HISTORY_STORE_ERRORS_TOTAL,
            GATEWAY_TOOL_HISTORY_IDS_CAPPED_TOTAL,
            GATEWAY_TOOL_HISTORY_EVENTS_TRIMMED_TOTAL,
            GATEWAY_TOOL_HISTORY_EVENTS_MISSING_TOTAL,
            GATEWAY_TOOL_HISTORY_SLOTS_MISSING_TOTAL,
        ] {
            assert!(ALL.contains(&name), "{name} is missing from ALL");
        }
    }

    #[test]
    fn the_gateway_decision_log_families_are_registered() {
        for name in [
            GATEWAY_DECISION_LOG_RECORDED_TOTAL,
            GATEWAY_DECISION_LOG_WRITTEN_TOTAL,
            GATEWAY_DECISION_LOG_DROPPED_TOTAL,
            GATEWAY_DECISION_LOG_TASK_RESTARTS_TOTAL,
            GATEWAY_DECISION_LOG_PUBLISHED_TOTAL,
            GATEWAY_DECISION_LOG_REDIS_RESETS_TOTAL,
            GATEWAY_DECISION_LOG_LOST_ESTIMATE_TOTAL,
            GATEWAY_DECISION_LOG_PUBLISH_SECONDS,
            GATEWAY_DECISION_LOG_BACKLOG,
            GATEWAY_DECISION_LOG_GENERATION_CHECK_ERRORS_TOTAL,
            GATEWAY_DECISION_LOG_LAST_RESET_TIMESTAMP_SECONDS,
            GATEWAY_DECISION_TRACE_EXPORTS_TOTAL,
        ] {
            assert!(ALL.contains(&name), "{name} is missing from ALL");
        }
    }

    #[test]
    fn the_gateway_agent_call_log_families_are_registered() {
        let families = [
            (GATEWAY_AGENT_CALL_LOG_RECORDED_TOTAL, "recorded_total"),
            (GATEWAY_AGENT_CALL_LOG_WRITTEN_TOTAL, "written_total"),
            (GATEWAY_AGENT_CALL_LOG_DROPPED_TOTAL, "dropped_total"),
            (GATEWAY_AGENT_CALL_LOG_TASK_RESTARTS_TOTAL, "task_restarts_total"),
            (GATEWAY_AGENT_CALL_LOG_PUBLISHED_TOTAL, "published_total"),
            (GATEWAY_AGENT_CALL_LOG_REDIS_RESETS_TOTAL, "redis_resets_total"),
            (GATEWAY_AGENT_CALL_LOG_PUBLISH_SECONDS, "publish_seconds"),
            (GATEWAY_AGENT_CALL_LOG_BACKLOG, "backlog"),
        ];
        for (name, suffix) in families {
            assert_eq!(name, format!("gateway_agent_call_log_{suffix}"));
            assert!(ALL.contains(&name), "{name} is missing from ALL");
        }
    }

    #[test]
    fn the_gateway_tool_policy_nats_families_are_registered() {
        for name in [GATEWAY_TOOL_POLICY_NATS_INVALIDATIONS_TOTAL, GATEWAY_TOOL_POLICY_NATS_CONNECTED] {
            assert!(ALL.contains(&name), "{name} is missing from ALL");
        }
    }

    #[test]
    fn the_gateway_mcp_families_are_registered() {
        assert!(ALL.contains(&GATEWAY_MCP_UPSTREAM_REFUSALS_TOTAL), "the MCP upstream refusals counter is missing from ALL");
        assert!(ALL.contains(&GATEWAY_MCP_MESSAGES_TOTAL), "the MCP messages counter is missing from ALL");
        assert!(ALL.contains(&GATEWAY_MCP_UPSTREAM_DURATION_SECONDS), "the MCP upstream duration histogram is missing from ALL");
        assert!(ALL.contains(&GATEWAY_MCP_STREAMS_OPEN), "the MCP open-streams gauge is missing from ALL");
        assert!(ALL.contains(&GATEWAY_MCP_TOOLS_HIDDEN_TOTAL), "the MCP hidden-tools counter is missing from ALL");
        assert!(ALL.contains(&GATEWAY_MCP_TOOL_EXPORTS_TOTAL), "the MCP tool-export counter is missing from ALL");
    }

    #[test]
    fn the_iam_grpc_health_family_is_registered() {
        assert!(ALL.contains(&IAM_GRPC_HEALTH_SERVING), "{IAM_GRPC_HEALTH_SERVING} is missing from ALL");
    }

    #[test]
    fn the_agent_host_grpc_tls_families_are_registered() {
        for (name, text) in [
            (AGENT_HOST_GRPC_TLS_CERTIFICATE_EXPIRY_TIMESTAMP_SECONDS, "agent_host_grpc_tls_certificate_expiry_timestamp_seconds"),
            (AGENT_HOST_GRPC_TLS_RELOAD_FAILURES_TOTAL, "agent_host_grpc_tls_reload_failures_total"),
            (AGENT_HOST_GRPC_TLS_HANDSHAKE_FAILURES_TOTAL, "agent_host_grpc_tls_handshake_failures_total"),
        ] {
            assert_eq!(name, text);
            assert!(ALL.contains(&name), "{name} is missing from ALL");
        }
    }

    #[test]
    fn the_iam_grpc_tls_families_are_registered() {
        assert_eq!(IAM_GRPC_TLS_CERTIFICATE_EXPIRY_TIMESTAMP_SECONDS, "iam_grpc_tls_certificate_expiry_timestamp_seconds");
        assert_eq!(IAM_GRPC_TLS_RELOAD_FAILURES_TOTAL, "iam_grpc_tls_reload_failures_total");
        assert_eq!(IAM_GRPC_TLS_HANDSHAKE_FAILURES_TOTAL, "iam_grpc_tls_handshake_failures_total");
        for name in [
            IAM_GRPC_TLS_CERTIFICATE_EXPIRY_TIMESTAMP_SECONDS,
            IAM_GRPC_TLS_RELOAD_FAILURES_TOTAL,
            IAM_GRPC_TLS_HANDSHAKE_FAILURES_TOTAL,
        ] {
            assert!(ALL.contains(&name), "{name} is missing from ALL");
        }
    }

    #[test]
    fn the_iam_tool_policy_recompile_family_is_registered() {
        assert!(ALL.contains(&IAM_TOOL_POLICY_RECOMPILE_RESULTS_TOTAL), "{IAM_TOOL_POLICY_RECOMPILE_RESULTS_TOTAL} is missing from ALL");
    }

    type Sample = (String, Vec<(String, String)>, metrics_util::debugging::DebugValue);

    fn dead_snapshot(f: impl FnOnce()) -> Vec<Sample> {
        let recorder = metrics_util::debugging::DebuggingRecorder::new();
        let snapshotter = recorder.snapshotter();
        metrics::with_local_recorder(&recorder, f);
        snapshotter
            .snapshot()
            .into_vec()
            .into_iter()
            .map(|(k, _, _, v)| (k.key().name().to_owned(), k.key().labels().map(|l| (l.key().to_owned(), l.value().to_owned())).collect(), v))
            .collect()
    }

    fn reason_counter(snap: &[Sample], reason: &str) -> Option<u64> {
        use metrics_util::debugging::DebugValue;
        snap.iter().find_map(|(n, l, v)| match v {
            DebugValue::Counter(c) if n == AGENT_HOST_INBOX_EVENTS_DEAD_TOTAL && l == &[("reason".to_owned(), reason.to_owned())] => Some(*c),
            _ => None,
        })
    }

    #[test]
    fn inbox_dead_reason_prime_sets_both_series_to_zero() {
        let snap = dead_snapshot(InboxDeadReason::prime_all);
        assert_eq!(snap.iter().filter(|(n, _, _)| n == AGENT_HOST_INBOX_EVENTS_DEAD_TOTAL).count(), 2);
        assert_eq!(reason_counter(&snap, "max_attempts"), Some(0));
        assert_eq!(reason_counter(&snap, "screened"), Some(0));
        assert!(snap.iter().all(|(n, _, _)| n != AGENT_HOST_INBOX_LAST_DEAD_TIMESTAMP_SECONDS), "priming sets no gauge");
    }

    #[test]
    fn a_max_attempts_count_sets_the_last_dead_gauge() {
        use metrics_util::debugging::DebugValue;
        let snap = dead_snapshot(|| InboxDeadReason::MaxAttempts.count(2));
        assert_eq!(reason_counter(&snap, "max_attempts"), Some(2));
        let gauge = snap.iter().find(|(n, _, _)| n == AGENT_HOST_INBOX_LAST_DEAD_TIMESTAMP_SECONDS);
        let Some((_, labels, DebugValue::Gauge(v))) = gauge else { panic!("no gauge: {gauge:?}") };
        assert!(labels.is_empty());
        assert!(v.into_inner() > 1_700_000_000.0, "{v}");
    }

    #[test]
    fn a_screened_count_sets_no_last_dead_gauge() {
        let snap = dead_snapshot(|| InboxDeadReason::Screened.count(1));
        assert_eq!(reason_counter(&snap, "screened"), Some(1));
        assert!(snap.iter().all(|(n, _, _)| n != AGENT_HOST_INBOX_LAST_DEAD_TIMESTAMP_SECONDS));
    }

    fn replay_counter(snap: &[Sample], result: &str) -> Option<u64> {
        use metrics_util::debugging::DebugValue;
        snap.iter().find_map(|(n, l, v)| match v {
            DebugValue::Counter(c) if n == AGENT_HOST_EVENT_REPLAYS_TOTAL && l == &[("result".to_owned(), result.to_owned())] => Some(*c),
            _ => None,
        })
    }

    #[test]
    fn event_replay_prime_sets_all_six_series_to_zero() {
        let snap = dead_snapshot(EventReplayResult::prime_all);
        assert_eq!(snap.iter().filter(|(n, _, _)| n == AGENT_HOST_EVENT_REPLAYS_TOTAL).count(), 6);
        for result in ["replayed", "not_dead", "archived", "ends_approval", "not_found", "error"] {
            assert_eq!(replay_counter(&snap, result), Some(0), "{result}");
        }
        assert!(ALL.contains(&AGENT_HOST_EVENT_REPLAYS_TOTAL));
    }

    #[test]
    fn memory_edit_prime_sets_twelve_series_to_zero() {
        use metrics_util::debugging::DebugValue;
        let snap = dead_snapshot(MemoryEditResult::prime_all);
        let series: Vec<_> = snap.iter().filter(|(n, _, _)| n == AGENT_HOST_MEMORY_EDITS_TOTAL).collect();
        assert_eq!(series.len(), 12);
        for action in ["put", "delete"] {
            for result in ["done", "conflict", "invalid", "limit", "archived", "error"] {
                let want = [("action".to_owned(), action.to_owned()), ("result".to_owned(), result.to_owned())];
                let hit = series.iter().find(|(_, l, _)| l.iter().all(|x| want.contains(x)) && l.len() == 2);
                assert!(matches!(hit, Some((_, _, DebugValue::Counter(0)))), "{action} {result}: {series:?}");
            }
        }
        assert!(ALL.contains(&AGENT_HOST_MEMORY_EDITS_TOTAL));
    }

    #[test]
    fn a_memory_edit_count_adds_one_to_its_own_series_only() {
        use metrics_util::debugging::DebugValue;
        let snap = dead_snapshot(|| {
            MemoryEditResult::prime_all();
            MemoryEditResult::Conflict.count(MemoryEditAction::Delete);
        });
        let get = |action: &str, result: &str| {
            snap.iter().find_map(|(n, l, v)| match v {
                DebugValue::Counter(c) if n == AGENT_HOST_MEMORY_EDITS_TOTAL && l.contains(&("action".to_owned(), action.to_owned())) && l.contains(&("result".to_owned(), result.to_owned())) => {
                    Some(*c)
                }
                _ => None,
            })
        };
        assert_eq!(get("delete", "conflict"), Some(1));
        assert_eq!(get("put", "conflict"), Some(0));
        assert_eq!(get("delete", "done"), Some(0));
    }

    #[test]
    fn timer_operator_prime_sets_eighteen_series_to_zero() {
        use metrics_util::debugging::DebugValue;
        let snap = dead_snapshot(TimerOperatorResult::prime_all);
        let series: Vec<_> = snap.iter().filter(|(n, _, _)| n == AGENT_HOST_TIMER_OPERATOR_CHANGES_TOTAL).collect();
        assert_eq!(series.len(), 18);
        for action in ["pause", "resume", "cancel"] {
            for result in ["changed", "not_active", "not_found", "archived", "forbidden", "error"] {
                let want = [("action".to_owned(), action.to_owned()), ("result".to_owned(), result.to_owned())];
                let hit = series.iter().find(|(_, l, _)| l.iter().all(|x| want.contains(x)) && l.len() == 2);
                assert!(matches!(hit, Some((_, _, DebugValue::Counter(0)))), "{action} {result}: {series:?}");
            }
        }
        assert!(ALL.contains(&AGENT_HOST_TIMER_OPERATOR_CHANGES_TOTAL));
    }

    #[test]
    fn a_timer_operator_count_adds_one_to_its_series() {
        use metrics_util::debugging::DebugValue;
        let snap = dead_snapshot(|| {
            TimerOperatorResult::prime_all();
            TimerOperatorResult::NotActive.count(TimerOperatorAction::Pause);
        });
        let get = |action: &str, result: &str| {
            snap.iter().find_map(|(n, l, v)| match v {
                DebugValue::Counter(c)
                    if n == AGENT_HOST_TIMER_OPERATOR_CHANGES_TOTAL && l.contains(&("action".to_owned(), action.to_owned())) && l.contains(&("result".to_owned(), result.to_owned())) =>
                {
                    Some(*c)
                }
                _ => None,
            })
        };
        assert_eq!(get("pause", "not_active"), Some(1));
        assert_eq!(get("resume", "not_active"), Some(0));
        assert_eq!(get("pause", "changed"), Some(0));
    }

    #[test]
    fn an_event_replay_count_adds_one_to_its_own_result_only() {
        let snap = dead_snapshot(|| {
            EventReplayResult::prime_all();
            EventReplayResult::EndsApproval.count();
        });
        assert_eq!(replay_counter(&snap, "ends_approval"), Some(1));
        assert_eq!(replay_counter(&snap, "replayed"), Some(0));
    }

    #[test]
    fn the_lease_takeover_counter_is_registered() {
        assert!(ALL.contains(&AGENT_HOST_LEASE_TAKEOVERS_TOTAL), "the lease takeover counter is missing from ALL");
    }

    #[test]
    fn the_last_dead_gauge_is_registered() {
        assert!(ALL.contains(&AGENT_HOST_INBOX_LAST_DEAD_TIMESTAMP_SECONDS), "the last-dead gauge is missing from ALL");
    }

    #[test]
    fn all_names_are_unique_and_snake_case() {
        let mut seen = std::collections::HashSet::new();
        for n in ALL {
            assert!(seen.insert(*n), "duplicate metric name {n}");
            assert!(n.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_'), "non-snake_case {n}");
        }
    }
}
