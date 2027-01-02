// SPDX-License-Identifier: Apache-2.0

//! A publisher whose result depends on the event id, for the outbox relay suites (SMA-490).
#![allow(dead_code)]

use std::collections::HashSet;
use std::sync::Mutex;

use async_trait::async_trait;
use paigasus_iam_core::{DomainEvent, EventPublisher, PublishError};
use uuid::Uuid;

/// A publisher that fails by event id: [`PublishError::Permanent`] for the ids in `permanent`, a
/// `Backend` error for the ids in `backend`. It records every other event as published.
#[derive(Default)]
pub struct SelectivePublisher {
    pub permanent: HashSet<Uuid>,
    pub backend: HashSet<Uuid>,
    /// `pub` only because `..SelectivePublisher::default()` needs every field visible. Read it
    /// through [`Self::published`].
    pub published: Mutex<Vec<Uuid>>,
}

impl SelectivePublisher {
    /// The ids of the published events, in publish order.
    pub fn published(&self) -> Vec<Uuid> {
        self.published.lock().unwrap().clone()
    }
}

#[async_trait]
impl EventPublisher for SelectivePublisher {
    async fn publish(&self, ev: &DomainEvent) -> Result<(), PublishError> {
        if self.permanent.contains(&ev.id) {
            return Err(PublishError::Permanent(Box::new(std::io::Error::other("payload too large"))));
        }
        if self.backend.contains(&ev.id) {
            return Err(PublishError::Backend(Box::new(std::io::Error::other("broker away"))));
        }
        self.published.lock().unwrap().push(ev.id);
        Ok(())
    }
}
