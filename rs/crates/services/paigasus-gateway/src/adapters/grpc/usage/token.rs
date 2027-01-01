// SPDX-License-Identifier: Apache-2.0

//! The page token of `ListUsageRecords` (SMA-1158): base64url of a version byte, the time and the id
//! of the last record of a page, and a short digest of the query.
//!
//! The digest is not a secret and not a control of access: it only refuses a token that a client
//! uses with another query. The view of the caller limits each read, so a token that a caller makes
//! by hand only moves the start of a page inside that view.

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use chrono::DateTime;
use sha2::{Digest as _, Sha256};
use uuid::Uuid;

use crate::domain::usage::UsageOutcome;
use crate::domain::usage_read::{CallsFilter, RecordKey, RecordsQuery, UsageView};

const VERSION: u8 = 1;
const TAG: usize = 16;
/// The version, the time, the id and the tag.
const LENGTH: usize = 1 + 8 + 16 + TAG;

/// A digest of the view and of each value of `query` that selects records. Each value has its length
/// before it, so no two queries give the same bytes.
fn digest(view: &UsageView, query: &RecordsQuery) -> [u8; TAG] {
    let mut hash = Sha256::new();
    let mut part = |value: &[u8]| {
        hash.update((value.len() as u64).to_be_bytes());
        hash.update(value);
    };
    part(view.scope().prn().as_bytes());
    part(view.own_principal().unwrap_or("").as_bytes());
    part(&query.range.since.timestamp_micros().to_be_bytes());
    part(&query.range.until.timestamp_micros().to_be_bytes());
    let filter = &query.filter;
    part(&[match filter.calls {
        CallsFilter::User => 0,
        CallsFilter::System => 1,
        CallsFilter::All => 2,
    }]);
    let id = |id: Option<Uuid>| id.map(|id| id.as_bytes().to_vec()).unwrap_or_default();
    part(&id(filter.team_id));
    part(&id(filter.project_id));
    part(&id(filter.api_key_id));
    part(filter.principal_prn.as_deref().unwrap_or("").as_bytes());
    part(filter.model_name.as_deref().unwrap_or("").as_bytes());
    part(query.outcome.map_or("", UsageOutcome::as_str).as_bytes());
    part(&[u8::from(query.only_no_price), u8::from(query.only_estimated)]);
    part(&id(query.request_id));
    let mut tag = [0; TAG];
    tag.copy_from_slice(&hash.finalize()[..TAG]);
    tag
}

/// `before` and `page_size` of `query` are no part of the token.
#[must_use]
pub fn encode_token(view: &UsageView, query: &RecordsQuery, key: &RecordKey) -> String {
    let mut bytes = Vec::with_capacity(LENGTH);
    bytes.push(VERSION);
    bytes.extend_from_slice(&key.occurred_at.timestamp_micros().to_be_bytes());
    bytes.extend_from_slice(key.id.as_bytes());
    bytes.extend_from_slice(&digest(view, query));
    URL_SAFE_NO_PAD.encode(bytes)
}

/// `None` for a token that is broken or that belongs to another query.
#[must_use]
pub fn decode_token(view: &UsageView, query: &RecordsQuery, token: &str) -> Option<RecordKey> {
    let bytes: [u8; LENGTH] = URL_SAFE_NO_PAD.decode(token).ok()?.try_into().ok()?;
    let (version, rest) = bytes.split_first()?;
    let (micros, rest) = rest.split_first_chunk::<8>()?;
    let (id, tag) = rest.split_first_chunk::<16>()?;
    if *version != VERSION || tag != digest(view, query) {
        return None;
    }
    Some(RecordKey {
        occurred_at: DateTime::from_timestamp_micros(i64::from_be_bytes(*micros))?,
        id: Uuid::from_bytes(*id),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::adapters::grpc::usage::request::records_query;
    use crate::domain::usage_read::UsageScope;
    use paigasus_proto::paigasus::gateway::v1 as pb;

    const ORG: Uuid = Uuid::from_u128(0x0a);
    const NODE: Uuid = Uuid::from_u128(0x0b);

    fn query() -> RecordsQuery {
        let at = |seconds| Some(prost_types::Timestamp { seconds, nanos: 0 });
        records_query(&pb::ListUsageRecordsRequest {
            scope_prn: UsageScope::Organization { org: ORG }.prn(),
            since: at(1_000_000),
            until: at(2_000_000),
            ..Default::default()
        })
        .unwrap()
        .1
    }

    /// A view through the use case is not needed here: the token reads the scope and the principal.
    fn view(scope: UsageScope) -> UsageView {
        crate::test_support::usage_view(scope)
    }

    fn key() -> RecordKey {
        RecordKey {
            occurred_at: DateTime::from_timestamp_micros(1_500_000_000_001).unwrap(),
            id: Uuid::from_u128(0x77),
        }
    }

    fn organization() -> UsageView {
        view(UsageScope::Organization { org: ORG })
    }

    #[test]
    fn a_token_gives_back_its_key() {
        let token = encode_token(&organization(), &query(), &key());
        assert!(token.len() <= 256);
        assert_eq!(decode_token(&organization(), &query(), &token), Some(key()));
        // The page size is no part of the query of the token.
        let other = RecordsQuery { page_size: 7, ..query() };
        assert_eq!(decode_token(&organization(), &other, &token), Some(key()));
    }

    #[test]
    fn a_token_is_valid_only_for_its_query() {
        let token = encode_token(&organization(), &query(), &key());
        for other in [
            view(UsageScope::Organization { org: NODE }),
            view(UsageScope::Team { org: ORG, team: NODE }),
            view(UsageScope::Project { org: ORG, project: NODE }),
            crate::test_support::own_usage_view(ORG, "someone"),
        ] {
            assert_eq!(decode_token(&other, &query(), &token), None);
        }
        let own = encode_token(&crate::test_support::own_usage_view(ORG, "a"), &query(), &key());
        assert_eq!(decode_token(&crate::test_support::own_usage_view(ORG, "b"), &query(), &own), None);

        let changes: [fn(&mut RecordsQuery); 12] = [
            |q| q.range.since += chrono::TimeDelta::microseconds(1),
            |q| q.range.until += chrono::TimeDelta::microseconds(1),
            |q| q.filter.calls = CallsFilter::All,
            |q| q.filter.team_id = Some(NODE),
            |q| q.filter.project_id = Some(NODE),
            |q| q.filter.api_key_id = Some(NODE),
            |q| q.filter.principal_prn = Some("p".to_owned()),
            |q| q.filter.model_name = Some("m".to_owned()),
            |q| q.outcome = Some(UsageOutcome::Refused),
            |q| q.only_no_price = true,
            |q| q.only_estimated = true,
            |q| q.request_id = Some(NODE),
        ];
        for (index, change) in changes.iter().enumerate() {
            let mut changed = query();
            change(&mut changed);
            assert_eq!(decode_token(&organization(), &changed, &token), None, "change {index}");
        }
        // One id in the place of another one is another query.
        let team = RecordsQuery {
            filter: crate::domain::usage_read::ReadFilter {
                team_id: Some(NODE),
                ..query().filter
            },
            ..query()
        };
        let project = RecordsQuery {
            filter: crate::domain::usage_read::ReadFilter {
                project_id: Some(NODE),
                ..query().filter
            },
            ..query()
        };
        assert_eq!(decode_token(&organization(), &project, &encode_token(&organization(), &team, &key())), None);
    }

    #[test]
    fn a_broken_token_is_refused() {
        let token = encode_token(&organization(), &query(), &key());
        let bytes = URL_SAFE_NO_PAD.decode(&token).unwrap();
        let mut version = bytes.clone();
        version[0] = 2;
        let mut tag = bytes.clone();
        *tag.last_mut().unwrap() ^= 1;
        let mut long = bytes.clone();
        long.push(0);
        let mut no_time = bytes.clone();
        no_time[1..9].copy_from_slice(&i64::MAX.to_be_bytes());
        let mut broken: Vec<String> = [version, tag, long, no_time, bytes[..bytes.len() - 1].to_vec()].iter().map(|b| URL_SAFE_NO_PAD.encode(b)).collect();
        broken.extend(["".to_owned(), "!!!".to_owned(), format!("{token}=")]);
        for token in broken {
            assert_eq!(decode_token(&organization(), &query(), &token), None, "{token}");
        }
    }
}
