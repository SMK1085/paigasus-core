// SPDX-License-Identifier: Apache-2.0

//! Reads of the worker raced against a lost lease and a shutdown (F6).
//!
//! The worker reads the store before a run and during a compaction: the agent, the memory, the
//! compaction guard and the session tail. A read on Postgres has no timeout, and a lock can make it
//! wait. [`guarded`] stops such a read when the keeper finds the lease lost, or when the shutdown
//! token is cancelled. The caller then ends the run or the compaction in the same way as after a
//! model call.
//!
//! What bounds a hung read:
//!
//! - A shutdown stops it at once, so the worker can release the lease and give back the attempt
//!   before `drain` aborts the pool.
//! - A lost lease stops it at once. The keeper finds the lease lost when the store says so, or when
//!   its local deadline (the ttl less one heartbeat interval) passes with no successful heartbeat.
//!   So a read that hangs because the database does not answer also ends at the local deadline:
//!   the heartbeats fail too.
//! - The heartbeat runs in its own task on the separate lease pool, not on the main pool. When the
//!   database answers the heartbeat but a lock holds the read, the lease stays live. The read then
//!   waits until the lock goes or a shutdown comes. The lease deadline does not bound this case, and this module adds
//!   no timeout for it. A timeout would make a slow read a back-off, and the back-off would use an
//!   attempt of each claimed event.
//!
//! Drop safety: the race drops the read future when it loses. Every wrapped read is a plain query
//! outside a transaction, or an object store call, so a drop changes no data. sqlx 0.9 gives the
//! connection back to the pool in a spawned task. That task first waits until the server ends the
//! query, then pings the connection. So the connection stays busy until the lock goes, and the pool
//! does not use it in a bad state. The query is not cancelled on the server. The caller drops the
//! memory workspace of an interrupted read, so a part-filled workspace cache is not used. A dropped
//! `OnceCell::get_or_try_init` leaves the cell empty, and the next call reads again.

use std::future::Future;

use tokio_util::sync::CancellationToken;

use crate::application::lease_keeper::LeaseKeeper;

/// Why a guarded read did not finish.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Interrupted {
    /// The keeper found the lease lost. Nothing more may be written under it.
    LeaseLost,
    /// The shutdown token was cancelled.
    Shutdown,
}

/// Run `read`, but stop it when the lease is lost or at a shutdown. A lost lease wins over a
/// shutdown, and both win over a read that is ready at the same poll: no work goes on after a
/// lost lease, and a shutdown takes no new step.
pub(crate) async fn guarded<T>(keeper: &LeaseKeeper, shutdown: &CancellationToken, read: impl Future<Output = T>) -> Result<T, Interrupted> {
    let lost = keeper.cancellation();
    tokio::select! {
        biased;
        () = lost.cancelled() => Err(Interrupted::LeaseLost),
        () = shutdown.cancelled() => Err(Interrupted::Shutdown),
        value = read => Ok(value),
    }
}
