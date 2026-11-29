// SPDX-License-Identifier: Apache-2.0
//! The judge model adapters (SMA-857). `openai` calls an OpenAI-compatible chat-completions
//! endpoint. `prompt` holds the fixed prompt `p1` and the answer schema.

pub mod openai;
pub mod prompt;

pub use openai::{JudgeBuildError, OpenAiJudge, RequestSettings, TokenField};
