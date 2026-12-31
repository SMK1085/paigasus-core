// SPDX-License-Identifier: Apache-2.0

//! The model setting `ask_stream_usage` (SMA-1124). It is off when no writer set it.

use paigasus_proto::paigasus::iam::v1::{Model, PutModelRequest, RouteModel};

#[test]
fn the_setting_is_off_and_absent_by_default() {
    assert!(!Model::default().ask_stream_usage);
    assert!(!RouteModel::default().ask_stream_usage);
    assert_eq!(PutModelRequest::default().ask_stream_usage, None);
}
