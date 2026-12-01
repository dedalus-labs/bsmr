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

use bsmr_core::cells::CellAliasResolver;
use bsmr_core::cells::CellResolver;
use bsmr_core::cells::cell_path::CellPath;
use bsmr_core::fs::project_rel_path::ProjectRelativePath;
use bsmr_core::pattern::pattern::ParsedPattern;
use bsmr_core::pattern::pattern::ParsedPatternWithModifiers;
use bsmr_core::pattern::pattern_type::ConfiguredProvidersPatternExtra;
use bsmr_core::pattern::pattern_type::PatternType;
use bsmr_core::pattern::unparsed::UnparsedPatterns;
use bsmr_fs::paths::RelativePath;
use dice::DiceComputations;

use crate::dice::cells::HasCellResolver;
use crate::pattern::resolve::ResolveTargetPatterns;
use crate::pattern::resolve::ResolvedPattern;
use crate::rust_graph::entry::Origin;
use crate::target_aliases::BsmrConfigTargetAliasResolver;
use crate::target_aliases::HasTargetAliasResolver;

struct PatternParser {
    cell_resolver: CellResolver,
    cell_alias_resolver: CellAliasResolver,
    cwd: CellPath,
    target_alias_resolver: BsmrConfigTargetAliasResolver,
}

impl PatternParser {
    /// Directory shorthand belongs to Cargo only when no explicit alias or build file owns it.
    async fn expand(
        &self,
        ctx: &mut DiceComputations<'_>,
        values: &[String],
    ) -> bsmr_error::Result<Vec<(String, Origin)>> {
        use bsmr_core::target_aliases::TargetAliasResolver;
        let mut expanded = Vec::new();
        for value in values {
            if !value.contains([':', '[', ']', '(', ')'])
                && !value.contains("//")
                && !value.contains("...")
                && self.target_alias_resolver.get(value)?.is_none()
            {
                let cwd = self.cell_resolver.resolve_path(self.cwd.as_ref())?;
                let path = cwd.join_normalized(RelativePath::new(value)?)?;
                let cell_path = self.cell_resolver.get_cell_path(&path);
                if let Some(labels) =
                    crate::rust_graph::dice::directory(ctx, cell_path.clone()).await?
                {
                    expanded.extend(labels.into_iter().map(|label| (label, Origin::Directory)));
                    continue;
                }
                if let Some(labels) = crate::go_manifests::directory(ctx, cell_path).await? {
                    expanded.extend(labels.into_iter().map(|label| (label, Origin::Directory)));
                    continue;
                }
            }
            expanded.push((value.to_owned(), Origin::Explicit));
        }
        Ok(expanded)
    }

    async fn new(
        ctx: &mut DiceComputations<'_>,
        cwd: &ProjectRelativePath,
    ) -> bsmr_error::Result<Self> {
        let cell_resolver = ctx.get_cell_resolver().await?;

        let cwd = cell_resolver.get_cell_path(&cwd);
        let cell_name = cwd.cell();

        let target_alias_resolver = ctx.target_alias_resolver().await?;
        let cell_alias_resolver = ctx.get_cell_alias_resolver(cell_name).await?;

        Ok(Self {
            cell_resolver,
            cell_alias_resolver,
            cwd,
            target_alias_resolver,
        })
    }

    fn parse_pattern<T: PatternType>(&self, pattern: &str) -> bsmr_error::Result<ParsedPattern<T>> {
        ParsedPattern::parse_relaxed(
            &self.target_alias_resolver,
            self.cwd.as_ref(),
            pattern,
            &self.cell_resolver,
            &self.cell_alias_resolver,
        )
    }

    fn parse_pattern_with_modifiers<T: PatternType>(
        &self,
        pattern: &str,
    ) -> bsmr_error::Result<ParsedPatternWithModifiers<T>> {
        ParsedPatternWithModifiers::parse_relaxed(
            &self.target_alias_resolver,
            self.cwd.as_ref(),
            pattern,
            &self.cell_resolver,
            &self.cell_alias_resolver,
        )
    }
}

/// Parse target patterns out of command line arguments.
///
/// The format allowed here is more relaxed than in build files and elsewhere, so only use this
/// with strings passed by the user on the CLI.
/// See `ParsedPattern::parse_relaxed` for details.
pub async fn parse_patterns_from_cli_args<T: PatternType>(
    ctx: &mut DiceComputations<'_>,
    target_patterns: &[String],
    cwd: &ProjectRelativePath,
) -> bsmr_error::Result<Vec<ParsedPattern<T>>> {
    let parser = PatternParser::new(ctx, cwd).await?;

    parser
        .expand(ctx, target_patterns)
        .await?
        .into_iter()
        .map(|(value, _)| parser.parse_pattern(&value))
        .collect()
}

pub async fn parse_patterns_with_modifiers_from_cli_args<T: PatternType>(
    ctx: &mut DiceComputations<'_>,
    target_patterns: &[String],
    cwd: &ProjectRelativePath,
) -> bsmr_error::Result<Vec<ParsedPatternWithModifiers<T>>> {
    let parser = PatternParser::new(ctx, cwd).await?;

    parser
        .expand(ctx, target_patterns)
        .await?
        .into_iter()
        .map(|(value, _)| parser.parse_pattern_with_modifiers(&value))
        .collect()
}

/// Retain directory selection while using the same native syntax and alias resolution.
pub(crate) async fn cargo_patterns(
    ctx: &mut DiceComputations<'_>,
    target_patterns: &[String],
    cwd: &ProjectRelativePath,
) -> bsmr_error::Result<Vec<(ParsedPattern<ConfiguredProvidersPatternExtra>, Origin)>> {
    let parser = PatternParser::new(ctx, cwd).await?;
    parser
        .expand(ctx, target_patterns)
        .await?
        .into_iter()
        .map(|(value, origin)| {
            Ok((
                parser.parse_pattern_with_modifiers(&value)?.parsed_pattern,
                origin,
            ))
        })
        .collect()
}

pub async fn parse_patterns_from_cli_args_typed<T: PatternType>(
    ctx: &mut DiceComputations<'_>,
    patterns: &UnparsedPatterns<T>,
) -> bsmr_error::Result<Vec<ParsedPattern<T>>> {
    parse_patterns_from_cli_args(ctx, patterns.patterns(), patterns.working_dir()).await
}

pub async fn parse_and_resolve_patterns_from_cli_args<T: PatternType>(
    ctx: &mut DiceComputations<'_>,
    target_patterns: &[String],
    cwd: &ProjectRelativePath,
) -> bsmr_error::Result<ResolvedPattern<T>> {
    let patterns = parse_patterns_from_cli_args(ctx, target_patterns, cwd).await?;
    ResolveTargetPatterns::resolve(ctx, &patterns).await
}

pub async fn parse_and_resolve_patterns_with_modifiers_from_cli_args<T: PatternType>(
    ctx: &mut DiceComputations<'_>,
    target_patterns: &[String],
    cwd: &ProjectRelativePath,
) -> bsmr_error::Result<ResolvedPattern<T>> {
    let patterns = parse_patterns_with_modifiers_from_cli_args(ctx, target_patterns, cwd).await?;
    ResolveTargetPatterns::resolve_with_modifiers(ctx, &patterns).await
}
