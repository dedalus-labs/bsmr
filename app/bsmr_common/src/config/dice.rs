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

//! Dice operations for legacy configuration

use std::future::Future;
use std::str::FromStr;
use std::sync::Arc;

use allocative::Allocative;
use async_trait::async_trait;
use bsmr_core::cells::name::CellName;
use bsmr_error::BsmrErrorContext;
use bsmr_error::internal_error;
use bsmr_events::dispatch::get_dispatcher;
use derive_more::Display;
use dice::DiceComputations;
use dice::DiceProjectionComputations;
use dice::DiceTransactionUpdater;
use dice::InjectedKey;
use dice::Key;
use dice::OkPagableValueSerialize;
use dice::OpaqueValue;
use dice::PagableValueSerialize;
use dice::ProjectionKey;
use dice::ValueSerialize;
use dice_futures::cancellation::CancellationContext;
use dupe::Dupe;
use pagable::Pagable;
use pagable::pagable_typetag;

use crate::config::cells::BsmrConfigBasedCells;
use crate::config::cells::ExternalBsmrconfigData;
use crate::config::configs::BsmrConfig;
use crate::config::key::BsmrconfigKeyRef;
use crate::config::view::BsmrConfigView;
use crate::dice::cells::HasCellResolver;

/// Bsmrconfig view which queries bsmrconfig entry from DICE.
#[derive(Clone, Dupe)]
pub struct OpaqueBsmrConfigOnDice {
    config: Arc<OpaqueValue<BsmrConfigForCellKey>>,
}

impl std::fmt::Debug for OpaqueBsmrConfigOnDice {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BsmrConfigOnDice")
            .field("config", &self.config)
            .finish()
    }
}

impl OpaqueBsmrConfigOnDice {
    pub fn lookup(
        &self,
        ctx: &mut DiceComputations,
        key: BsmrconfigKeyRef,
    ) -> bsmr_error::Result<Option<Arc<str>>> {
        let BsmrconfigKeyRef { section, property } = key;
        Ok(ctx.projection(
            &*self.config,
            &BsmrConfigPropertyProjectionKey {
                section: section.to_owned(),
                property: property.to_owned(),
            },
        )?)
    }

    pub fn view<'a, 'd>(&'a self, ctx: &'a mut DiceComputations<'d>) -> BsmrConfigOnDice<'a, 'd> {
        BsmrConfigOnDice { ctx, config: self }
    }
}

pub struct BsmrConfigOnDice<'a, 'd> {
    ctx: &'a mut DiceComputations<'d>,
    config: &'a OpaqueBsmrConfigOnDice,
}

impl BsmrConfigOnDice<'_, '_> {
    pub fn parse<T: FromStr>(&mut self, key: BsmrconfigKeyRef) -> bsmr_error::Result<Option<T>>
    where
        bsmr_error::Error: From<<T as FromStr>::Err>,
    {
        BsmrConfig::parse_value(key, self.get(key)?.as_deref())
    }
}

impl std::fmt::Debug for BsmrConfigOnDice<'_, '_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BsmrConfigOnDice")
            .field("config", &self.config)
            .finish()
    }
}

impl BsmrConfigView for BsmrConfigOnDice<'_, '_> {
    fn get(&mut self, key: BsmrconfigKeyRef) -> bsmr_error::Result<Option<Arc<str>>> {
        self.config.lookup(self.ctx, key)
    }
}

pub trait HasInjectedConfigs {
    fn get_injected_external_bsmrconfig_data(
        &mut self,
    ) -> impl Future<Output = bsmr_error::Result<Arc<ExternalBsmrconfigData>>>;

    fn is_injected_external_bsmrconfig_data_key_set(
        &mut self,
    ) -> impl Future<Output = bsmr_error::Result<bool>>;
}

#[async_trait]
pub trait HasConfigs {
    /// Get bsmrconfigs.
    ///
    /// This operation does not record bsmrconfig as a dependency of current computation.
    /// Accessing specific bsmrconfig property, records that key as dependency.
    async fn get_config_on_dice(
        &mut self,
        cell_name: CellName,
    ) -> bsmr_error::Result<OpaqueBsmrConfigOnDice>;

    async fn get_root_config_on_dice(&mut self) -> bsmr_error::Result<OpaqueBsmrConfigOnDice>;

    /// Use this function carefully: a computation which fetches this key will be recomputed
    /// if any bsmrconfig property changes.
    ///
    /// Consider using `get_config_property` instead.
    async fn get_config_for_cell(&mut self, cell_name: CellName) -> bsmr_error::Result<BsmrConfig>;

    async fn get_config_property(
        &mut self,
        cell_name: CellName,
        key: BsmrconfigKeyRef<'_>,
    ) -> bsmr_error::Result<Option<Arc<str>>>;

    async fn parse_config_property<T: FromStr>(
        &mut self,
        cell_name: CellName,
        key: BsmrconfigKeyRef<'_>,
    ) -> bsmr_error::Result<Option<T>>
    where
        bsmr_error::Error: From<<T as FromStr>::Err>,
        T: Send + Sync + 'static;

    async fn parse_config_list_property<T: FromStr>(
        &mut self,
        cell_name: CellName,
        key: BsmrconfigKeyRef<'_>,
    ) -> bsmr_error::Result<Option<Vec<T>>>
    where
        bsmr_error::Error: From<<T as FromStr>::Err>,
        T: Send + Sync + 'static;
}

pub trait SetConfigs {
    fn set_config_external_data(
        &mut self,
        overrides: ExternalBsmrconfigData,
    ) -> bsmr_error::Result<()>;

    fn set_none_config_external_data(&mut self) -> bsmr_error::Result<()>;
}

#[derive(Clone, Dupe, Display, Debug, Eq, Hash, PartialEq, Allocative, Pagable)]
#[display("{:?}", self)]
#[pagable_typetag(dice::DiceKeyDyn)]
struct ExternalBsmrConfigDataKey;

impl InjectedKey for ExternalBsmrConfigDataKey {
    type Value = Option<Arc<ExternalBsmrconfigData>>;

    fn equality(x: &Self::Value, y: &Self::Value) -> bool {
        x == y
    }

    fn value_serialize() -> impl ValueSerialize<Value = Self::Value> {
        PagableValueSerialize::<Self::Value>::new()
    }
}

#[derive(Clone, Display, Debug, Hash, Eq, PartialEq, Allocative, Pagable)]
#[display("BsmrConfigForCellKey({})", self.cell_name)]
#[pagable_typetag(dice::DiceKeyDyn)]
struct BsmrConfigForCellKey {
    cell_name: CellName,
}

#[async_trait]
impl Key for BsmrConfigForCellKey {
    type Value = bsmr_error::Result<BsmrConfig>;

    async fn compute(
        &self,
        ctx: &mut DiceComputations,
        _cancellations: &CancellationContext,
    ) -> bsmr_error::Result<BsmrConfig> {
        let cells = ctx.get_cell_resolver().await?;
        let this_cell = cells.get(self.cell_name)?;
        let config = BsmrConfigBasedCells::parse_single_cell_with_dice(ctx, this_cell.path())
            .await
            .with_bsmr_error_context(|| {
                format!("Computing legacy bsmrconfigs for cell `{}`", self.cell_name)
            })?;
        let config = config.filter_values(is_config_invisible_to_dice);

        let event = bsmr_data::CellHasNewConfigs {
            cell: self.cell_name.as_str().to_owned(),
        };
        get_dispatcher().instant_event(event);

        Ok(config)
    }

    fn equality(x: &Self::Value, y: &Self::Value) -> bool {
        match (x, y) {
            (Ok(x), Ok(y)) => x.compare(y),
            _ => false,
        }
    }

    fn value_serialize() -> impl ValueSerialize<Value = Self::Value> {
        OkPagableValueSerialize::<Self::Value>::new()
    }
}

/// The computation `BsmrConfigForCellKey` computation might encounter an error.
///
/// We can't return that error immediately, because we only compute the opaque value. We could
/// return the error when doing the projection to the bsmrconfig values, but that would result in us
/// increasing the size of the value returned from that computation. Instead, we'll use a different
/// projection key to extract just the error from the cell computation, and compute that when
/// constructing the `OpaqueBsmrConfigOnDice`.
#[derive(Debug, Display, Hash, Eq, PartialEq, Clone, Allocative, Pagable)]
#[pagable_typetag(dice::DiceProjectionDyn)]
struct BsmrConfigErrorKey();

impl ProjectionKey for BsmrConfigErrorKey {
    type DeriveFromKey = BsmrConfigForCellKey;
    type Value = Option<bsmr_error::Error>;

    fn compute(
        &self,
        config: &bsmr_error::Result<BsmrConfig>,
        _ctx: &DiceProjectionComputations,
    ) -> Option<bsmr_error::Error> {
        config.as_ref().err().cloned()
    }

    fn equality(x: &Self::Value, y: &Self::Value) -> bool {
        x.is_none() && y.is_none()
    }

    fn value_serialize() -> impl ValueSerialize<Value = Self::Value> {
        struct T;
        impl ValueSerialize for T {
            type Value = <BsmrConfigErrorKey as ProjectionKey>::Value;

            fn pagable_serialize_value(
                &self,
                v: &Self::Value,
                _ser: &mut dyn pagable::PagableSerializer,
            ) -> Option<pagable::Result<()>> {
                match v {
                    Some(_) => unimplemented!(),
                    None => Some(Ok(())),
                }
            }

            fn pagable_deserialize_value<'de, D: pagable::PagableDeserializer<'de> + ?Sized>(
                &self,
                _deser: &mut D,
            ) -> pagable::Result<Self::Value> {
                Ok(None)
            }
        }
        T
    }
}

#[derive(Debug, Display, Hash, Eq, PartialEq, Clone, Allocative, Pagable)]
#[display("{}.{}", section, property)]
#[pagable_typetag(dice::DiceProjectionDyn)]
struct BsmrConfigPropertyProjectionKey {
    section: String,
    property: String,
}

impl ProjectionKey for BsmrConfigPropertyProjectionKey {
    type DeriveFromKey = BsmrConfigForCellKey;
    type Value = Option<Arc<str>>;

    fn compute(
        &self,
        config: &bsmr_error::Result<BsmrConfig>,
        _ctx: &DiceProjectionComputations,
    ) -> Option<Arc<str>> {
        // See the comment in `BsmrConfigErrorKey` for why this is safe
        let config = config.as_ref().unwrap();
        config
            .get(BsmrconfigKeyRef {
                section: &self.section,
                property: &self.property,
            })
            .map(|s| s.to_owned().into())
    }

    fn equality(x: &Self::Value, y: &Self::Value) -> bool {
        x == y
    }

    fn value_serialize() -> impl ValueSerialize<Value = Self::Value> {
        PagableValueSerialize::<Self::Value>::new()
    }
}

impl HasInjectedConfigs for DiceComputations<'_> {
    async fn get_injected_external_bsmrconfig_data(
        &mut self,
    ) -> bsmr_error::Result<Arc<ExternalBsmrconfigData>> {
        self.compute(&ExternalBsmrConfigDataKey).await?.ok_or_else(|| internal_error!(
            "Tried to retrieve ExternalBsmrConfigDataKey from the graph, but key has None value"
        ))
    }

    async fn is_injected_external_bsmrconfig_data_key_set(&mut self) -> bsmr_error::Result<bool> {
        Ok(self.compute(&ExternalBsmrConfigDataKey).await?.is_some())
    }
}

pub fn inject_config_for_test(
    dice: &mut DiceTransactionUpdater,
    cell_name: CellName,
    configs: BsmrConfig,
) -> bsmr_error::Result<()> {
    dice.changed_to([(BsmrConfigForCellKey { cell_name }, Ok(configs))])?;
    dice.changed_to([(ExternalBsmrConfigDataKey, None)])?;
    Ok(())
}

#[async_trait]
impl HasConfigs for DiceComputations<'_> {
    async fn get_config_on_dice(
        &mut self,
        cell_name: CellName,
    ) -> bsmr_error::Result<OpaqueBsmrConfigOnDice> {
        let config = self
            .compute_opaque(&BsmrConfigForCellKey { cell_name })
            .await?;
        if let Some(error) = self.projection(&config, &BsmrConfigErrorKey())? {
            return Err(error);
        }
        Ok(OpaqueBsmrConfigOnDice {
            config: Arc::new(config),
        })
    }

    async fn get_root_config_on_dice(&mut self) -> bsmr_error::Result<OpaqueBsmrConfigOnDice> {
        let cell_resolver = self.get_cell_resolver().await?;
        self.get_config_on_dice(cell_resolver.root_cell()).await
    }

    async fn get_config_for_cell(&mut self, cell_name: CellName) -> bsmr_error::Result<BsmrConfig> {
        self.compute(&BsmrConfigForCellKey { cell_name }).await?
    }

    async fn get_config_property(
        &mut self,
        cell_name: CellName,
        key: BsmrconfigKeyRef<'_>,
    ) -> bsmr_error::Result<Option<Arc<str>>> {
        self.get_config_on_dice(cell_name).await?.lookup(self, key)
    }

    async fn parse_config_property<T: FromStr>(
        &mut self,
        cell_name: CellName,
        key: BsmrconfigKeyRef<'_>,
    ) -> bsmr_error::Result<Option<T>>
    where
        bsmr_error::Error: From<<T as FromStr>::Err>,
        T: Send + Sync + 'static,
    {
        BsmrConfig::parse_value(
            key,
            self.get_config_property(cell_name, key).await?.as_deref(),
        )
    }

    async fn parse_config_list_property<T: FromStr>(
        &mut self,
        cell_name: CellName,
        key: BsmrconfigKeyRef<'_>,
    ) -> bsmr_error::Result<Option<Vec<T>>>
    where
        bsmr_error::Error: From<<T as FromStr>::Err>,
        T: Send + Sync + 'static,
    {
        BsmrConfig::parse_list_value(
            key,
            self.get_config_property(cell_name, key).await?.as_deref(),
        )
    }
}

impl SetConfigs for DiceTransactionUpdater {
    fn set_config_external_data(&mut self, data: ExternalBsmrconfigData) -> bsmr_error::Result<()> {
        let data = data.filter_values(is_config_invisible_to_dice);
        Ok(self.changed_to(vec![(ExternalBsmrConfigDataKey, Some(Arc::new(data)))])?)
    }

    fn set_none_config_external_data(&mut self) -> bsmr_error::Result<()> {
        Ok(self.changed_to(vec![(ExternalBsmrConfigDataKey, None)])?)
    }
}

fn is_config_invisible_to_dice(key: &BsmrconfigKeyRef) -> bool {
    !CONFIGS_INVISIBLE_TO_DICE.contains(key)
}

/// A set of bsmrconfigs that are visibile outside of dice, but not within it. Importantly, changes
/// to these configs do not cause state invalidations.
// FIXME(JakobDegen): Error if someone tries to read any of these from in dice
const CONFIGS_INVISIBLE_TO_DICE: &[BsmrconfigKeyRef<'static>] = &[
    BsmrconfigKeyRef {
        section: "bsmr_re_client",
        property: "override_use_case",
    },
    BsmrconfigKeyRef {
        section: "scuba",
        property: "defaults",
    },
];

#[cfg(test)]
mod tests {
    use bsmr_cli_proto::ConfigOverride;

    use crate::config::configs::testing::parse_with_config_args;

    #[test]
    fn config_equals() -> bsmr_error::Result<()> {
        let path = "test";
        let config1 = parse_with_config_args(
            &[("test", "[sec1]\na=b\n[sec2]\nx=y")],
            path,
            &[ConfigOverride::flag_no_cell("sec1.a=c")],
        )?;

        let config2 = parse_with_config_args(&[("test", "[sec1]\na=c\n[sec2]\nx=y")], path, &[])?;

        let config3 = parse_with_config_args(
            &[("test", "[sec1]\na=b\n[sec2]\nx=y")],
            path,
            &[ConfigOverride::flag_no_cell("sec1.d=e")],
        )?;

        assert!(config1.compare(&config1));
        assert!(config2.compare(&config2));
        assert!(config3.compare(&config3));
        assert!(config1.compare(&config2));
        assert!(!config1.compare(&config3));
        assert!(!config2.compare(&config3));

        Ok(())
    }
}
