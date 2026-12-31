// SPDX-License-Identifier: Apache-2.0

//! The sort and the filter of a list request, from the wire values to the checked values
//! (SMA-1134).

use crate::application::error::TenancyError;
use crate::application::pagination::Page;
use paigasus_iam_core::{ListQuery, Sort, SortDirection, SortField};

/// The longest search text IAM accepts, in characters. The console uses the same value.
const MAX_QUERY_CHARS: usize = 200;

/// The two sort numbers as the wire sends them. 0 means "not set".
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SortRequest {
    pub field: i32,
    pub direction: i32,
}

impl SortRequest {
    /// From the `order_by` and `order_direction` fields of a request.
    pub fn new(order_by: i32, order_direction: i32) -> Self {
        Self {
            field: order_by,
            direction: order_direction,
        }
    }

    /// The effective sort. Two zeros give the default sort. One zero or an unknown number is
    /// refused. The error names `order_by` first.
    pub fn resolve<F: SortField>(self) -> Result<Sort<F>, TenancyError> {
        if self.field == 0 && self.direction == 0 {
            return Ok(Sort::default());
        }
        let field = F::from_number(self.field).ok_or(TenancyError::InvalidSort("order_by"))?;
        let direction = SortDirection::from_number(self.direction).ok_or(TenancyError::InvalidSort("order_direction"))?;
        Ok(Sort { field, direction })
    }
}

/// The sort and the filter of an offset list, not checked yet.
#[derive(Debug, Clone, Default)]
pub struct ListArgs {
    pub order: SortRequest,
    pub query: String,
}

impl ListArgs {
    /// From the `order_by`, `order_direction` and `query` fields of a request.
    pub fn new(order_by: i32, order_direction: i32, query: String) -> Self {
        Self {
            order: SortRequest::new(order_by, order_direction),
            query,
        }
    }

    /// Checks the sort first, then the query.
    pub fn resolve<F: SortField>(&self, page: Page) -> Result<ListQuery<F>, TenancyError> {
        Ok(ListQuery {
            sort: self.order.resolve()?,
            text: resolve_query_text(&self.query)?,
            limit: page.limit,
            offset: page.offset,
        })
    }
}

/// Refuses a NUL, trims, refuses more than 200 characters. `None`: no filter.
pub fn resolve_query_text(raw: &str) -> Result<Option<String>, TenancyError> {
    // Postgres rejects a zero byte in text.
    if raw.contains('\0') {
        return Err(TenancyError::InvalidPagination);
    }
    let text = raw.trim();
    // The length drives the cost of `LIKE`.
    if text.chars().count() > MAX_QUERY_CHARS {
        return Err(TenancyError::InvalidPagination);
    }
    Ok((!text.is_empty()).then(|| text.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use paigasus_iam_core::NodeSortField;

    #[test]
    fn the_effective_sort_follows_the_request() {
        let r = |field, direction| SortRequest { field, direction }.resolve::<NodeSortField>();
        assert_eq!(
            r(0, 0),
            Ok(Sort {
                field: NodeSortField::CreatedAt,
                direction: SortDirection::Asc
            })
        );
        assert_eq!(r(1, 1), r(0, 0), "an explicit default sort is the default sort");
        assert_eq!(
            r(2, 2),
            Ok(Sort {
                field: NodeSortField::Name,
                direction: SortDirection::Desc
            })
        );
        for (field, direction) in [(0, 1), (99, 1), (-1, 1), (0, 99)] {
            assert_eq!(r(field, direction), Err(TenancyError::InvalidSort("order_by")), "{field} {direction}");
        }
        for (field, direction) in [(2, 0), (2, 3), (2, -1)] {
            assert_eq!(r(field, direction), Err(TenancyError::InvalidSort("order_direction")), "{field} {direction}");
        }
    }

    #[test]
    fn the_sort_is_checked_before_the_query() {
        let args = ListArgs {
            order: SortRequest { field: 99, direction: 1 },
            query: "a".repeat(201),
        };
        let page = Page::new(None, None).unwrap();
        assert_eq!(args.resolve::<NodeSortField>(page), Err(TenancyError::InvalidSort("order_by")));
    }

    #[test]
    fn the_query_text_is_trimmed_and_limited() {
        assert_eq!(resolve_query_text(""), Ok(None));
        assert_eq!(resolve_query_text("   "), Ok(None));
        assert_eq!(resolve_query_text("  Ann "), Ok(Some("Ann".to_string())));
        assert_eq!(resolve_query_text(&"ä".repeat(200)), Ok(Some("ä".repeat(200))));
        assert_eq!(resolve_query_text(&"a".repeat(201)), Err(TenancyError::InvalidPagination));
        assert_eq!(resolve_query_text("a\0b"), Err(TenancyError::InvalidPagination));
    }
}
