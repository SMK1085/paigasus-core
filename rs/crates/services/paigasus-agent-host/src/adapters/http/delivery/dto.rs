// SPDX-License-Identifier: Apache-2.0

//! The bodies and the answers of the REST delivery settings routes (SMA-792 spec §5.4), and the
//! two helpers that the gRPC service shares: the `HH:MM` text of the quiet hours and the name of
//! a channel kind.

use jiff::civil::Time;
use paigasus_agent_host_core::outbox::{ChannelKind, ChannelRecord, DeadDelivery, DeliverySettings, DeliveryView, QuietHours};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::application::agents::AdminError;

/// The body of `PUT .../delivery`.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SettingsBody {
    pub time_zone: String,
    #[serde(default)]
    pub quiet_hours: Option<QuietBody>,
}

/// A quiet-hours window of a body.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct QuietBody {
    pub start: String,
    pub end: String,
}

/// The body of `PUT .../delivery/channels/{kind}`. `enabled` is required: a missing value is
/// not read as `true`, so a REST write and a gRPC write mean the same.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChannelBody {
    #[serde(default)]
    pub target: Option<String>,
    pub enabled: bool,
    #[serde(default)]
    pub rate_limit_per_hour: Option<u32>,
}

/// Read `HH:MM`. Nothing else is accepted.
pub fn parse_hhmm(raw: &str) -> Result<Time, AdminError> {
    let invalid = || AdminError::InvalidField("quiet_hours");
    let bytes = raw.as_bytes();
    if bytes.len() != 5 || bytes[2] != b':' || !bytes.iter().enumerate().all(|(i, b)| i == 2 || b.is_ascii_digit()) {
        return Err(invalid());
    }
    let hour: i8 = raw[..2].parse().map_err(|_| invalid())?;
    let minute: i8 = raw[3..].parse().map_err(|_| invalid())?;
    Time::new(hour, minute, 0, 0).map_err(|_| invalid())
}

/// Write `HH:MM`.
pub fn format_hhmm(time: Time) -> String {
    format!("{:02}:{:02}", time.hour(), time.minute())
}

/// The settings of a request. Both ends or none.
pub fn settings_of(time_zone: String, quiet: Option<(&str, &str)>) -> Result<DeliverySettings, AdminError> {
    let quiet = quiet
        .map(|(start, end)| {
            Ok::<_, AdminError>(QuietHours {
                start: parse_hhmm(start)?,
                end: parse_hhmm(end)?,
            })
        })
        .transpose()?;
    Ok(DeliverySettings { time_zone, quiet })
}

/// The path name of a channel kind.
pub fn kind_of(raw: &str) -> Result<ChannelKind, AdminError> {
    ChannelKind::parse(raw).ok_or(AdminError::InvalidField("kind"))
}

fn channel_json(channel: &ChannelRecord) -> Value {
    json!({
        "id": channel.id,
        "kind": channel.kind.as_str(),
        "target": channel.target,
        "enabled": channel.enabled,
        "rate_limit_per_hour": channel.rate_limit_per_hour,
        "updated_at": channel.updated_at.to_string(),
        "updated_by": channel.updated_by,
    })
}

/// The JSON answer of a channel.
pub fn channel_value(channel: &ChannelRecord) -> Value {
    channel_json(channel)
}

/// The JSON answer of the settings and the channels. `settings` is `null` until a first write.
pub fn view_json(view: &DeliveryView) -> Value {
    let settings = view.settings.as_ref().map(|(settings, at, by)| {
        json!({
            "time_zone": settings.time_zone,
            "quiet_hours": settings.quiet.map(|q| json!({ "start": format_hhmm(q.start), "end": format_hhmm(q.end) })),
            "updated_at": at.to_string(),
            "updated_by": by,
        })
    });
    json!({ "settings": settings, "channels": view.channels.iter().map(channel_json).collect::<Vec<_>>() })
}

/// The JSON answer of a dead delivery.
pub fn dead_json(dead: &DeadDelivery) -> Value {
    json!({
        "delivery": dead.id,
        "message": dead.message.uuid(),
        "channel_kind": dead.channel_kind.map(ChannelKind::as_str),
        "subject": dead.subject,
        "last_error": dead.last_error,
        "created_at": dead.created_at.to_string(),
        "attempts": dead.attempts,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hhmm_is_strict() {
        assert_eq!(format_hhmm(parse_hhmm("22:05").unwrap()), "22:05");
        for bad in ["", "2:05", "22:5", "24:00", "12:60", "12-30", "ab:cd", "+1:00", "22:05:00"] {
            assert_eq!(parse_hhmm(bad), Err(AdminError::InvalidField("quiet_hours")), "{bad}");
        }
    }

    #[test]
    fn a_kind_outside_the_two_is_an_invalid_field() {
        assert_eq!(kind_of("sms"), Err(AdminError::InvalidField("kind")));
        assert_eq!(kind_of("email"), Ok(ChannelKind::Email));
    }
}
