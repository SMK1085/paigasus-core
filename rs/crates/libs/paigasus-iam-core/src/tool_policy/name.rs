// SPDX-License-Identifier: Apache-2.0

//! Tool names. The grammar lives in the kernel; this file maps a catalog source to its grammar.

pub use paigasus_kernel::tool_policy::{NameError, NameGrammar, RESERVED_NAME_KEYS, ToolName, name_key, parse_qualified, parse_tool_name};

use super::model::ToolSource;

/// The name grammar of a catalog source. Only MCP tools may hold a dot in the name part.
pub fn grammar_of(source: ToolSource) -> NameGrammar {
    match source {
        ToolSource::Mcp => NameGrammar::Mcp,
        ToolSource::Manual | ToolSource::OpenAi => NameGrammar::Catalog,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_mcp_has_the_mcp_grammar() {
        assert_eq!(grammar_of(ToolSource::Mcp), NameGrammar::Mcp);
        assert_eq!(grammar_of(ToolSource::Manual), NameGrammar::Catalog);
        assert_eq!(grammar_of(ToolSource::OpenAi), NameGrammar::Catalog);
    }
}
