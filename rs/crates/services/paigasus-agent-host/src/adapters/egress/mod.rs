// SPDX-License-Identifier: Apache-2.0

//! The agent-host side of the egress proxy (SMA-919).

pub mod control_client;
pub mod run_registrar;
pub mod sidecar_sealer;

pub use control_client::{ControlCallError, ControlClient};
pub use run_registrar::{RunRegistrar, RunRegistration, SidecarRunRegistrar};
pub use sidecar_sealer::SidecarSealer;
