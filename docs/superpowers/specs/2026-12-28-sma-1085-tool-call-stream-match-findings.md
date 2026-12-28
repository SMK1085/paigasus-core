# SMA-1085: match a tool-server call with the tool call events of agent A

- **Date:** 2026-12-28
- **Status:** results of a local test. The code is throwaway code.
- **Question:** spec part 2 of SMA-1038, section 9.1 and row X2 of section 11. Can the gateway match
  each call at the agent tool server with the tool call events in the AG-UI stream of agent A, and
  refuse no correct call?
- **Code and records:** `docs/spikes/sma-1085/`. `python3 docs/spikes/sma-1085/count.py` counts each
  number of this report again from the records.

## 1. Result

**The gateway can use the match, but only on the tool call id, and only for an agent that meets the
five conditions below. It cannot use a match on the task text as a rule for all agents: that rule
refuses correct calls, and it does not find the error when two users send the same task.**

The conditions for the match on the id:

1. **A sends the tool call id with each call,** next to the token. The spec has no such value today.
   Strands and LangGraph give the id to the developer. **Helikon does not:** `ToolContext` has no
   call id. So this match is not possible on Helikon today.
2. **The model of A streams on LangGraph.** With a model that does not stream, the adapter sends the
   events of a call only after the tool ended. Then each rule refuses correct calls.
3. **The gateway waits for the event,** for example 2 s. It does not decide when the call arrives.
4. **After an interrupt, the open tool calls of the interrupted run are also valid** in the run that
   resumes it on the same thread. Without this, the gateway refused each approved call (40 of 40).
5. **The ids of the model are unique.** When a model used one id for all calls, the match on the id
   found 0 of 319 wrong calls.

With these conditions, the live gateway refused **0 of 920** correct calls on Strands and LangGraph.
The match on the id found **all** wrong calls of the wrong developer code, also with equal tasks.

**It is a check for an error, not a defence against a hostile agent.** The stream comes from A. An
agent that wrote a false event into the stream of the other run passed in 20 of 20 calls.

| Framework | Match on the id (`id-many`) | Match on the task text (`fields`) |
|---|---|---|
| Strands | **Possible.** 0 of 460 correct calls refused | 120 of 460 refused |
| LangGraph, model streams | **Possible.** 0 of 460 refused | 100 of 460 refused |
| LangGraph, model does not stream | **Not possible.** 440 of 460 refused | 420 of 460 refused |
| Helikon, own tool of the developer | **Not possible.** No id in the tool | 100 of 460 refused |
| Helikon, published MCP client | **Not possible.** No token and no id for each call | No run is known |

The scenarios are test cases, not a sample of real traffic. So a total such as 120 of 460 is not a
rate that a real agent has. Section 4 shows which cases refuse.

## 2. What ran

- Real Strands, LangGraph and Helikon agents, on the pinned environments of SMA-1065. The model is
  the mock model of SMA-1065 with new scenarios. No real model call. The deny listener got no call.
- One process is the AG-UI proxy and the agent tool server. So the events and the calls have one
  clock.
- Helikon: `paigasus-helikon-mcp` 0.4.13 has no place for a value of each call. So the test agent has
  its own tool: it calls the tool server with `rmcp` 3.17.0 and puts the token into `_meta`. That is
  the place that SMA-1090 plans. The published client ran too, with no token.
- The tool has the arguments `task` and `thread`, as in spec part 2, section 7.2.
- **Observe mode:** each call gets its answer after 0.3 s. The count applies the rules later. An
  event that comes after the answer does not count.
- **Enforce mode:** the gateway holds a call until its event comes, or refuses it after 2 s.
- A sends the name of its true run on a separate, correct path. The rules do not read it. Only the
  count reads it.

### 2.1 The rules

| Rule | An event permits a call when |
|---|---|
| `end` | `TOOL_CALL_END` was seen, and the tool name and all arguments are equal |
| `args` | the arguments are complete JSON, and the same comparison |
| `fields` | as `args`, but only for `task` and `thread`. A missing `thread`, null and "" are equal |
| `name` | `TOOL_CALL_START` was seen, and the tool name is equal |
| `id` | `TOOL_CALL_START` was seen, and the tool call id is equal |
| `id-many` | as `id`, but one event permits more than one call |

In each other rule, one event permits one call. Each comparison reads the JSON values, not the text.

## 3. The order of the events and the calls

460 calls for each agent, in observe mode. The table has the calls that `fields` can match.

| | Strands | LangGraph | LangGraph, no stream | Helikon |
|---|---|---|---|---|
| The tool starts before the end event | 0 / 340 | 1 / 360 | 360 / 360 | 13 / 360 |
| The call arrives before the end event | 0 / 340 | 0 / 360 | 360 / 360 | 0 / 360 |
| The call arrives before the arguments are complete | 0 / 340 | 0 / 360 | 360 / 360 | 0 / 360 |
| The arguments come only after the answer | 0 / 340 | 0 / 360 | 360 / 360 | 0 / 360 |
| Shortest time from the arguments to the call | 22.6 ms | 53.1 ms | none | 0.6 ms |

- **The count "8 of 10" for LangGraph did not repeat.** In the SMA-1065 fixtures, the tool starts
  before the end event in 3 of 19 calls. The three are resume runs. The difference is below 1 ms,
  and the start time has only whole milliseconds. In this test it was 1 of 360. The end event never
  came after the call arrived. This is for a model that streams.
- On Helikon the shortest time was 0.6 ms. So a check with no wait can fail there under load.
- **LangGraph with a model that does not stream** (`disable_streaming`): the adapter makes the three
  events from the end of the tool. A gateway that holds the call waits for an event that only its
  own answer can cause. No state or messages snapshot showed the call before the answer (0 of 360).

**A stream that arrives late.** The gateway got each part of the stream later, in enforce mode with a
wait of 2 s:

| Delay | Refused, for each of the three frameworks |
|---|---|
| 0.1 s, 0.5 s, 1.5 s | 0 of 100 for each delay |
| 3 s (control) | 100 of 100 |

## 4. Correct calls that the match refuses

Observe mode, 2 s of wait. "Refused / calls". `H` has no id.

| Case | Strands `fields` | Strands `id-many` | LangGraph `fields` | LangGraph `id-many` | Helikon `fields` |
|---|---|---|---|---|---|
| 3 parallel calls, then 2 single calls | 0 / 100 | 0 / 100 | 0 / 100 | 0 / 100 | 0 / 100 |
| 3 equal parallel calls | 0 / 60 | 0 / 60 | 0 / 60 | 0 / 60 | 0 / 60 |
| 3 equal calls, one after the other | 0 / 60 | 0 / 60 | 0 / 60 | 0 / 60 | 0 / 60 |
| 12 argument forms | 0 / 60 | 0 / 60 | 0 / 60 | 0 / 60 | 0 / 60 |
| A task of about 24000 characters | 0 / 20 | 0 / 20 | 0 / 20 | 0 / 20 | 0 / 20 |
| The model uses one id for 2 calls | **20 / 40** | 0 / 40 | 0 / 40 | 0 / 40 | 0 / 40 |
| Code of A tries again after an error | **20 / 40** | 0 / 40 | **20 / 40** | 0 / 40 | **20 / 40** |
| Code of A changes the task text | **20 / 20** | 0 / 20 | **20 / 20** | 0 / 20 | **20 / 20** |
| A different tool of A calls B, same text | **20 / 20** | 0 / 20 | **20 / 20** | 0 / 20 | **20 / 20** |
| A different tool of A calls B 2 times, own text | **40 / 40** | 0 / 40 | **40 / 40** | 0 / 40 | **40 / 40** |
| All | 120 / 460 | 0 / 460 | 100 / 460 | 0 / 460 | 100 / 460 |

- The enforce mode gave the same numbers: `fields` refused 120, 100 and 100 of 460. `id-many` refused
  0 of 460 on Strands and 0 of 460 on LangGraph.
- **The argument forms** are a different key order, spaces, escapes, emoji, large and decimal numbers,
  a field that is not in the schema, null, an empty text, and a key that is there two times. A
  comparison of all arguments (`args`) refused 445 of 460 calls on Strands, because the tool function
  adds the default `thread: null`. So a comparison must know the schema and its defaults.
- **One id for 2 calls:** the Strands adapter sends no events for the second call.
- **A second try:** `fields` passes if the gateway gives the event back after an error (0 of 40 on
  each framework). The gateway must then know that B did not start.
- **A tool of A that calls B itself** must send the id of its own tool call. Strands gives it in
  `tool_context`. On LangGraph the developer needs `InjectedToolCallId` and one more `ContextVar`,
  because the interceptor has no runtime in a call from inside a tool.

**An approval in A.** A asks for an approval of its call of B, and the run ends with an interrupt. The
call comes in the next run, with the token of the next run.

| Rule | Strands | LangGraph |
|---|---|---|
| Each rule, only the stream of the current run | 20 / 20 refused | 20 / 20 refused |
| `fields` or `id-many`, with the open calls of the interrupted run | 0 / 20 | 0 / 20 |

The enforce mode with `fields` gave the same result. Helikon has no interrupt on AG-UI (SMA-1067), so
this case did not run there.

## 5. The attack: a call of run 1 with the token of run 2

Two kinds of wrong developer code ran:

- `shared`: one variable for the token, as in the control of SMA-1065. The newest run wins.
- `other`: a call always takes the newest token of a different run. With two runs, the two tokens are
  exchanged. This is the worst case for the match.

Only calls with two active runs are in the tables. A token of an ended run is refused before the
match. Each run makes 2 calls. The tasks come from a list with 1, 2, 5 or 20 entries, or are unique.

**Found by `fields`, in the live gateway, two runs at the same time:**

| Different tasks | `shared` Strands | `shared` LangGraph | `shared` Helikon | `other` Strands | `other` LangGraph | `other` Helikon |
|---|---|---|---|---|---|---|
| 1 (all users send the same) | 14 / 80 | 6 / 80 | 13 / 80 | **0 / 160** | **0 / 160** | **0 / 160** |
| 2 | 30 / 69 | 33 / 72 | 35 / 69 | 84 / 160 | 58 / 160 | 81 / 160 |
| 5 | 40 / 51 | 38 / 48 | 40 / 50 | 125 / 160 | 112 / 160 | 119 / 160 |
| 20 | 40 / 42 | 39 / 49 | 40 / 46 | 149 / 160 | 141 / 160 | 149 / 160 |
| Each task unique | 40 / 40 | 40 / 40 | 40 / 40 | 160 / 160 | 160 / 160 | 160 / 160 |

- **When the tasks are different, `fields` finds each wrong call. When two users make the same call,
  it cannot.** The one-use rule finds some of them, because the stream has fewer calls than arrive.
- **It then refuses the wrong person.** The wrong call uses the event, and the correct call of the
  other user is refused. With `shared` and one task, this was 66 of 80 correct calls on Strands, 74
  of 80 on LangGraph and 67 of 80 on Helikon.
- With 8 runs at the same time and `shared`, `fields` found 175 of 210, 180 of 210 and 173 of 209 for
  one task, and all (105 of 105 each) for unique tasks.

**Found by `id-many`:**

| Test | Strands | LangGraph |
|---|---|---|
| `other`, one task, in the live gateway | 160 / 160 | 160 / 160 |
| `shared`, 2 and 8 runs, all task lists (count from the records) | 1185 / 1185 | 1164 / 1164 |
| `other`, all task lists (count from the records) | 800 / 800 | 800 / 800 |
| Correct calls refused in the `shared` tests | 0 / 550 | 0 / 550 |
| `other`, the model uses one id for all calls | **0 / 159** | **0 / 160** |

The last row is the limit of the id. In that test the tasks were unique, and `fields` found each
wrong call. A gateway that asks for the two (`id-many` and `fields`) finds the error in the two cases,
but it has all refusals of section 4 again.

**A hostile agent.** With no false event: 20 of 20 calls refused. With a false event in the stream of
the other run: 0 of 20 refused. No rule on the stream can find this, because A writes the stream.

## 6. Controls: the check can fail

With `fields` in enforce mode, on each of the three frameworks:

| Control | Refused |
|---|---|
| Correct calls, but the matcher gets no event | 100 of 100 |
| A direct call with the token of an open run, and a task that A did not ask for | 20 of 20 |
| The same, with a correct task and the name of a different agent | 20 of 20 |
| A copy of a call: one of the two calls is refused | 20 of 20 pairs |
| The stream is 3 s late, and the wait is 2 s | 100 of 100 |

In the copy control, the gateway cannot know which call is the copy. The real call was the refused one
in 20 of 20 pairs on Strands and on Helikon, and in 2 of 20 pairs on LangGraph.

A review found small errors in the test code after the measurement (for example, a match could accept an
event some milliseconds after the deadline). The code is corrected. The count on the records did not
change. The control, hostile and carry-over sets ran again with the corrected code and gave the same
result, but the copy control on LangGraph refused the real call in 4 of 20 pairs. The other sets did
not run again in full. The records in `fixtures/` are from the first run.

## 7. What this means for D2 (SMA-1086)

These are proposals. The owner decides, because item 1 changes the contract with the developer.

1. Add a second value next to the token: the tool call id, for example in
   `_meta["io.paigasus/tool-call-id"]` or a header. "Copy it" is the same rule as for the token.
2. Make the match a setting of each agent, default off. Turn it on after the conformance kit (D4) ran
   with the match on. The kit then also finds a model that does not stream, and a missing id.
3. An agent with the setting on and a call with no id: refuse the call. Do not use the task text as a
   replacement.
4. Do not compare the task text. Write a difference to the call record only.
5. Keep the statement of section 9.1 on the risk that stays, for each agent with no match.
6. Helikon needs the tool call id in `ToolContext`. SMA-1090 alone does not give it.
7. The stream of A and the call can be on different gateway replicas. The tool call ids of each open
   run then need a shared place, such as Redis. The wait must cover that time.

## 8. Not verified

- A real model, and real traffic. The mock model has at least 20 ms between two events.
- More than one gateway replica, and more than one process of A.
- An OpenAI-format model. All agents used the Anthropic format.
- How often real models use an id again.
- An agent that hides its tool calls. The LangGraph adapter has a switch for it
  (the metadata `emit-tool-calls`, read in `ag_ui_langgraph/agent.py`, not run). Then no rule can
  match.
- A subgraph or a nested agent that calls B.
- The Helikon result is for a tool of the test agent, not for the client that SMA-1090 will change.
- The first smoke run had one connect error on `127.0.0.1` in the client and in one agent. The cause
  is not known. It did not come again, and those records were deleted before the measurement.

## 9. Statement

**The gateway can use the match only on the tool call id, and only as a setting for an agent that
passes the check. The conditions are: A sends the id with each call, the ids are unique, the model
streams on LangGraph, the gateway waits for the event, and the open calls of an interrupted run stay
valid in the run that resumes it. Strands and LangGraph can meet them. Helikon cannot today, because
its tools do not get the call id. The gateway cannot use a match on the task text as a rule for all
agents. The match finds an error of the developer. It does not stop a hostile agent.**
