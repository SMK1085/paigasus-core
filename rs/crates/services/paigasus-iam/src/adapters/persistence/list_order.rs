// SPDX-License-Identifier: Apache-2.0

//! The SQL parts of a list sort and a text filter (SMA-1134). Each column name is a constant of
//! the adapter. The search text is a bind.

use super::pg_user_directory::like_pattern;
use paigasus_iam_core::SortDirection;
use sea_orm::sea_query::Expr;
use sea_orm::{Condition, Order};

pub(crate) fn sql_order(direction: SortDirection) -> Order {
    match direction {
        SortDirection::Asc => Order::Asc,
        SortDirection::Desc => Order::Desc,
    }
}

/// The sort expression of a text column: `lower(<column>) COLLATE "C"`. This is the byte order of
/// the lower-case text, as in the user directory.
pub(crate) fn folded(column: &'static str) -> Expr {
    Expr::cust(format!(r#"lower({column}) COLLATE "C""#))
}

/// A row matches when one of `columns` holds `text` as a substring, without case. `%`, `_` and
/// `\` in `text` match literally.
pub(crate) fn text_filter(columns: &[&'static str], text: &str) -> Condition {
    columns.iter().fold(Condition::any(), |any, column| {
        any.add(Expr::cust_with_values(format!(r#"lower({column}) LIKE lower($1) ESCAPE '\'"#), [like_pattern(text)]))
    })
}
