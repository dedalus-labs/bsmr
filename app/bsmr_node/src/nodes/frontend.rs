//===----------------------------------------------------------------------===//
// Upstream-Source: facebook/buck2@1560aca2002865cd73d7cafb22c705cfb640b2bc
// Modifications Copyright (c) 2026 Dedalus Labs, Inc. and its contributors
// SPDX-License-Identifier: Apache-2.0
//===----------------------------------------------------------------------===//

/*
 * Copyright (c) Meta Platforms, Inc. and affiliates.
 *
 * This source code is dual-licensed under either the MIT license found in the
 * LICENSE-MIT file in the root directory of this source tree or the Apache
 * License, Version 2.0 found in the LICENSE-APACHE file in the root directory
 * of this source tree. You may select, at your option, one of the
 * above-listed licenses.
 */

use std::sync::Arc;

use async_trait::async_trait;
use bsmr_core::package::PackageLabel;
use bsmr_core::target::label::label::TargetLabel;
use bsmr_error::BsmrErrorContext;
use bsmr_util::late_binding::LateBinding;
use bsmr_util::time_span::TimeSpan;
use dice::DiceComputations;
use dice_futures::cancellation::CancellationContext;
use dupe::Dupe;
use futures::FutureExt;
use futures::future::BoxFuture;

use crate::nodes::eval_result::EvaluationResult;
use crate::nodes::unconfigured::TargetNode;
use crate::super_package::SuperPackage;

#[async_trait]
pub trait TargetGraphCalculationImpl: Send + Sync + 'static {
    /// Like `get_interpreter_results` but doesn't cache the result on the DICE graph.
    async fn get_interpreter_results_uncached(
        &self,
        ctx: &mut DiceComputations<'_>,
        package: PackageLabel,
        cancellation: &CancellationContext,
    ) -> (TimeSpan, bsmr_error::Result<Arc<EvaluationResult>>);

    /// Returns the full interpreter evaluation result for a Package. This consists of the full set
    /// of `TargetNode`s of interpreting that build file.
    fn get_interpreter_results<'a>(
        &self,
        ctx: &'a mut DiceComputations,
        package: PackageLabel,
    ) -> BoxFuture<'a, bsmr_error::Result<Arc<EvaluationResult>>>;

    /// Returns interpreter results for a package, acquiring its pinned Rust toolchain when absent
    /// and `rustup` is available on `PATH`.
    fn get_interpreter_results_with_rust<'a>(
        &self,
        ctx: &'a mut DiceComputations,
        package: PackageLabel,
    ) -> BoxFuture<'a, bsmr_error::Result<Arc<EvaluationResult>>>;
}

pub static TARGET_GRAPH_CALCULATION_IMPL: LateBinding<&'static dyn TargetGraphCalculationImpl> =
    LateBinding::new("TARGET_GRAPH_CALCULATION_IMPL");

#[async_trait]
pub trait TargetGraphCalculation {
    /// Like `get_interpreter_results` but doesn't cache the result on the DICE graph.
    async fn get_interpreter_results_uncached(
        &mut self,
        package: PackageLabel,
        cancellation: &CancellationContext,
    ) -> (TimeSpan, bsmr_error::Result<Arc<EvaluationResult>>);

    /// Returns the full interpreter evaluation result for a Package. This consists of the full set
    /// of `TargetNode`s of interpreting that build file.
    fn get_interpreter_results(
        &mut self,
        package: PackageLabel,
    ) -> BoxFuture<'_, bsmr_error::Result<Arc<EvaluationResult>>>;

    /// Returns interpreter results for a package, acquiring its pinned Rust toolchain when absent
    /// and `rustup` is available on `PATH`.
    fn get_interpreter_results_with_rust(
        &mut self,
        package: PackageLabel,
    ) -> BoxFuture<'_, bsmr_error::Result<Arc<EvaluationResult>>>;

    /// For a TargetLabel, returns the TargetNode. This is really just part of the interpreter
    /// results for the label's package, and so this is just a utility for accessing that, it
    /// isn't separately cached.
    fn get_target_node<'a>(
        &'a mut self,
        target: &'a TargetLabel,
    ) -> BoxFuture<'a, bsmr_error::Result<TargetNode>>;

    /// For a TargetLabel, returns the TargetNode and its SuperPackage from PACKAGE files.
    fn get_target_node_with_super_package<'a>(
        &'a mut self,
        target: &'a TargetLabel,
    ) -> BoxFuture<'a, bsmr_error::Result<(TargetNode, SuperPackage)>>;
}

#[async_trait]
impl TargetGraphCalculation for DiceComputations<'_> {
    async fn get_interpreter_results_uncached(
        &mut self,
        package: PackageLabel,
        cancellation: &CancellationContext,
    ) -> (TimeSpan, bsmr_error::Result<Arc<EvaluationResult>>) {
        match TARGET_GRAPH_CALCULATION_IMPL.get() {
            Ok(calc) => {
                calc.get_interpreter_results_uncached(self, package, cancellation)
                    .await
            }
            Err(e) => (TimeSpan::empty_now(), Err(e)),
        }
    }

    fn get_interpreter_results(
        &mut self,
        package: PackageLabel,
    ) -> BoxFuture<'_, bsmr_error::Result<Arc<EvaluationResult>>> {
        TARGET_GRAPH_CALCULATION_IMPL
            .get()
            .unwrap()
            .get_interpreter_results(self, package)
    }

    fn get_interpreter_results_with_rust(
        &mut self,
        package: PackageLabel,
    ) -> BoxFuture<'_, bsmr_error::Result<Arc<EvaluationResult>>> {
        TARGET_GRAPH_CALCULATION_IMPL
            .get()
            .unwrap()
            .get_interpreter_results_with_rust(self, package)
    }

    fn get_target_node<'a>(
        &'a mut self,
        target: &'a TargetLabel,
    ) -> BoxFuture<'a, bsmr_error::Result<TargetNode>> {
        self.get_target_node_with_super_package(target)
            .map(|r| r.map(|(node, _)| node))
            .boxed()
    }

    fn get_target_node_with_super_package<'a>(
        &'a mut self,
        target: &'a TargetLabel,
    ) -> BoxFuture<'a, bsmr_error::Result<(TargetNode, SuperPackage)>> {
        async move {
            let context = || {
                let display_target =
                    bsmr_core::deferred::base_deferred_key::format_user_target_label(
                        &target.pkg().to_string(),
                        target.name().as_str(),
                    );
                format!("Error loading targets for `{display_target}`")
            };
            let calc = TARGET_GRAPH_CALCULATION_IMPL.get().unwrap();
            let mut res = calc
                .get_interpreter_results(self, target.pkg())
                .await
                .with_bsmr_error_context(context)?;
            if res.get_target(target.name()).is_none() && res.missing_rust_toolchain().is_some() {
                res = calc
                    .get_interpreter_results_with_rust(self, target.pkg())
                    .await
                    .with_bsmr_error_context(context)?;
            }
            bsmr_error::Ok((
                res.resolve_target(target.name())?.to_owned(),
                res.super_package().dupe(),
            ))
        }
        .boxed()
    }
}
