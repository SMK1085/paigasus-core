// SPDX-License-Identifier: Apache-2.0

//! The sandbox port of a run (SMA-925, spec §5.4 and §5.5).
//!
//! The worker opens one sandbox run for each run that has the Bash tool. It keeps the
//! `SandboxRun` until the run ends, and then calls `close`. An error of `open` maps to a run
//! outcome with `open_outcome`. No sandbox error is deterministic: each one comes from the host,
//! the pod or the sidecar, not from the event (decision D1).

use async_trait::async_trait;
use paigasus_agent_host_core::ids::{AgentId, InboxId, PrincipalId, RunId};
use paigasus_agent_host_core::run::LeaseToken;
use paigasus_egress_core::ControlErrorCode;
use uuid::Uuid;

use crate::adapters::sandbox::SandboxTooling;

/// The name of the Bash tool.
pub const BASH_TOOL_NAME: &str = "Bash";

/// The values that open a sandbox run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SandboxOpen {
    pub run: RunId,
    pub inbox: InboxId,
    pub lease_token: LeaseToken,
    /// The run start plus the run timeout.
    pub deadline: chrono::DateTime<chrono::Utc>,
    pub org: Uuid,
    pub principal: PrincipalId,
    pub agent: AgentId,
}

/// Why `open` failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SandboxOpenError {
    /// The connect to the control socket failed, or the control time limit ended.
    Unreachable,
    /// The sidecar answered with a code that has no variant of its own: `capacity`,
    /// `store_unavailable`, `internal` or `seal_failed`.
    Sidecar(ControlErrorCode),
    /// The sidecar answered `refused`: the registration predicate failed.
    Refused,
    /// The sidecar answered `bad_request`, for example from two binaries of different versions.
    BadRequest,
    /// A reply with the wrong `id` or the wrong variant.
    Protocol,
    /// A local I/O error: `mkdir`, a full disk, the bundle write.
    LocalIo(String),
    /// The store read of the description data failed.
    DescriptionRead(String),
    /// The backend build failed, or the platform has no namespace sandbox. The text is the
    /// Helikon detail. Log it at `debug` only, through `detail()`.
    Build(String),
}

/// The fixed cause text of a failed backend build.
pub const BACKEND_BUILD_CAUSE: &str = "the sandbox backend build failed";

impl SandboxOpenError {
    /// The Helikon detail of a failed backend build, for a `debug` line only. The text can hold
    /// host paths, so it never goes into the cause text of `open_outcome` or an `error` line.
    #[must_use]
    pub fn detail(&self) -> Option<&str> {
        match self {
            Self::Build(detail) => Some(detail),
            _ => None,
        }
    }
}

/// The cause of a `HostFault` of the sandbox. Each cause has its own runbook entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SandboxFault {
    SidecarUnreachable,
    SidecarError,
    RegistrationRefused,
    BadRequest,
    Protocol,
    LocalIo,
    BackendBuild,
}

impl SandboxFault {
    /// Every cause.
    #[cfg(test)]
    const ALL: [Self; 7] = [
        Self::SidecarUnreachable,
        Self::SidecarError,
        Self::RegistrationRefused,
        Self::BadRequest,
        Self::Protocol,
        Self::LocalIo,
        Self::BackendBuild,
    ];

    /// The snake_case name of the cause.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::SidecarUnreachable => "sidecar_unreachable",
            Self::SidecarError => "sidecar_error",
            Self::RegistrationRefused => "registration_refused",
            Self::BadRequest => "bad_request",
            Self::Protocol => "protocol",
            Self::LocalIo => "local_io",
            Self::BackendBuild => "backend_build",
        }
    }

    /// The runbook entry of the cause.
    #[must_use]
    pub fn runbook(self) -> &'static str {
        match self {
            Self::SidecarUnreachable => "docs/ops/RUNBOOK-agent-host.md#sandbox-fault-sidecar_unreachable",
            Self::SidecarError => "docs/ops/RUNBOOK-agent-host.md#sandbox-fault-sidecar_error",
            Self::RegistrationRefused => "docs/ops/RUNBOOK-agent-host.md#sandbox-fault-registration_refused",
            Self::BadRequest => "docs/ops/RUNBOOK-agent-host.md#sandbox-fault-bad_request",
            Self::Protocol => "docs/ops/RUNBOOK-agent-host.md#sandbox-fault-protocol",
            Self::LocalIo => "docs/ops/RUNBOOK-agent-host.md#sandbox-fault-local_io",
            Self::BackendBuild => "docs/ops/RUNBOOK-agent-host.md#sandbox-fault-backend_build",
        }
    }
}

/// The run outcome of an open error.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OpenOutcome {
    /// The lease is gone. The run ends as a lease loss does.
    Drop,
    /// The handling of a store error at run start.
    Transient(String),
    /// A fault of the host, the pod or the sidecar, with the cause text of the log line.
    HostFault(SandboxFault, String),
}

/// The table of spec §5.4. `lease_lost` is `keeper.is_lost()` at the time of the error. The worker
/// first handles a lost lease and a shutdown for every error, so `lease_lost` is true here only when
/// the lease goes between that check and this call.
#[must_use]
pub fn open_outcome(e: &SandboxOpenError, lease_lost: bool) -> OpenOutcome {
    let fault = |fault: SandboxFault, text: String| OpenOutcome::HostFault(fault, text);
    match e {
        SandboxOpenError::Unreachable => fault(
            SandboxFault::SidecarUnreachable,
            "the egress sidecar did not answer RegisterRun: the connect failed or the control time limit ended".to_owned(),
        ),
        SandboxOpenError::Refused | SandboxOpenError::Sidecar(ControlErrorCode::Refused) => {
            if lease_lost {
                OpenOutcome::Drop
            } else {
                fault(
                    SandboxFault::RegistrationRefused,
                    "the egress sidecar refused RegisterRun while the lease is held. The likely cause: the lease holder does \
                     not start with `<HOSTNAME>/`. Check `setHostnameAsFQDN` and the HOSTNAME of the pod"
                        .to_owned(),
                )
            }
        }
        SandboxOpenError::BadRequest | SandboxOpenError::Sidecar(ControlErrorCode::BadRequest) => fault(
            SandboxFault::BadRequest,
            "the egress sidecar answered bad_request to RegisterRun. The likely cause: the agent host and the sidecar have different versions".to_owned(),
        ),
        SandboxOpenError::Sidecar(code) => fault(SandboxFault::SidecarError, format!("the egress sidecar answered {} to RegisterRun", code.as_str())),
        SandboxOpenError::Protocol => fault(SandboxFault::Protocol, "the egress sidecar sent a reply with the wrong id or the wrong variant".to_owned()),
        SandboxOpenError::LocalIo(e) => fault(SandboxFault::LocalIo, format!("a local I/O step of the sandbox open failed: {e}")),
        // The Helikon text can hold host paths. It stays out of the cause text: see `detail`.
        SandboxOpenError::Build(_) => fault(SandboxFault::BackendBuild, BACKEND_BUILD_CAUSE.to_owned()),
        SandboxOpenError::DescriptionRead(e) => OpenOutcome::Transient(e.clone()),
    }
}

/// One open sandbox run. The worker keeps it for the whole run and calls `close` at every end.
#[async_trait]
pub trait SandboxRun: Send {
    /// The read-only value that the Bash tool of the run uses.
    fn tooling(&self) -> SandboxTooling;
    /// Stop the connector, unregister the run and delete its directory.
    async fn close(self: Box<Self>);
}

/// Opens sandbox runs.
#[async_trait]
pub trait SandboxProvider: Send + Sync {
    async fn open(&self, req: &SandboxOpen) -> Result<Box<dyn SandboxRun>, SandboxOpenError>;
}

#[cfg(test)]
mod tests {
    use super::*;

    fn host_fault(outcome: &OpenOutcome) -> Option<SandboxFault> {
        match outcome {
            OpenOutcome::HostFault(fault, _) => Some(*fault),
            _ => None,
        }
    }

    #[test]
    fn the_open_outcomes_follow_the_spec_table() {
        use ControlErrorCode as C;
        use SandboxFault as F;
        use SandboxOpenError as E;
        let rows: Vec<(E, bool, Option<F>)> = vec![
            (E::Unreachable, false, Some(F::SidecarUnreachable)),
            (E::Unreachable, true, Some(F::SidecarUnreachable)),
            (E::Sidecar(C::Capacity), false, Some(F::SidecarError)),
            (E::Sidecar(C::StoreUnavailable), false, Some(F::SidecarError)),
            (E::Sidecar(C::Internal), false, Some(F::SidecarError)),
            (E::Sidecar(C::SealFailed), false, Some(F::SidecarError)),
            (E::BadRequest, false, Some(F::BadRequest)),
            (E::Sidecar(C::BadRequest), false, Some(F::BadRequest)),
            (E::Refused, false, Some(F::RegistrationRefused)),
            (E::Sidecar(C::Refused), false, Some(F::RegistrationRefused)),
            (E::Protocol, false, Some(F::Protocol)),
            (E::LocalIo("disk full".into()), false, Some(F::LocalIo)),
            (E::Build("no landlock".into()), false, Some(F::BackendBuild)),
        ];
        for (error, lost, want) in rows {
            let outcome = open_outcome(&error, lost);
            assert_eq!(host_fault(&outcome), want, "{error:?} lost={lost}: {outcome:?}");
        }
        // `refused` with a lost lease is a lease loss.
        assert_eq!(open_outcome(&E::Refused, true), OpenOutcome::Drop);
        assert_eq!(open_outcome(&E::Sidecar(C::Refused), true), OpenOutcome::Drop);
        // The text of `refused` names the likely cause.
        let OpenOutcome::HostFault(_, text) = open_outcome(&E::Refused, false) else {
            panic!("not a host fault");
        };
        assert!(text.contains("HOSTNAME") && text.contains("setHostnameAsFQDN"), "{text}");
        // A store read error is the handling of a store error at run start.
        assert_eq!(open_outcome(&E::DescriptionRead("pg down".into()), false), OpenOutcome::Transient("pg down".into()));
        assert_eq!(open_outcome(&E::DescriptionRead("pg down".into()), true), OpenOutcome::Transient("pg down".into()));
        // The cause text carries the detail of a local error.
        let OpenOutcome::HostFault(_, text) = open_outcome(&E::LocalIo("disk full".into()), false) else {
            panic!("not a host fault");
        };
        assert!(text.contains("disk full"), "{text}");
    }

    #[test]
    fn a_build_detail_stays_out_of_the_cause_text() {
        let detail = "OS sandbox configuration: rootfs_dir must be a directory: /opt/paigasus/rootfs";
        let error = SandboxOpenError::Build(detail.to_owned());
        assert_eq!(open_outcome(&error, false), OpenOutcome::HostFault(SandboxFault::BackendBuild, BACKEND_BUILD_CAUSE.to_owned()));
        assert_eq!(error.detail(), Some(detail));
        assert_eq!(SandboxOpenError::LocalIo("disk full".into()).detail(), None);
        assert_eq!(SandboxOpenError::Unreachable.detail(), None);
    }

    #[test]
    fn every_fault_has_a_runbook_anchor() {
        for fault in SandboxFault::ALL {
            let anchor = fault.runbook();
            assert!(anchor.starts_with("docs/ops/RUNBOOK-agent-host.md#sandbox-fault-"), "{anchor}");
            assert!(anchor.ends_with(fault.as_str()), "{anchor} {}", fault.as_str());
        }
        let mut names: Vec<_> = SandboxFault::ALL.iter().map(|f| f.as_str()).collect();
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), SandboxFault::ALL.len());
    }

    /// The GitHub slug of a heading: lower case, spaces to `-`, and every character that is not
    /// alphanumeric, `-` or `_` dropped.
    fn slug(heading: &str) -> String {
        heading
            .trim()
            .to_lowercase()
            .chars()
            .map(|c| if c == ' ' { '-' } else { c })
            .filter(|c| c.is_alphanumeric() || *c == '-' || *c == '_')
            .collect()
    }

    #[test]
    fn every_fault_anchor_is_a_runbook_heading() {
        use crate::adapters::sandbox::probe::{RUNBOOK_SANDBOX, STEP_DRY_BUILD, STEP_ROOTFS_CA_ROOTS, STEP_UNSUPPORTED_PLATFORM};
        let runbook = include_str!("../../../../../../docs/ops/RUNBOOK-agent-host.md");
        let headings: Vec<String> = runbook.lines().filter(|l| l.starts_with('#')).map(|l| slug(l.trim_start_matches('#'))).collect();
        let has = |anchor: &str| headings.iter().any(|h| h == anchor);
        let page = "docs/ops/RUNBOOK-agent-host.md#";
        for fault in SandboxFault::ALL {
            let anchor = fault.runbook().strip_prefix(page).expect("the runbook page");
            assert!(has(anchor), "no runbook heading has the slug {anchor}");
        }
        let section = RUNBOOK_SANDBOX.strip_prefix(page).expect("the runbook page");
        assert!(has(section), "no runbook heading has the slug {section}");
        for step in [STEP_UNSUPPORTED_PLATFORM, STEP_ROOTFS_CA_ROOTS, STEP_DRY_BUILD] {
            let heading = format!("#### Probe step: {step}");
            assert!(runbook.lines().any(|l| l.trim_end() == heading), "no runbook entry `{heading}`");
        }
    }
}
