// SPDX-License-Identifier: Apache-2.0

//! The sort and the text filter of a list request (SMA-1134).
//!
//! The number of a sort field is the number of its proto enum value. A keyset cursor holds the
//! same number. A sort field selects one fixed order in an adapter. No text from a request goes
//! into a statement.

/// The direction of a sort.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SortDirection {
    Asc,
    Desc,
}

impl SortDirection {
    /// The number of the proto enum value.
    #[must_use]
    pub fn number(self) -> i32 {
        match self {
            Self::Asc => 1,
            Self::Desc => 2,
        }
    }

    /// 0 and an unknown number give `None`.
    #[must_use]
    pub fn from_number(number: i32) -> Option<Self> {
        match number {
            1 => Some(Self::Asc),
            2 => Some(Self::Desc),
            _ => None,
        }
    }
}

/// A sort field and its direction.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Sort<F> {
    pub field: F,
    pub direction: SortDirection,
}

/// The sort fields of one list.
pub trait SortField: Copy + Eq + Sized {
    /// The sort of a request that names no sort.
    const DEFAULT: Sort<Self>;

    /// The number of the proto enum value.
    fn number(self) -> i32;

    /// 0 and an unknown number give `None`.
    fn from_number(number: i32) -> Option<Self>;
}

impl<F: SortField> Default for Sort<F> {
    fn default() -> Self {
        F::DEFAULT
    }
}

impl<F: SortField> Sort<F> {
    /// True when this is the default sort of the list.
    #[must_use]
    pub fn is_default(self) -> bool {
        self == F::DEFAULT
    }
}

/// The sort fields of organizations, teams and projects.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NodeSortField {
    CreatedAt,
    Name,
    Slug,
}

impl SortField for NodeSortField {
    const DEFAULT: Sort<Self> = Sort {
        field: Self::CreatedAt,
        direction: SortDirection::Asc,
    };

    fn number(self) -> i32 {
        match self {
            Self::CreatedAt => 1,
            Self::Name => 2,
            Self::Slug => 3,
        }
    }

    fn from_number(number: i32) -> Option<Self> {
        match number {
            1 => Some(Self::CreatedAt),
            2 => Some(Self::Name),
            3 => Some(Self::Slug),
            _ => None,
        }
    }
}

/// The sort fields of service accounts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ServiceAccountSortField {
    CreatedAt,
    Name,
}

impl SortField for ServiceAccountSortField {
    const DEFAULT: Sort<Self> = Sort {
        field: Self::CreatedAt,
        direction: SortDirection::Asc,
    };

    fn number(self) -> i32 {
        match self {
            Self::CreatedAt => 1,
            Self::Name => 2,
        }
    }

    fn from_number(number: i32) -> Option<Self> {
        match number {
            1 => Some(Self::CreatedAt),
            2 => Some(Self::Name),
            _ => None,
        }
    }
}

/// The sort fields of API keys.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ApiKeySortField {
    CreatedAt,
    ExpiresAt,
    LastUsedAt,
}

impl SortField for ApiKeySortField {
    const DEFAULT: Sort<Self> = Sort {
        field: Self::CreatedAt,
        direction: SortDirection::Asc,
    };

    fn number(self) -> i32 {
        match self {
            Self::CreatedAt => 1,
            Self::ExpiresAt => 2,
            Self::LastUsedAt => 3,
        }
    }

    fn from_number(number: i32) -> Option<Self> {
        match number {
            1 => Some(Self::CreatedAt),
            2 => Some(Self::ExpiresAt),
            3 => Some(Self::LastUsedAt),
            _ => None,
        }
    }
}

/// The sort fields of the user directory.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UserSortField {
    Name,
    Email,
}

impl SortField for UserSortField {
    const DEFAULT: Sort<Self> = Sort {
        field: Self::Name,
        direction: SortDirection::Asc,
    };

    fn number(self) -> i32 {
        match self {
            Self::Name => 1,
            Self::Email => 2,
        }
    }

    fn from_number(number: i32) -> Option<Self> {
        match number {
            1 => Some(Self::Name),
            2 => Some(Self::Email),
            _ => None,
        }
    }
}

/// The sort fields of dead letters. `Recorded` is the row id.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeadLetterSortField {
    Recorded,
    ParkedAt,
}

impl SortField for DeadLetterSortField {
    const DEFAULT: Sort<Self> = Sort {
        field: Self::Recorded,
        direction: SortDirection::Desc,
    };

    fn number(self) -> i32 {
        match self {
            Self::Recorded => 1,
            Self::ParkedAt => 2,
        }
    }

    fn from_number(number: i32) -> Option<Self> {
        match number {
            1 => Some(Self::Recorded),
            2 => Some(Self::ParkedAt),
            _ => None,
        }
    }
}

/// One page of an offset list: the sort, the text filter, and the window.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListQuery<F> {
    pub sort: Sort<F>,
    /// The checked search text. `None`: no filter.
    pub text: Option<String>,
    pub limit: u64,
    pub offset: u64,
}

impl<F: SortField> ListQuery<F> {
    /// A page with the default sort and no filter.
    #[must_use]
    pub fn page(limit: u64, offset: u64) -> Self {
        ListQuery {
            sort: Sort::default(),
            text: None,
            limit,
            offset,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn check<F: SortField + std::fmt::Debug>(fields: &[F]) {
        for &f in fields {
            assert_eq!(F::from_number(f.number()), Some(f), "{f:?}");
        }
        assert_eq!(F::from_number(0), None);
        assert_eq!(F::from_number(99), None);
    }

    #[test]
    fn each_field_round_trips_through_its_number() {
        check(&[NodeSortField::CreatedAt, NodeSortField::Name, NodeSortField::Slug]);
        check(&[ServiceAccountSortField::CreatedAt, ServiceAccountSortField::Name]);
        check(&[ApiKeySortField::CreatedAt, ApiKeySortField::ExpiresAt, ApiKeySortField::LastUsedAt]);
        check(&[UserSortField::Name, UserSortField::Email]);
        check(&[DeadLetterSortField::Recorded, DeadLetterSortField::ParkedAt]);

        assert_eq!(
            Sort::<NodeSortField>::default(),
            Sort {
                field: NodeSortField::CreatedAt,
                direction: SortDirection::Asc
            }
        );
        assert_eq!(
            Sort::<ServiceAccountSortField>::default(),
            Sort {
                field: ServiceAccountSortField::CreatedAt,
                direction: SortDirection::Asc
            }
        );
        assert_eq!(
            Sort::<ApiKeySortField>::default(),
            Sort {
                field: ApiKeySortField::CreatedAt,
                direction: SortDirection::Asc
            }
        );
        assert_eq!(
            Sort::<UserSortField>::default(),
            Sort {
                field: UserSortField::Name,
                direction: SortDirection::Asc
            }
        );
        assert_eq!(
            Sort::<DeadLetterSortField>::default(),
            Sort {
                field: DeadLetterSortField::Recorded,
                direction: SortDirection::Desc
            }
        );
    }
}
