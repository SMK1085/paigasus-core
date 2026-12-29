// SPDX-License-Identifier: Apache-2.0

//! The gRPC `AgentService` of the agent host (SMA-852 spec §6.5, §6.6). It serves the same rules
//! as the REST routes: both transports call `AgentAdmin`.

pub mod agent_service;
pub mod approval_service;
pub mod credential_service;
pub mod delivery_service;
pub mod external_agent_service;
pub mod operator_service;
pub mod slot;
pub mod status;
pub mod tls;

pub use self::agent_service::AgentGrpcSlot;
pub use self::approval_service::ApprovalGrpcSlot;
pub use self::credential_service::CredentialGrpcSlot;
pub use self::delivery_service::DeliveryGrpcSlot;
pub use self::external_agent_service::{AgentRouteGrpcSlot, ExternalAgentGrpcSlot};
pub use self::operator_service::OperatorGrpcSlot;
pub use self::slot::GrpcSlot;
pub use self::status::to_status;
