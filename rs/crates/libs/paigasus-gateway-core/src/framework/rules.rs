// SPDX-License-Identifier: Apache-2.0
//! The rule table (spec SMA-1038 part 1, sections 10.3 and 10.4). The crate README shows the
//! same table with the known limits. A test keeps the two equal.

use super::{ApprovalFormat, Confidence, Framework, SignalKind};

/// What a rule matches.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Match {
    /// Each `answer` path gave a 2xx status, and each `absent` path gave 404.
    Paths { answer: &'static [ProbePath], absent: &'static [ProbePath] },
    /// The marker document has this `framework` value.
    HelikonMarker(&'static str),
    /// The OpenAPI `info.title` is equal to the value.
    OpenApiTitle(&'static str),
    /// The OpenAPI `info` object holds a version in this field.
    OpenApiInfoVersion(&'static str),
    /// `GET /info` holds a version string in this field.
    InfoVersion(&'static str),
    /// The A2A card has this extension URI.
    CardExtension(&'static str),
    /// One skill of the A2A card has all these tags.
    CardSkillTags(&'static [&'static str]),
    /// The A2A card has this name and this version.
    CardNameVersion(&'static str, &'static str),
    /// A `CUSTOM` event has this name.
    CustomName(&'static str),
    /// A `RUN_ERROR` event has this code.
    RunErrorCode(&'static str),
    /// An event type starts with this value.
    EventTypePrefix(&'static str),
    /// The period of the comment lines is in this range, in milliseconds.
    CommentPeriod(u64, u64),
    /// The stream holds an interrupt in the form of this approval format.
    Interrupt(ApprovalFormat),
    /// A `User-Agent` product token has this name. With `version_required`, a token with no
    /// version does not match.
    UserAgentToken { name: &'static str, version_required: bool },
}

/// A path that the detection probe asks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProbePath {
    Ping,
    Health,
    Docs,
    OpenApi,
}

/// One row of the rule table.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rule {
    /// A stable id. The evidence names it.
    pub id: &'static str,
    pub signal: SignalKind,
    pub matcher: Match,
    pub framework: Framework,
    pub confidence: Confidence,
    /// A fixed text for the evidence. It never holds input of the agent.
    pub note: &'static str,
}

const fn rule(id: &'static str, signal: SignalKind, matcher: Match, framework: Framework, confidence: Confidence, note: &'static str) -> Rule {
    Rule {
        id,
        signal,
        matcher,
        framework,
        confidence,
        note,
    }
}

const LANGCHAIN_NOTE: &str = "LangGraph is possible: LangChain and LangGraph look the same in this signal.";

use Confidence::{High, Low, Medium};
use Framework::{Helikon, LangChain, LangGraph, Strands};
use ProbePath::{Docs, Health, OpenApi, Ping};
use SignalKind::{AgUiStream, Card, Probe, UserAgent};

/// The rules. The order is the order of the evidence inside one confidence.
pub const RULES: &[Rule] = &[
    rule("helikon.marker", Probe, Match::HelikonMarker("helikon"), Helikon, High, "The marker document names Helikon."),
    rule(
        "helikon.openapi.title",
        Probe,
        Match::OpenApiTitle("Paigasus Helikon Agent Server"),
        Helikon,
        High,
        "The OpenAPI title of the Helikon runs server.",
    ),
    rule(
        "helikon.openapi.version-extension",
        Probe,
        Match::OpenApiInfoVersion("x-paigasus-helikon-version"),
        Helikon,
        High,
        "The OpenAPI field of Helikon.",
    ),
    rule(
        "helikon.card.extension",
        Card,
        Match::CardExtension("https://paigasus.io/extensions/helikon/v1"),
        Helikon,
        High,
        "The card extension of Helikon.",
    ),
    rule(
        "langgraph.openapi.title",
        Probe,
        Match::OpenApiTitle("LangSmith Agent Server"),
        LangGraph,
        High,
        "The OpenAPI title of the LangGraph Agent Server.",
    ),
    rule(
        "langgraph.info.py-version",
        Probe,
        Match::InfoVersion("langgraph_py_version"),
        LangGraph,
        High,
        "`/info` of the LangGraph Agent Server.",
    ),
    rule(
        "strands.paths.ping-openapi-docs",
        Probe,
        Match::Paths {
            answer: &[Ping, OpenApi, Docs],
            absent: &[Health],
        },
        Strands,
        Medium,
        "The paths of the Strands AG-UI adapter.",
    ),
    rule(
        "langgraph.paths.health-openapi-docs",
        Probe,
        Match::Paths {
            answer: &[Health, OpenApi, Docs],
            absent: &[Ping],
        },
        LangGraph,
        Medium,
        "The paths of the LangGraph AG-UI adapter.",
    ),
    rule(
        "langgraph.card.extension",
        Card,
        Match::CardExtension("https://langchain.com/a2a/extensions/history-scope/v1"),
        LangGraph,
        Medium,
        "A card extension of LangGraph.",
    ),
    rule(
        "langgraph.card.skill-tags",
        Card,
        Match::CardSkillTags(&["assistant", "langgraph"]),
        LangGraph,
        Medium,
        "The skill tags of the LangGraph Agent Server.",
    ),
    rule(
        "helikon.agui.permission-denied",
        AgUiStream,
        Match::CustomName("helikon.permission_denied"),
        Helikon,
        Medium,
        "A custom event of Helikon.",
    ),
    rule(
        "langgraph.agui.on-interrupt",
        AgUiStream,
        Match::CustomName("on_interrupt"),
        LangGraph,
        Medium,
        "A custom event of the LangGraph AG-UI adapter.",
    ),
    rule(
        "strands.agui.error.force-stop",
        AgUiStream,
        Match::RunErrorCode("STRANDS_FORCE_STOP"),
        Strands,
        Medium,
        "An error code of the Strands AG-UI adapter.",
    ),
    rule(
        "strands.agui.error.thread-busy",
        AgUiStream,
        Match::RunErrorCode("THREAD_BUSY"),
        Strands,
        Medium,
        "An error code of the Strands AG-UI adapter.",
    ),
    rule(
        "strands.agui.error.pending-interrupts",
        AgUiStream,
        Match::RunErrorCode("PENDING_INTERRUPTS"),
        Strands,
        Medium,
        "An error code of the Strands AG-UI adapter.",
    ),
    rule(
        "strands.agui.interrupt.approved-flag",
        AgUiStream,
        Match::Interrupt(ApprovalFormat::ApprovedFlag),
        Strands,
        Medium,
        "The interrupt form of the Strands AG-UI adapter.",
    ),
    rule(
        "langgraph.agui.interrupt.decisions-list",
        AgUiStream,
        Match::Interrupt(ApprovalFormat::DecisionsList),
        LangGraph,
        Medium,
        "The interrupt form of the LangGraph AG-UI adapter.",
    ),
    rule(
        "helikon.user-agent",
        UserAgent,
        Match::UserAgentToken {
            name: "paigasus-helikon",
            version_required: true,
        },
        Helikon,
        Medium,
        "A model call of Helikon.",
    ),
    rule(
        "strands.user-agent",
        UserAgent,
        Match::UserAgentToken {
            name: "strands-agents",
            version_required: true,
        },
        Strands,
        Medium,
        "A model call of Strands.",
    ),
    rule(
        "strands.user-agent.ts",
        UserAgent,
        Match::UserAgentToken {
            name: "strands-agents-ts-sdk",
            version_required: false,
        },
        Strands,
        Medium,
        "A model call of Strands for TypeScript.",
    ),
    rule(
        "langchain.user-agent.anthropic",
        UserAgent,
        Match::UserAgentToken {
            name: "langchain-anthropic",
            version_required: true,
        },
        LangChain,
        Medium,
        LANGCHAIN_NOTE,
    ),
    rule(
        "langchain.user-agent.openai-js",
        UserAgent,
        Match::UserAgentToken {
            name: "langchainjs-openai",
            version_required: true,
        },
        LangChain,
        Medium,
        LANGCHAIN_NOTE,
    ),
    rule(
        "helikon.paths.ping-only",
        Probe,
        Match::Paths {
            answer: &[Ping],
            absent: &[OpenApi, Docs, Health],
        },
        Helikon,
        Low,
        "Only `/ping` answers. Many services do this.",
    ),
    rule(
        "strands.card.defaults",
        Card,
        Match::CardNameVersion("Strands Agents", "0.0.1"),
        Strands,
        Low,
        "The default name and version of a Strands card.",
    ),
    rule(
        "helikon.agui.error.agent-error",
        AgUiStream,
        Match::RunErrorCode("AGENT_ERROR"),
        Helikon,
        Low,
        "An error code of Helikon.",
    ),
    rule(
        "helikon.agui.error.validation-error",
        AgUiStream,
        Match::RunErrorCode("VALIDATION_ERROR"),
        Helikon,
        Low,
        "An error code of Helikon.",
    ),
    // SMA-1066 removes this signal from Helikon.
    rule(
        "helikon.agui.thinking-events",
        AgUiStream,
        Match::EventTypePrefix("THINKING_TEXT_MESSAGE_"),
        Helikon,
        Low,
        "The old reasoning events that Helikon sends.",
    ),
    rule(
        "helikon.agui.comment-period",
        AgUiStream,
        Match::CommentPeriod(14_500, 15_500),
        Helikon,
        Low,
        "A comment line each 15 s. Other servers do this too.",
    ),
];
