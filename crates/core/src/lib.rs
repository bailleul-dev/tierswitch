//! # tierswitch-core
//!
//! Which language model provider answers a request: the order the user
//! set, the mode that shares requests among providers, and each provider's
//! health; its keys, their free quotas, and how a request fails over from
//! one key, model or provider to the next.
//!
//! The `domain` is pure: no I/O, no async. The `application` holds the
//! ports the runtime (`tierswitch`) needs from the outside: where the
//! routing, keys and usage are kept, how a request reaches a provider, and
//! what time it is. Each port has a reference adapter in its own crate and
//! a conformance suite in `tierswitch-testkit`, so a project can write its
//! own.

pub mod application;
pub mod domain;
