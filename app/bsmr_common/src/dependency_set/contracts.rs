//===----------------------------------------------------------------------===//
// Copyright (c) 2026 Dedalus Labs, Inc. and its contributors
// SPDX-License-Identifier: Apache-2.0
//===----------------------------------------------------------------------===//

// Models component interface contracts, provider windows, ratchets, and verification.

use std::collections::BTreeMap;
use std::fmt;

use serde::Deserialize;
use serde::Serialize;

use super::Component;
use super::DependencySetError;
use super::LockedContract;

/// Inclusive integer version window declared by an interface provider (`min <= c <= max`).
#[derive(Clone, Copy, Debug, Eq, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ContractWindow {
    /// Inclusive lower bound of supported interface versions.
    pub min: u32,
    /// Inclusive upper bound of supported interface versions.
    pub max: u32,
    /// Marks a durable-state provider whose window may only move up.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub ratchet: bool,
}

impl ContractWindow {
    /// Validates that `min` does not exceed `max`.
    pub fn validate(&self, component: &str, interface: &str) -> Result<(), DependencySetError> {
        if self.min > self.max {
            return Err(DependencySetError::InvalidContractWindow {
                component: component.to_owned(),
                interface: interface.to_owned(),
                min: self.min,
                max: self.max,
            });
        }
        Ok(())
    }

    /// Returns whether consumer version `required` satisfies `self.min <= required <= self.max`.
    #[must_use]
    pub fn accepts(&self, required: u32) -> bool {
        self.min <= required && required <= self.max
    }
}

impl fmt::Display for ContractWindow {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}..={}", self.min, self.max)
    }
}

/// Validates a dot-separated interface name (`<namespace>.<name>`).
///
/// An interface name must contain at least two dot-separated segments. Each
/// segment must start with a lowercase ASCII letter or digit and contain only
/// lowercase ASCII letters, digits, `-`, and `_`.
pub fn validate_interface_name(name: &str) -> Result<(), DependencySetError> {
    if name.is_empty() {
        return Err(DependencySetError::InvalidInterfaceName {
            name: name.to_owned(),
            reason: "must not be empty".to_owned(),
        });
    }
    let mut segment_count = 0usize;
    for segment in name.split('.') {
        segment_count += 1;
        if segment.is_empty() {
            return Err(DependencySetError::InvalidInterfaceName {
                name: name.to_owned(),
                reason: "must not contain empty dot-separated segments".to_owned(),
            });
        }
        let bytes = segment.as_bytes();
        if !bytes[0].is_ascii_lowercase() && !bytes[0].is_ascii_digit() {
            return Err(DependencySetError::InvalidInterfaceName {
                name: name.to_owned(),
                reason: format!(
                    "segment `{segment}` must start with a lowercase ASCII letter or digit"
                ),
            });
        }
        if !bytes
            .iter()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'-' || *b == b'_')
        {
            return Err(DependencySetError::InvalidInterfaceName {
                name: name.to_owned(),
                reason: format!(
                    "segment `{segment}` may contain only lowercase ASCII letters, digits, `-`, and `_`"
                ),
            });
        }
    }
    if segment_count < 2 {
        return Err(DependencySetError::InvalidInterfaceName {
            name: name.to_owned(),
            reason: "must contain at least two dot-separated segments (for example `example.v1`)"
                .to_owned(),
        });
    }
    Ok(())
}

/// Validates one component's declared `provides` and `requires` maps.
///
/// Rejects invalid interface names, inverted provider windows, and any
/// interface that the component both provides and requires.
pub fn validate_component_contracts(
    component: &str,
    provides: &BTreeMap<String, ContractWindow>,
    requires: &BTreeMap<String, u32>,
) -> Result<(), DependencySetError> {
    for (interface, window) in provides {
        validate_interface_name(interface)?;
        window.validate(component, interface)?;
    }
    for interface in requires.keys() {
        validate_interface_name(interface)?;
        if provides.contains_key(interface) {
            return Err(DependencySetError::SelfContractRequirement {
                component: component.to_owned(),
                interface: interface.clone(),
            });
        }
    }
    Ok(())
}

/// Verifies directional interface compatibility (`min <= c <= max`) across components.
///
/// Duplicate providers of the same interface and any required interface with no
/// provider fail closed with typed errors.
pub fn verify_contracts<'a>(
    entries: impl IntoIterator<
        Item = (
            &'a str,
            &'a BTreeMap<String, ContractWindow>,
            &'a BTreeMap<String, u32>,
        ),
    >,
) -> Result<(), DependencySetError> {
    let entries: Vec<_> = entries.into_iter().collect();
    let mut providers: BTreeMap<&str, (&str, ContractWindow)> = BTreeMap::new();

    for &(component, provides, requires) in &entries {
        validate_component_contracts(component, provides, requires)?;
        for (interface, &window) in provides {
            if let Some(&(first, _)) = providers.get(interface.as_str()) {
                return Err(DependencySetError::DuplicateContractProvider {
                    interface: interface.clone(),
                    first: first.to_owned(),
                    second: component.to_owned(),
                });
            }
            providers.insert(interface.as_str(), (component, window));
        }
    }

    for &(requirer, _, requires) in &entries {
        for (interface, &required) in requires {
            match providers.get(interface.as_str()) {
                Some(&(provider, window)) => {
                    if !window.accepts(required) {
                        return Err(DependencySetError::IncompatibleContract {
                            interface: interface.clone(),
                            provider: provider.to_owned(),
                            window,
                            requirer: requirer.to_owned(),
                            required,
                        });
                    }
                }
                None => {
                    return Err(DependencySetError::MissingContractProvider {
                        requirer: requirer.to_owned(),
                        interface: interface.clone(),
                        required,
                    });
                }
            }
        }
    }

    Ok(())
}

/// Collects every `ratchet = true` provided contract window for persistence in `bsmr.lock`.
#[must_use]
pub fn ratcheted_contracts(components: &BTreeMap<String, Component>) -> Vec<LockedContract> {
    let mut locked = Vec::new();
    for (component_name, component) in components {
        for (interface, window) in &component.provides {
            if window.ratchet {
                locked.push(LockedContract {
                    component: component_name.clone(),
                    interface: interface.clone(),
                    min: window.min,
                    max: window.max,
                });
            }
        }
    }
    locked
}

/// Rejects any ratcheted contract whose `min` or `max` moved down relative to `previous`.
///
/// Removing a previously ratcheted provider or clearing `ratchet = true` also fails.
pub fn verify_ratchets(
    previous: &[LockedContract],
    components: &BTreeMap<String, Component>,
) -> Result<(), DependencySetError> {
    for locked in previous {
        let current = components
            .get(&locked.component)
            .and_then(|component| component.provides.get(&locked.interface));
        match current {
            Some(window)
                if window.ratchet && window.min >= locked.min && window.max >= locked.max => {}
            Some(window) if !window.ratchet => {
                return Err(DependencySetError::RatchetRegression {
                    component: locked.component.clone(),
                    interface: locked.interface.clone(),
                    previous_min: locked.min,
                    previous_max: locked.max,
                    current: format!("{window} with ratchet = false"),
                });
            }
            Some(window) => {
                return Err(DependencySetError::RatchetRegression {
                    component: locked.component.clone(),
                    interface: locked.interface.clone(),
                    previous_min: locked.min,
                    previous_max: locked.max,
                    current: window.to_string(),
                });
            }
            None => {
                return Err(DependencySetError::RatchetRegression {
                    component: locked.component.clone(),
                    interface: locked.interface.clone(),
                    previous_min: locked.min,
                    previous_max: locked.max,
                    current: "absent".to_owned(),
                });
            }
        }
    }
    Ok(())
}
