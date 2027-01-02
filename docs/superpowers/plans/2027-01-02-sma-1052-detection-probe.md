# SMA-1052: the detection probe of the gateway — plan

Spec: `docs/superpowers/specs/2026-12-28-sma-1038-external-agents-design.md`, sections 5.2, 10.3 and 17.
The classifier (SMA-1051) and the stored framework (SMA-1050) are done. The signals of the model calls (SMA-1053)
and the console view (SMA-1054) are not part of this plan.

## Result

The agent host says which external agents are due for a detection. The gateway asks a fixed list of paths, gives the
answers to the classifier, and reports one result. The result is for display only.

## Choices

| Question | Choice |
|---|---|
| Where is the due time? | In `agent_observation`, with a claim. Migration `m0021`. The columns of the health probe have a different period, and SMA-1050 added no due time. |
| How does the gateway ask? | `ClaimAgentProbes` with the new kind `DETECTION`. An old agent host gives no row for it. |
| When is an agent due? | After the registration, after a change of the URL, and one time in `external_agents.detection_period_secs` (86400 s). |
| No report after a claim | The agent is due again after about one hour. The spec says "when the claim ends". One hour limits the requests to an agent that has a fault. |
| The fence | The route generation and the new `claim_id` of the report. |
| The places | A second worker with 4 places. So a slow detection takes no place of a health probe. |
| The order | The ten requests run one after the other. The first one with no answer ends the run. A 5xx, 408 or 429 does not end it. |
| A run with a fault | It gives a report only for a signal with a high confidence, and only with a version or when each document had a final answer. Else the stored result stays. |
| The evidence | The rule id, and the version or the fixed text of the rule. |
| `/ok` and `/version` | The spec names them, so the gateway asks them. No rule reads them yet, so it reads only the status. |
| The setting | `agents.probe.detection`, default `true`. |

## The signals of SMA-1053

One function builds the one `Signals` value of a run, and the run sends one report. SMA-1053 adds its signals to that
value. With two gateway replicas, the replica that sees a model call is often not the replica that claims the
detection. So the agent host must hold the observed `User-Agent` tokens and give them with the claimed detection. The
replica with the claim then classifies all signals together, and `claim_id` refuses a late report.

## Acceptance criteria and tests

| Criterion | Test |
|---|---|
| 1 | `a_helikon_agent_is_identified_by_its_openapi_document_and_by_its_marker` |
| 2 | `a_langgraph_agent_server_is_identified` (synthetic documents) |
| 3 | `a_fastapi_agent_with_no_marker_is_unknown` |
| 4 | `a_url_in_a_card_is_never_called` |
| 5 | `a_redirect_is_not_followed_and_a_private_address_gets_no_request` |
| 6, 9 | `one_detection_sends_ten_plain_get_requests` |
| 7 | `an_answer_over_the_size_limit_gives_no_signal` |
| 8 | `a_detection_probe_reports_with_its_claim` (agent host) |
