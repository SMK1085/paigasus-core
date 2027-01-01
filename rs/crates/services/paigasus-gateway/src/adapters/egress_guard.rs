// SPDX-License-Identifier: Apache-2.0

//! The guarded egress clients that the MCP clients (SMA-756 § 5.8) and the model clients (SMA-986
//! § 5.5 step 9) share. One place builds them, so the two cannot drift apart.
//!
//! For one set of private targets, [`EgressGuard::build`] gives:
//! - one shared `https` client for the orgs with no private target: global addresses only;
//! - for each org with a private target, one `https` client (global addresses and the org's CIDRs)
//!   and one `http` client (the org's CIDRs only).
//!
//! Each client has no proxy (a proxy from `HTTPS_PROXY` would bypass the address check), follows
//! no redirect, and resolves names through a [`FilteringResolver`] with the policy of the client.
//! Every policy refuses the addresses of the gateway's own dependencies, also inside a private
//! target. When one of them is a loopback address, every policy refuses the whole loopback range
//! (`127.0.0.0/8` and `::1/128`): a dependency bound to `0.0.0.0` answers on every loopback address,
//! so a private target that covers `127.0.0.0/8` would reach it through `127.0.0.2`. A
//! private-target CIDR that does not parse is left out (the config validation refuses it at boot),
//! so a bad block only narrows what the org may reach.
//!
//! An IP-literal host does not reach a resolver. The caller checks it with [`Guarded::permits`].
//!
//! SMA-1040: a guard can also have a [`DenyList`]: addresses that resolve while the gateway runs. Each
//! lookup and each check of an IP literal reads the list as it is then.

use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::Arc;

use paigasus_net_guard::{AddressPolicy, Cidr, FilteringResolver, Lookup, TargetRefused, canonical};
use reqwest::ClientBuilder;
use reqwest::redirect::Policy;
use uuid::Uuid;

use crate::adapters::deny_list::{DenyList, DenyLookup};
use crate::config::PrivateTarget;

const LOOPBACK_V4: &str = "127.0.0.0/8";
const LOOPBACK_V6: &str = "::1/128";

/// A client and the address policy of its resolver.
pub(crate) struct Guarded {
    pub(crate) client: reqwest::Client,
    pub(crate) policy: AddressPolicy,
    denied: Option<Arc<DenyList>>,
}

impl Guarded {
    /// The rules of the resolver of this client, for the address of an IP-literal host.
    pub(crate) fn permits(&self, ip: IpAddr) -> bool {
        self.policy.permits(ip) && !self.denied.as_ref().is_some_and(|d| d.denies(ip))
    }
}

/// The two clients of an org with a private target.
pub(crate) struct OrgClients {
    pub(crate) https: Guarded,
    pub(crate) http: Guarded,
}

/// The guarded clients of one set of private targets.
pub(crate) struct GuardedClients {
    pub(crate) global: Guarded,
    pub(crate) orgs: HashMap<Uuid, OrgClients>,
}

/// True when the error chain holds a `T`. `source` of an [`std::io::Error`] skips the error inside it,
/// so the walk also looks there, also in an `io::Error` inside an `io::Error`.
pub(crate) fn chain_holds<T: std::error::Error + 'static>(error: &reqwest::Error) -> bool {
    fn holds<T: std::error::Error + 'static>(error: &(dyn std::error::Error + 'static)) -> bool {
        error.is::<T>() || error.downcast_ref::<std::io::Error>().and_then(std::io::Error::get_ref).is_some_and(|inner| holds::<T>(inner))
    }
    let mut next: Option<&(dyn std::error::Error + 'static)> = Some(error);
    while let Some(e) = next {
        if holds::<T>(e) {
            return true;
        }
        next = e.source();
    }
    false
}

/// True when the error chain holds the [`TargetRefused`] of the resolver.
pub(crate) fn refused_by_resolver(error: &reqwest::Error) -> bool {
    chain_holds::<TargetRefused>(error)
}

/// The scheme of a target URL that [`GuardedClients::pick`] does not serve for the org.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct SchemeRefused;

impl GuardedClients {
    /// The client for `org` and `scheme`, and whether it is the client of the org's private target.
    /// Plain `http` exists only for an org with a private target.
    pub(crate) fn pick(&self, org: Uuid, scheme: &str) -> Result<(&Guarded, bool), SchemeRefused> {
        match (scheme, self.orgs.get(&org)) {
            ("https", Some(o)) => Ok((&o.https, true)),
            ("https", None) => Ok((&self.global, false)),
            ("http", Some(o)) => Ok((&o.http, true)),
            _ => Err(SchemeRefused),
        }
    }
}

/// What every guarded client shares: the denied addresses and the name lookup.
pub(crate) struct EgressGuard {
    deps: Vec<IpAddr>,
    denied_nets: Vec<Cidr>,
    lookup: Arc<dyn Lookup>,
    denied: Option<Arc<DenyList>>,
}

impl EgressGuard {
    /// `deps` are the addresses of the gateway's own dependencies; every client refuses them.
    pub(crate) fn new(deps: Vec<IpAddr>, lookup: Arc<dyn Lookup>) -> Self {
        let denied_nets: Vec<Cidr> = if deps.iter().any(|ip| ip.is_loopback() || canonical(*ip).is_loopback()) {
            vec![LOOPBACK_V4.parse().expect("a built-in CIDR"), LOOPBACK_V6.parse().expect("a built-in CIDR")]
        } else {
            Vec::new()
        };
        EgressGuard {
            deps,
            denied_nets,
            lookup,
            denied: None,
        }
    }

    /// Every client also refuses the addresses of `denied`, as the list is at the time of the call.
    pub(crate) fn with_deny_list(mut self, denied: Option<Arc<DenyList>>) -> Self {
        self.denied = denied;
        self
    }

    fn policy(&self, allow_global: bool, allowed: Vec<Cidr>) -> AddressPolicy {
        AddressPolicy {
            allow_global,
            allowed,
            denied: self.deps.clone(),
            denied_nets: self.denied_nets.clone(),
        }
    }

    /// Build the clients for `targets`. `build` makes one `reqwest::Client`: it starts a builder
    /// with its own options (timeouts, CA bundle), passes it through the guard options it is given,
    /// and builds it.
    ///
    /// # Errors
    /// The first error of `build`.
    pub(crate) fn build<E>(&self, targets: &[PrivateTarget], build: impl Fn(&dyn Fn(ClientBuilder) -> ClientBuilder) -> Result<reqwest::Client, E>) -> Result<GuardedClients, E> {
        let lookup: Arc<dyn Lookup> = match &self.denied {
            Some(denied) => Arc::new(DenyLookup {
                inner: Arc::clone(&self.lookup),
                denied: Arc::clone(denied),
            }),
            None => Arc::clone(&self.lookup),
        };
        let make = |policy: AddressPolicy, https_only: bool| -> Result<Guarded, E> {
            let resolver = Arc::new(FilteringResolver::new(Arc::clone(&lookup), policy.clone()));
            let configure = move |b: ClientBuilder| b.no_proxy().redirect(Policy::none()).https_only(https_only).dns_resolver(Arc::clone(&resolver));
            let client = build(&configure)?;
            Ok(Guarded {
                client,
                policy,
                denied: self.denied.clone(),
            })
        };
        let global = make(self.policy(true, Vec::new()), true)?;
        let mut orgs = HashMap::new();
        for target in targets {
            let cidrs: Vec<Cidr> = target.cidrs.iter().filter_map(|c| c.parse().ok()).collect();
            let https = make(self.policy(true, cidrs.clone()), true)?;
            let http = make(self.policy(false, cidrs), false)?;
            orgs.insert(target.org, OrgClients { https, http });
        }
        Ok(GuardedClients { global, orgs })
    }
}
