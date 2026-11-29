// SPDX-License-Identifier: Apache-2.0
//! A compile-time guard against a `Debug` impl on a raw-content type (SMA-760, spec 5.1).
//!
//! A type that holds tool-call arguments, tool results or SSE bytes must not derive `Debug`.
//! A derived `Debug` prints every field, so a `{:?}` in a log line would leak the raw content.
//! Such a type has either no `Debug` impl or a hand-written one that redacts.
//!
//! [`assert_no_debug!`] lists the types that must have no `Debug` impl. It fails to compile
//! with `E0283` when one of them gains `Debug`. The technique is the one that
//! `static_assertions::assert_not_impl_any!` uses, written out here to avoid a dependency.
//!
//! This file is a copy. `paigasus-gateway-core/src/debug_guard.rs` holds the twin (spec 5.2).

/// Fails the build when any listed type implements [`core::fmt::Debug`].
macro_rules! assert_no_debug {
    ($($ty:ty),+ $(,)?) => {
        const _: fn() = || {
            trait AmbiguousIfDebug<A> {
                fn some_item() {}
            }
            impl<T: ?Sized> AmbiguousIfDebug<()> for T {}
            #[allow(dead_code)]
            struct Invalid;
            impl<T: ?Sized + ::core::fmt::Debug> AmbiguousIfDebug<Invalid> for T {}
            $( let _ = <$ty as AmbiguousIfDebug<_>>::some_item; )+
        };
    };
}
pub(crate) use assert_no_debug;
