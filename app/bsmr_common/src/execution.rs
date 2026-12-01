//===----------------------------------------------------------------------===//
// Copyright (c) 2026 Dedalus Labs, Inc. and its contributors
// SPDX-License-Identifier: Apache-2.0
//===----------------------------------------------------------------------===//

//! Shares verified execution identity between analysis and action reuse.

use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::sync::atomic::Ordering;

use allocative::Allocative;
use derive_more::Display;
use dice::InjectedKey;
use dice::PagableValueSerialize;
use dice::ValueSerialize;
use dupe::Dupe;
use pagable::Pagable;
use pagable::pagable_typetag;

/// Cache identity and native package admission must agree on this exact Linux policy.
pub const NAMESPACE_PROFILE: &str = "declared-inputs-v3";

/// Cache identity and native package admission must agree on this exact macOS policy.
pub const SEATBELT_PROFILE: &str = "declared-inputs-darwin-v1";

/// Returns whether the platform properties identify a verified declared-input executor.
pub fn has_declared_inputs_profile(properties: &[(String, String)]) -> bool {
    let has = |k: &str, v: &str| properties.iter().any(|(n, val)| n == k && val == v);
    (has("bsmr.sandbox.backend", "namespace") && has("bsmr.sandbox.profile", NAMESPACE_PROFILE))
        || (has("bsmr.sandbox.backend", "seatbelt")
            && has("bsmr.sandbox.profile", SEATBELT_PROFILE))
}

/// Invalidates analysis and completed actions when runtime bytes or policy change.
#[derive(Clone, Dupe, Display, Debug, Eq, Hash, PartialEq, Allocative, Pagable)]
#[display("{:?}", self)]
#[pagable_typetag(dice::DiceKeyDyn)]
pub struct ExecutionPlatformKey;

impl InjectedKey for ExecutionPlatformKey {
    type Value = Arc<Vec<(String, String)>>;

    /// Reuse a computation only when every verified execution property matches.
    fn equality(x: &Self::Value, y: &Self::Value) -> bool {
        x == y
    }

    /// Preserve the execution dependency when DICE pages its graph.
    fn value_serialize() -> impl ValueSerialize<Value = Self::Value> {
        PagableValueSerialize::<Self::Value>::new()
    }
}

/// Remembers graph usage across commands without storing mutable state in paged DICE values.
#[derive(Clone, Dupe, Default, Allocative)]
pub struct ActionObservation(Arc<AtomicBool>);

impl ActionObservation {
    /// Mark the graph as depending on external state before discovery executes.
    pub fn mark_observed(&self) {
        self.0.store(true, Ordering::Release);
    }

    /// Keep refreshing a graph that has ever observed external state.
    pub fn was_observed(&self) -> bool {
        self.0.load(Ordering::Acquire)
    }
}

/// Refreshes observed graphs after idle admission while overlapping commands share one observation.
#[derive(Clone, Dupe, Display, Debug, Eq, Hash, PartialEq, Allocative, Pagable)]
#[display("CommandEpoch")]
#[pagable_typetag(dice::DiceKeyDyn)]
pub struct CommandEpoch;

impl InjectedKey for CommandEpoch {
    type Value = usize;

    /// Unobserved graphs retain their initial epoch and in-flight computations.
    fn equality(x: &Self::Value, y: &Self::Value) -> bool {
        x == y
    }

    /// Retain the command dependency when DICE pages its graph.
    fn value_serialize() -> impl ValueSerialize<Value = Self::Value> {
        PagableValueSerialize::<Self::Value>::new()
    }
}

/// Shares the built-in verified declared-input executor identity (or unavailability reason).
#[derive(Clone, Dupe, Display, Debug, Eq, Hash, PartialEq, Allocative, Pagable)]
#[display("{:?}", self)]
#[pagable_typetag(dice::DiceKeyDyn)]
pub struct DeclaredInputsPlatformKey;

impl InjectedKey for DeclaredInputsPlatformKey {
    type Value = Arc<Result<Vec<(String, String)>, String>>;

    fn equality(x: &Self::Value, y: &Self::Value) -> bool {
        x == y
    }

    fn value_serialize() -> impl ValueSerialize<Value = Self::Value> {
        PagableValueSerialize::<Self::Value>::new()
    }
}
