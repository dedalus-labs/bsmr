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

use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::LazyLock;

use allocative::Allocative;
use bsmr_core::cells::cell_root_path::CellRootPath;
use bsmr_error::BsmrErrorContext;
use bsmr_fs::paths::RelativePath;
use bsmr_fs::paths::abs_norm_path::AbsNormPath;
use dupe::Dupe;
use futures::FutureExt;
use futures::future::BoxFuture;
use itertools::Itertools;
use pagable::Pagable;
use regex::Regex;
use starlark_map::sorted_map::SortedMap;

use super::cells::ExternalPathBsmrconfigData;
use crate::config::args::ResolvedConfigFlag;
use crate::config::configs::BsmrConfig;
use crate::config::configs::BsmrConfigSection;
use crate::config::configs::ConfigArgumentParseError;
use crate::config::configs::ConfigData;
use crate::config::configs::ConfigFileLocation;
use crate::config::configs::ConfigFileLocationWithLine;
use crate::config::configs::ConfigValue;
use crate::config::configs::Location;
use crate::config::file_ops::ConfigParserFileOps;
use crate::config::file_ops::ConfigPath;
use crate::config::key::BsmrconfigKeyRef;
use crate::config::parser::resolver::ConfigResolver;
use crate::dependency_set::DEPENDENCY_LOCK_FILE;
use crate::dependency_set::DependencyLock;

mod resolver;

#[derive(bsmr_error::Error, Debug)]
#[bsmr(input)]
enum ConfigError {
    #[error("Expected line of the form `key = value` but key was empty. Line was `{0}`")]
    EmptyKey(String),
    #[error("Included file doesn't exist `{0}`")]
    MissingInclude(String),
    #[error("Improperly formatted section. Expected something of the form `[section]`, got {0}")]
    SectionMissingTrailingBracket(String),
    #[error("Improperly include directive path. Got {0}")]
    BadIncludePath(String),
    #[error(
        "Couldn't parse line. Expected include directive (`<file:/file.bcfg>`), section(`[some_section]`), or key assignment (`some_key = some_value`). Got `{0}`"
    )]
    InvalidLine(String),
    #[error("Detected cycles in bsmrconfig $(config) references: {}", format_cycle(.0))]
    ReferenceCycle(Vec<(String, String)>),
}

fn format_cycle(cycle: &[(String, String)]) -> String {
    cycle
        .iter()
        .map(|(section, key)| format!("`{section}.{key}`"))
        .join(" -> ")
}

#[derive(Debug, Default, Clone, PartialEq, Eq, Allocative, Pagable)]
struct SectionBuilder {
    values: BTreeMap<String, ConfigValue>,
}

impl SectionBuilder {
    fn finish(self) -> BsmrConfigSection {
        BsmrConfigSection {
            values: SortedMap::from_iter(self.values),
        }
    }
}

/// Represents the state associated with a bsmrconfig that is being parsed right now.
///
/// A bsmrconfig will generally be parsed by combining multiple command args and files
#[derive(Debug, Clone, PartialEq, Eq, Allocative, Pagable)]
pub(crate) struct ConfigParser {
    values: BTreeMap<String, SectionBuilder>,
}

/// Represents the state associated with parsing a single file into a bsmrconfig.
struct ConfigFileParser<'p> {
    include_stack: Vec<ConfigFileLocationWithLine>,
    current_file: Option<Arc<ConfigFileLocation>>,
    current_section: (String, BTreeMap<String, ConfigValue>),
    values: &'p mut ConfigParser,
}

/// Matches file include directives. `optional` indicates whether it's an
/// optional include, `include` is the path.  Examples:
///   <file:/some/absolute>
///   <?file:/optional/absolute>
///   <file:relative/to/current>
///   <file:../../doesnt/need/to/be/forward/relative>
static FILE_INCLUDE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new("<(?P<optional>\\?)?file:(?P<include>..*)>").unwrap());

impl ConfigParser {
    pub(crate) fn new() -> Self {
        ConfigParser {
            values: BTreeMap::new(),
        }
    }

    pub(crate) async fn parse_file(
        &mut self,
        path: &ConfigPath,
        source: Option<Location>,
        follow_includes: bool,
        file_ops: &mut dyn ConfigParserFileOps,
    ) -> bsmr_error::Result<()> {
        let mut file_parser = ConfigFileParser::new(self);
        file_parser.start_file(path, source)?;
        file_parser
            .parse_file_on_stack(path, follow_includes, file_ops)
            .await
            .with_bsmr_error_context(|| format!("Error parsing bsmrconfig `{path}`"))?;
        file_parser.finish_file();

        Ok(())
    }

    pub(crate) fn apply_config_arg(
        &mut self,
        config_pair: &ResolvedConfigFlag,
        current_cell: &CellRootPath,
    ) -> bsmr_error::Result<()> {
        for banned_section in ["repositories", "cells"] {
            if config_pair.section == banned_section {
                return Err(
                    ConfigArgumentParseError::CellOverrideViaCliConfig(banned_section).into(),
                );
            };
        }
        let pair = config_pair.to_owned();
        let cell_matches = pair.cell.as_deref() == Some(current_cell) || pair.cell.is_none();
        if cell_matches {
            let config_section = self.values.entry(pair.section).or_default();

            match pair.value {
                Some(raw_value) => {
                    let config_value = ConfigValue::new_raw_arg(raw_value);
                    config_section.values.insert(pair.key, config_value)
                }
                None => config_section.values.remove(&pair.key),
            };
        }
        Ok(())
    }

    pub(crate) fn finish(self) -> bsmr_error::Result<BsmrConfig> {
        let ConfigParser { values } = self;

        let values = ConfigResolver::resolve(values)?;

        Ok(BsmrConfig(Arc::new(ConfigData { values })))
    }

    pub(crate) fn join(&mut self, other: &ConfigParser) {
        for (section, section_builder) in other.values.iter() {
            for (key, value) in section_builder.values.iter() {
                self.values
                    .entry(section.to_owned())
                    .or_default()
                    .values
                    .insert(key.to_owned(), value.clone());
            }
        }
    }

    fn declares_root_cell(&self) -> bool {
        ["cells", "repositories"]
            .iter()
            .filter_map(|section| self.values.get(*section))
            .flat_map(|section| section.values.values())
            .any(|path| {
                RelativePath::unchecked_new(path.raw_value())
                    .normalize()
                    .as_str()
                    .is_empty()
            })
    }

    /// Applies built-in single-project defaults beneath the root config's own settings.
    /// A config that maps a cell to `.` names its own root and owns the whole layout, so the
    /// defaults, which alias `toolchains` to a cell named `root`, would contradict it.
    pub(crate) fn apply_root_defaults(&mut self) {
        if self.declares_root_cell() {
            return;
        }
        let source = Arc::new(ConfigFileLocation {
            path: "<default>".to_owned(),
            include_source: None,
        });
        let toolchains_aliased = ["cell_aliases", "repository_aliases"]
            .iter()
            .any(|section| {
                self.values
                    .get(*section)
                    .is_some_and(|builder| builder.values.contains_key("toolchains"))
            });
        let mut defaults = vec![
            ("cells", "root", "."),
            ("cells", "prelude", "prelude"),
            ("cells", "none", "none"),
            ("cell_aliases", "config", "prelude"),
            ("cell_aliases", "ovr_config", "prelude"),
            ("cell_aliases", "upstream", "none"),
            ("external_cells", "prelude", "bundled"),
            (
                "parser",
                "target_platform_detector_spec",
                "target:root//...->prelude//platforms:default target:prelude//...->prelude//platforms:default target:toolchains//...->prelude//platforms:default",
            ),
            ("build", "execution_platforms", "prelude//platforms:default"),
        ];
        if !toolchains_aliased {
            defaults.push(("cells", "toolchains", "toolchains"));
            defaults.push(("external_cells", "toolchains", "bundled"));
        }
        for (index, (section, key, value)) in defaults.iter().enumerate() {
            self.values
                .entry((*section).to_owned())
                .or_default()
                .values
                .entry((*key).to_owned())
                .or_insert_with(|| {
                    ConfigValue::new_raw(
                        ConfigFileLocationWithLine {
                            source_file: source.dupe(),
                            line: index + 1,
                        },
                        (*value).to_owned(),
                    )
                });
        }
    }

    /// Sets `deps.<name>` to the reference each locked dependency is pulled by, so build files
    /// read a locked image with `read_root_config("deps", "<name>")`.
    pub(crate) fn apply_locked_references(&mut self, lock: &DependencyLock) {
        let source = Arc::new(ConfigFileLocation {
            path: DEPENDENCY_LOCK_FILE.to_owned(),
            include_source: None,
        });
        let section = self.values.entry("deps".to_owned()).or_default();
        for (index, dep) in lock.deps.iter().enumerate() {
            let Some(reference) = dep.reference() else {
                continue;
            };
            section.values.insert(
                dep.name().to_owned(),
                ConfigValue::new_raw(
                    ConfigFileLocationWithLine {
                        source_file: source.dupe(),
                        line: index + 1,
                    },
                    reference,
                ),
            );
        }
    }

    pub(crate) fn filter_values<F>(mut self, filter: F) -> Self
    where
        F: Fn(&BsmrconfigKeyRef) -> bool,
    {
        for (section, section_builder) in self.values.iter_mut() {
            section_builder.values.retain(|key, _| {
                filter(&BsmrconfigKeyRef {
                    section,
                    property: key,
                })
            });
        }
        self
    }

    pub(crate) fn to_proto_external_config_values(
        &self,
        is_cli: bool,
    ) -> Vec<bsmr_data::ConfigValue> {
        self.values
            .iter()
            .flat_map(|(k, v)| {
                v.values.iter().map(|(key, value)| bsmr_data::ConfigValue {
                    section: k.to_owned(),
                    key: key.to_owned(),
                    value: value.raw_value().to_owned(),
                    cell: None,
                    is_cli,
                })
            })
            .collect()
    }
    pub(crate) fn combine(external_path_configs: Vec<ExternalPathBsmrconfigData>) -> Self {
        let mut parser = ConfigParser::new();
        external_path_configs
            .into_iter()
            .for_each(|o| parser.join(&o.parse_state));
        parser
    }
}

impl<'p> ConfigFileParser<'p> {
    fn new(values: &'p mut ConfigParser) -> Self {
        ConfigFileParser {
            include_stack: Vec::new(),
            current_file: None,
            current_section: Self::unspecified_section(),
            values,
        }
    }

    fn unspecified_section() -> (String, BTreeMap<String, ConfigValue>) {
        ("__unspecified__".to_owned(), BTreeMap::new())
    }

    fn push_file(&mut self, line: usize, path: &ConfigPath) -> bsmr_error::Result<()> {
        let include_source = ConfigFileLocationWithLine {
                source_file: self.current_file.dupe().unwrap_or_else(|| panic!("push_file() called without any files on the include stack. top-level files should use start_file()")),
                line,
            };

        self.include_stack.push(include_source.clone());

        let source_file = Arc::new(ConfigFileLocation {
            path: path.to_string(),
            include_source: Some(Location::File(include_source)),
        });
        self.current_file = Some(source_file);
        Ok(())
    }

    fn start_file(
        &mut self,
        path: &ConfigPath,
        source: Option<Location>,
    ) -> bsmr_error::Result<()> {
        let source_file = Arc::new(ConfigFileLocation {
            path: path.to_string(),
            include_source: source,
        });
        self.current_file = Some(source_file);
        Ok(())
    }

    fn pop_file(&mut self) {
        match self.include_stack.pop() {
            Some(loc) => {
                self.current_file = Some(loc.source_file);
            }
            None => {
                self.current_file = None;
            }
        }
    }

    fn location(&self, line_number: usize) -> ConfigFileLocationWithLine {
        ConfigFileLocationWithLine {
            source_file: self
                .current_file
                .dupe()
                .unwrap_or_else(|| panic!("tried to get location without any current file.")),
            // Our line numbers at this point are 0-based, but most people expect file line numbers to be 1-based.
            line: line_number + 1,
        }
    }

    /// Return value indicates whether the file existed or not
    fn parse_file_on_stack<'a>(
        &'a mut self,
        config_path: &'a ConfigPath,
        parse_includes: bool,
        file_ops: &'a mut dyn ConfigParserFileOps,
    ) -> BoxFuture<'a, bsmr_error::Result<bool>> {
        async move {
            let file_lines = match file_ops.read_file_lines_if_exists(config_path).await? {
                Some(lines) => lines,
                None if matches!(config_path, ConfigPath::Project(path) if path.as_str() == ".bsmr")
                    && file_ops
                        .read_file_lines_if_exists(&ConfigPath::Project(
                            bsmr_core::fs::project_rel_path::ProjectRelativePathBuf::try_from(
                                "Cargo.toml".to_owned(),
                            )?,
                        ))
                        .await?
                        .is_some() =>
                {
                    crate::rust_graph::project::CONFIG
                        .lines()
                        .map(str::to_owned)
                        .collect()
                }
                None => return Ok(false),
            };
            self.parse_lines(config_path, file_lines, parse_includes, file_ops)
                .await?;
            Ok(true)
        }
        .boxed()
    }

    fn strip_line_comment(line: &str) -> &str {
        match line.split_once(" #") {
            Some((before, _)) => before,
            None => line,
        }
    }

    fn parse_section_marker(line: &str) -> bsmr_error::Result<Option<&str>> {
        // We allow trailing comment markers at the end of sections, since otherwise
        // using oss-enable/oss-disable is super tricky
        match line.strip_prefix('[') {
            Some(remaining) => match Self::strip_line_comment(remaining).strip_suffix(']') {
                None => Err(ConfigError::SectionMissingTrailingBracket(line.to_owned()).into()),
                Some(section) => Ok(Some(section)),
            },
            None => Ok(None),
        }
    }

    async fn parse_lines(
        &mut self,
        config_path: &ConfigPath,
        lines: Vec<String>,
        parse_includes: bool,
        file_ops: &mut dyn ConfigParserFileOps,
    ) -> bsmr_error::Result<()> {
        let lines = lines
            .into_iter()
            // Trim leading/trailing whitespace.
            .map(|line| line.trim().to_owned())
            // add line numbers
            .enumerate()
            // Coalesce escaped newlines.
            .coalesce(|(i, mut prev), (j, next)| {
                if prev.ends_with('\\') {
                    prev.truncate(prev.len() - 1);
                    prev.push_str(&next);
                    Ok((i, prev))
                } else {
                    Err(((i, prev), (j, next)))
                }
            })
            // Remove commented lines.
            // This needs to come after the coalesce in case someone has an empty line after an escaped newline
            // Remove empty lines and comment lines (support both '#' and ';' for comment lines)
            .filter(|(_, l)| !l.is_empty() && !l.starts_with('#') && !l.starts_with(';'));

        for (i, line) in lines {
            if let Some(section) = Self::parse_section_marker(&line)? {
                // Start the new section, grabbing the recorded values for the previous
                // section.
                let section = std::mem::replace(
                    &mut self.current_section,
                    (section.to_owned(), BTreeMap::new()),
                );
                self.commit_section(section)
            } else if let Some((key, val)) = line.split_once('=') {
                let key = key.trim();
                let val = val.trim();
                if key.is_empty() {
                    return Err(ConfigError::EmptyKey(line.to_owned()).into());
                }
                self.current_section.1.insert(
                    key.to_owned(),
                    ConfigValue::new_raw(self.location(i), val.to_owned()),
                );
            } else if let Some(m) = FILE_INCLUDE.captures(&line) {
                if parse_includes {
                    let include = m.name("include").unwrap().as_str();
                    let include = if cfg!(windows) && include.contains(':') {
                        // On Windows absolute includes look like /C:/foo/bar.
                        // For compatibility with Python parser we need to support this.
                        include.trim_start_matches('/')
                    } else {
                        include
                    };
                    let optional = m.name("optional").is_some();
                    // Note: Using `AbsNormPath` to preserve existing behavior of requiring normalized paths
                    let include_file = if let Ok(absolute) = AbsNormPath::new(include) {
                        ConfigPath::Global(absolute.to_owned().into_abs_path_buf())
                    } else {
                        let relative = RelativePath::unchecked_new(include);
                        match config_path.join_to_parent_normalized(relative) {
                            Ok(d) => d,
                            Err(_) => {
                                return Err(ConfigError::BadIncludePath(include.to_owned()).into());
                            }
                        }
                    };

                    self.push_file(i, &include_file)?;
                    let exists = self
                        .parse_file_on_stack(&include_file, parse_includes, file_ops)
                        .await?;
                    self.pop_file();

                    if !exists && !optional {
                        return Err(ConfigError::MissingInclude(include.to_owned()).into());
                    }
                }
            } else {
                return Err(ConfigError::InvalidLine(line.to_owned()).into());
            }
        }
        Ok(())
    }

    fn commit_section(&mut self, section: (String, BTreeMap<String, ConfigValue>)) {
        let (section, values) = section;
        // Commit the previous section.
        let committed = self.values.values.entry(section).or_default();
        values.into_iter().for_each(|(k, v)| {
            committed.values.insert(k, v);
        });
    }

    fn finish_file(&mut self) {
        self.pop_file();

        let section = std::mem::replace(&mut self.current_section, Self::unspecified_section());
        self.commit_section(section);
    }
}
