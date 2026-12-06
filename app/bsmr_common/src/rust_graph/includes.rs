//===----------------------------------------------------------------------===//
// Copyright (c) 2026 Dedalus Labs, Inc. and its contributors
// SPDX-License-Identifier: Apache-2.0
//===----------------------------------------------------------------------===//

//! Discovers compile-time Rust file inclusions outside a crate's own source listing.

use std::collections::BTreeSet;
use std::collections::VecDeque;
use std::path::Component;
use std::path::Path;
use std::sync::Arc;

use async_trait::async_trait;
use bsmr_core::cells::cell_path::CellPath;
use bsmr_core::cells::name::CellName;
use bsmr_core::cells::paths::CellRelativePathBuf;
use bsmr_core::package::PackageLabel;
use bsmr_core::package::package_relative_path::PackageRelativePath;
use dice::DiceComputations;
use dice::Key;
use dice::OkPagableValueSerialize;
use dice::ValueSerialize;
use dice_futures::cancellation::CancellationContext;
use pagable::Pagable;
use pagable::pagable_typetag;

use crate::file_ops::dice::DiceFileComputations;
use crate::file_ops::error::FileReadErrorContext;
use crate::package_listing::dice::DicePackageListingResolver;

#[derive(
    Clone,
    Debug,
    Eq,
    Hash,
    PartialEq,
    allocative::Allocative,
    derive_more::Display,
    Pagable
)]
#[display("CrateIncludesKey({}, {})", _0, _1)]
#[pagable_typetag(dice::DiceKeyDyn)]
/// Cache boundary isolating compile-time include discovery per crate package.
struct CrateIncludesKey(CellName, String);

/// Returns workspace-relative files referenced by compile-time include macros or `#[path]`.
pub(super) async fn discover(
    ctx: &mut DiceComputations<'_>,
    cell: CellName,
    package_rel: &str,
) -> bsmr_error::Result<Arc<Vec<String>>> {
    ctx.compute(&CrateIncludesKey(cell, package_rel.to_owned()))
        .await?
}

/// Reports whether a path segment belongs to a generated or VCS directory skipped during scanning.
fn is_ignored_segment(path: &str) -> bool {
    path.split('/')
        .any(|part| ["target", "bsmr-out", ".git", "node_modules"].contains(&part))
}

/// Reports whether `path` lies directly within `package_rel` without entering a listed subpackage.
fn within_package_tree(path: &str, package_rel: &str, subpackages: &BTreeSet<String>) -> bool {
    let inside = if package_rel.is_empty() {
        true
    } else {
        path.starts_with(&format!("{package_rel}/"))
    };
    inside
        && !subpackages
            .iter()
            .any(|sub| path == sub || path.starts_with(&format!("{sub}/")))
}

#[async_trait]
impl Key for CrateIncludesKey {
    type Value = bsmr_error::Result<Arc<Vec<String>>>;

    /// Scans `.rs` sources owned by one workspace crate for static compile-time file inclusions.
    async fn compute(
        &self,
        ctx: &mut DiceComputations,
        _cancellations: &CancellationContext,
    ) -> Self::Value {
        let mut queue = VecDeque::new();
        let mut visited = BTreeSet::new();
        let mut subpackages = BTreeSet::new();
        let mut pending_dirs = VecDeque::from([self.1.clone()]);
        while let Some(directory) = pending_dirs.pop_front() {
            let Ok(rel) = CellRelativePathBuf::try_from(directory.clone()) else {
                continue;
            };
            let Ok(label) = PackageLabel::new(self.0, &rel) else {
                continue;
            };
            let listing = DicePackageListingResolver(ctx)
                .resolve_package_listing(label)
                .await?;
            for nested in listing.subpackages_within(PackageRelativePath::empty()) {
                let child = if directory.is_empty() {
                    nested.to_string()
                } else {
                    format!("{directory}/{nested}")
                };
                if is_ignored_segment(&child) {
                    continue;
                }
                subpackages.insert(child.clone());
                // Do not descend into nested Cargo crates; scan only this crate's own `.rs` files.
                let nested_manifest = CellPath::new(
                    self.0,
                    CellRelativePathBuf::try_from(format!("{child}/Cargo.toml"))?,
                );
                if !DiceFileComputations::exists_matching_exact_case(ctx, nested_manifest.as_ref())
                    .await?
                {
                    pending_dirs.push_back(child);
                }
            }
            for file in listing.files().files() {
                let relative = if directory.is_empty() {
                    file.to_string()
                } else {
                    format!("{directory}/{file}")
                };
                if is_ignored_segment(&relative) || !relative.ends_with(".rs") {
                    continue;
                }
                if visited.insert(relative.clone()) {
                    queue.push_back(relative);
                }
            }
        }

        let mut discovered = BTreeSet::new();
        while let Some(rs_file) = queue.pop_front() {
            let cell_path = CellPath::new(self.0, CellRelativePathBuf::try_from(rs_file.clone())?);
            let source = match DiceFileComputations::read_file(ctx, cell_path.as_ref())
                .await
                .without_package_context_information()
            {
                Ok(text) => text,
                Err(_) => continue,
            };
            let file_dir = rs_file.rsplit_once('/').map_or("", |(parent, _)| parent);
            for candidate in extract_included_paths(&source, file_dir, &self.1) {
                let Ok(rel) = CellRelativePathBuf::try_from(candidate.clone()) else {
                    continue;
                };
                let target = CellPath::new(self.0, rel);
                if !DiceFileComputations::exists_matching_exact_case(ctx, target.as_ref()).await? {
                    continue;
                }
                if !within_package_tree(&candidate, &self.1, &subpackages) {
                    discovered.insert(candidate.clone());
                }
                if candidate.ends_with(".rs") && visited.insert(candidate.clone()) {
                    queue.push_back(candidate);
                }
            }
        }
        Ok(Arc::new(discovered.into_iter().collect()))
    }

    /// Cuts off Cargo replanning when `.rs` edits do not change discovered external includes.
    fn equality(x: &Self::Value, y: &Self::Value) -> bool {
        matches!((x, y), (Ok(x), Ok(y)) if x == y)
    }

    /// Persists successful include lists through DICE.
    fn value_serialize() -> impl ValueSerialize<Value = Self::Value> {
        OkPagableValueSerialize::<Self::Value>::new()
    }
}

/// Resolves a relative path from `base_dir` to a normalized cell-relative path without escaping root.
fn normalize_cell_path(base_dir: &str, relative: &str) -> Option<String> {
    if relative.is_empty() {
        return None;
    }
    let path = Path::new(relative);
    let mut parts: Vec<String> = base_dir
        .split('/')
        .filter(|part| !part.is_empty())
        .map(ToOwned::to_owned)
        .collect();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                parts.pop()?;
            }
            Component::Normal(segment) => {
                parts.push(segment.to_str()?.to_owned());
            }
            Component::RootDir | Component::Prefix(_) => return None,
        }
    }
    if parts.is_empty() {
        return None;
    }
    Some(parts.join("/"))
}

/// Extracts normalized cell-relative paths referenced by `include_bytes!`, `include_str!`,
/// `include!`, and `#[path = "..."]` in one Rust source file.
pub(super) fn extract_included_paths(
    source: &str,
    file_dir: &str,
    package_rel: &str,
) -> Vec<String> {
    let mut scanner = Scanner::new(source);
    let mut results = Vec::new();
    while let Some(token) = scanner.next_token() {
        match token {
            Token::Ident(name)
                if matches!(name.as_str(), "include_bytes" | "include_str" | "include") =>
            {
                if matches!(scanner.peek_token(), Some(Token::Bang)) {
                    scanner.next_token();
                    if let Some(resolved) = parse_include_args(&mut scanner, file_dir, package_rel)
                    {
                        results.push(resolved);
                    }
                }
            }
            Token::Hash => {
                if matches!(scanner.peek_token(), Some(Token::Open('['))) {
                    scanner.next_token();
                    parse_path_attribute(&mut scanner, file_dir, &mut results);
                }
            }
            _ => {}
        }
    }
    results
}

/// Parses the argument list of an `include_*!` macro invocation.
fn parse_include_args(
    scanner: &mut Scanner<'_>,
    file_dir: &str,
    package_rel: &str,
) -> Option<String> {
    let close = match scanner.next_token()? {
        Token::Open('(') => ')',
        Token::Open('[') => ']',
        Token::Open('{') => '}',
        _ => return None,
    };
    let tokens = collect_balanced(scanner, close)?;
    resolve_path_expr(&tokens, file_dir, package_rel)
}

/// Extracts `path = "..."` entries inside a Rust `#[...]` attribute.
fn parse_path_attribute(scanner: &mut Scanner<'_>, file_dir: &str, results: &mut Vec<String>) {
    let Some(tokens) = collect_balanced(scanner, ']') else {
        return;
    };
    let mut index = 0;
    while index + 2 < tokens.len() {
        if matches!(&tokens[index], Token::Ident(name) if name == "path")
            && matches!(tokens[index + 1], Token::Equals)
            && let Token::Str(value) = &tokens[index + 2]
        {
            if let Some(normalized) = normalize_cell_path(file_dir, value) {
                results.push(normalized);
            }
            index += 3;
            continue;
        }
        index += 1;
    }
}

/// Collects tokens up to the matching closing delimiter `close`.
fn collect_balanced(scanner: &mut Scanner<'_>, close: char) -> Option<Vec<Token>> {
    let mut tokens = Vec::new();
    let mut depth: usize = 1;
    while let Some(token) = scanner.next_token() {
        match token {
            Token::Open(_) => {
                depth += 1;
                tokens.push(token);
            }
            Token::Close(ch) => {
                depth -= 1;
                if depth == 0 {
                    return (ch == close).then_some(tokens);
                }
                tokens.push(token);
            }
            other => tokens.push(other),
        }
    }
    None
}

/// Evaluates a static path expression (`"..."` or `concat!(...)`) into a normalized cell path.
fn resolve_path_expr(tokens: &[Token], file_dir: &str, package_rel: &str) -> Option<String> {
    let trimmed = trim_trailing_comma(tokens);
    if let [Token::Str(literal)] = trimmed {
        return normalize_cell_path(file_dir, literal);
    }
    let (macro_name, inner) = parse_macro_call(trimmed)?;
    if macro_name != "concat" {
        return None;
    }
    let args = split_top_level_commas(inner);
    if args.is_empty() {
        return None;
    }
    let mut base = file_dir;
    let mut start = 0;
    if is_manifest_dir_env(args[0]) {
        base = package_rel;
        start = 1;
    }
    let mut joined = String::new();
    for arg in &args[start..] {
        let [Token::Str(part)] = arg else {
            return None;
        };
        joined.push_str(part);
    }
    let relative = if start == 1 {
        joined.strip_prefix('/').unwrap_or(&joined)
    } else {
        joined.as_str()
    };
    normalize_cell_path(base, relative)
}

/// Removes a single trailing comma from a token slice.
fn trim_trailing_comma(tokens: &[Token]) -> &[Token] {
    match tokens.last() {
        Some(Token::Comma) => &tokens[..tokens.len() - 1],
        _ => tokens,
    }
}

/// Recognizes `[path::]name!(inner)` and returns `(name, inner)`.
fn parse_macro_call(tokens: &[Token]) -> Option<(&str, &[Token])> {
    let bang = tokens
        .iter()
        .position(|token| matches!(token, Token::Bang))?;
    if bang == 0 || bang + 2 >= tokens.len() {
        return None;
    }
    let Token::Ident(name) = &tokens[bang - 1] else {
        return None;
    };
    let expected_close = match tokens[bang + 1] {
        Token::Open('(') => ')',
        Token::Open('[') => ']',
        Token::Open('{') => '}',
        _ => return None,
    };
    if !matches!(tokens.last(), Some(Token::Close(ch)) if *ch == expected_close) {
        return None;
    }
    Some((name.as_str(), &tokens[bang + 2..tokens.len() - 1]))
}

/// Reports whether `tokens` is `env!("CARGO_MANIFEST_DIR")` (with optional `std::`/`core::`).
fn is_manifest_dir_env(tokens: &[Token]) -> bool {
    let Some((name, inner)) = parse_macro_call(tokens) else {
        return false;
    };
    name == "env"
        && matches!(
            trim_trailing_comma(inner),
            [Token::Str(var)] if var == "CARGO_MANIFEST_DIR"
        )
}

/// Splits a token slice on top-level commas, omitting any empty trailing segment.
fn split_top_level_commas(tokens: &[Token]) -> Vec<&[Token]> {
    let mut parts = Vec::new();
    let mut start = 0;
    let mut depth: usize = 0;
    for (index, token) in tokens.iter().enumerate() {
        match token {
            Token::Open(_) => depth += 1,
            Token::Close(_) => depth = depth.saturating_sub(1),
            Token::Comma if depth == 0 => {
                parts.push(&tokens[start..index]);
                start = index + 1;
            }
            _ => {}
        }
    }
    if start < tokens.len() {
        parts.push(&tokens[start..]);
    }
    parts
}

/// Minimal Rust lexer tokens needed to find include macros and path attributes.
#[derive(Clone, Debug, Eq, PartialEq)]
enum Token {
    Ident(String),
    Str(String),
    Bang,
    Hash,
    Equals,
    Comma,
    Open(char),
    Close(char),
    Other,
}

/// Lightweight Rust lexer that skips comments, char literals, and handles raw/escaped strings.
struct Scanner<'a> {
    bytes: &'a [u8],
    pos: usize,
    peeked: Option<Option<Token>>,
}

impl<'a> Scanner<'a> {
    /// Creates a scanner positioned at the start of `source`.
    fn new(source: &'a str) -> Self {
        Self {
            bytes: source.as_bytes(),
            pos: 0,
            peeked: None,
        }
    }

    /// Peeks at the next token without advancing the stream.
    fn peek_token(&mut self) -> Option<&Token> {
        if self.peeked.is_none() {
            self.peeked = Some(self.read_token());
        }
        self.peeked.as_ref().and_then(Option::as_ref)
    }

    /// Consumes and returns the next token.
    fn next_token(&mut self) -> Option<Token> {
        if let Some(peeked) = self.peeked.take() {
            return peeked;
        }
        self.read_token()
    }

    /// Advances past whitespace and Rust line/block comments.
    fn skip_ws_and_comments(&mut self) {
        loop {
            while self.pos < self.bytes.len() && self.bytes[self.pos].is_ascii_whitespace() {
                self.pos += 1;
            }
            if self.pos + 1 < self.bytes.len() && self.bytes[self.pos] == b'/' {
                if self.bytes[self.pos + 1] == b'/' {
                    self.pos += 2;
                    while self.pos < self.bytes.len() && self.bytes[self.pos] != b'\n' {
                        self.pos += 1;
                    }
                    continue;
                }
                if self.bytes[self.pos + 1] == b'*' {
                    self.pos += 2;
                    let mut depth = 1usize;
                    while self.pos + 1 < self.bytes.len() && depth > 0 {
                        if self.bytes[self.pos] == b'/' && self.bytes[self.pos + 1] == b'*' {
                            depth += 1;
                            self.pos += 2;
                        } else if self.bytes[self.pos] == b'*' && self.bytes[self.pos + 1] == b'/' {
                            depth -= 1;
                            self.pos += 2;
                        } else {
                            self.pos += 1;
                        }
                    }
                    continue;
                }
            }
            break;
        }
    }

    /// Lexes the next token from the byte slice.
    fn read_token(&mut self) -> Option<Token> {
        self.skip_ws_and_comments();
        let ch = *self.bytes.get(self.pos)?;
        match ch {
            b'!' => {
                self.pos += 1;
                Some(Token::Bang)
            }
            b'#' => {
                self.pos += 1;
                Some(Token::Hash)
            }
            b'=' => {
                self.pos += 1;
                Some(Token::Equals)
            }
            b',' => {
                self.pos += 1;
                Some(Token::Comma)
            }
            b'(' | b'[' | b'{' => {
                self.pos += 1;
                Some(Token::Open(ch as char))
            }
            b')' | b']' | b'}' => {
                self.pos += 1;
                Some(Token::Close(ch as char))
            }
            b'"' => Some(self.read_quoted_string()),
            b'\'' => {
                self.skip_char_or_lifetime();
                Some(Token::Other)
            }
            b'r' | b'b' | b'c' => {
                if let Some(token) = self.try_read_prefixed_string() {
                    return Some(token);
                }
                Some(self.read_ident())
            }
            b'a'..=b'z' | b'A'..=b'Z' | b'_' => Some(self.read_ident()),
            _ => {
                self.pos += 1;
                Some(Token::Other)
            }
        }
    }

    /// Reads a raw or byte/c-prefixed string literal if positioned at one.
    fn try_read_prefixed_string(&mut self) -> Option<Token> {
        let start = self.pos;
        let mut cursor = start;
        let first = self.bytes[cursor];
        let is_raw = if first == b'r' {
            cursor += 1;
            true
        } else if (first == b'b' || first == b'c') && self.bytes.get(cursor + 1) == Some(&b'r') {
            cursor += 2;
            true
        } else if (first == b'b' || first == b'c') && self.bytes.get(cursor + 1) == Some(&b'"') {
            self.pos = cursor + 1;
            return Some(self.read_quoted_string());
        } else if first == b'b' && self.bytes.get(cursor + 1) == Some(&b'\'') {
            self.pos = cursor + 1;
            self.skip_char_or_lifetime();
            return Some(Token::Other);
        } else {
            false
        };
        if !is_raw {
            return None;
        }
        let mut hashes = 0usize;
        while self.bytes.get(cursor) == Some(&b'#') {
            hashes += 1;
            cursor += 1;
        }
        if self.bytes.get(cursor) != Some(&b'"') {
            return None;
        }
        cursor += 1;
        let content_start = cursor;
        while cursor < self.bytes.len() {
            if self.bytes[cursor] == b'"' {
                let mut matched = 0;
                while matched < hashes && self.bytes.get(cursor + 1 + matched) == Some(&b'#') {
                    matched += 1;
                }
                if matched == hashes {
                    let content = std::str::from_utf8(&self.bytes[content_start..cursor])
                        .unwrap_or_default()
                        .to_owned();
                    self.pos = cursor + 1 + hashes;
                    return Some(Token::Str(content));
                }
            }
            cursor += 1;
        }
        self.pos = self.bytes.len();
        Some(Token::Other)
    }

    /// Reads a double-quoted Rust string literal, decoding common escape sequences.
    fn read_quoted_string(&mut self) -> Token {
        self.pos += 1;
        let mut out = String::new();
        while self.pos < self.bytes.len() {
            let b = self.bytes[self.pos];
            if b == b'"' {
                self.pos += 1;
                return Token::Str(out);
            }
            if b == b'\\' {
                self.pos += 1;
                let Some(&escaped) = self.bytes.get(self.pos) else {
                    break;
                };
                self.pos += 1;
                match escaped {
                    b'\\' => out.push('\\'),
                    b'"' => out.push('"'),
                    b'n' => out.push('\n'),
                    b'r' => out.push('\r'),
                    b't' => out.push('\t'),
                    b'\n' => {
                        while self.pos < self.bytes.len()
                            && self.bytes[self.pos].is_ascii_whitespace()
                        {
                            self.pos += 1;
                        }
                    }
                    other => out.push(other as char),
                }
                continue;
            }
            let ch = std::str::from_utf8(&self.bytes[self.pos..])
                .ok()
                .and_then(|s| s.chars().next());
            if let Some(ch) = ch {
                out.push(ch);
                self.pos += ch.len_utf8();
            } else {
                self.pos += 1;
            }
        }
        Token::Other
    }

    /// Skips a character literal while leaving lifetimes like `'static` properly tokenized.
    fn skip_char_or_lifetime(&mut self) {
        self.pos += 1;
        if self.pos >= self.bytes.len() {
            return;
        }
        if self.bytes[self.pos] == b'\\' {
            self.pos += 2;
            while self.pos < self.bytes.len() && self.bytes[self.pos] != b'\'' {
                self.pos += 1;
            }
            if self.pos < self.bytes.len() {
                self.pos += 1;
            }
            return;
        }
        let next_char_len = std::str::from_utf8(&self.bytes[self.pos..])
            .ok()
            .and_then(|s| s.chars().next())
            .map_or(1, char::len_utf8);
        if self.bytes.get(self.pos + next_char_len) == Some(&b'\'') {
            self.pos += next_char_len + 1;
        }
    }

    /// Reads an ASCII Rust identifier.
    fn read_ident(&mut self) -> Token {
        let start = self.pos;
        while self.pos < self.bytes.len()
            && (self.bytes[self.pos].is_ascii_alphanumeric() || self.bytes[self.pos] == b'_')
        {
            self.pos += 1;
        }
        let ident = std::str::from_utf8(&self.bytes[start..self.pos])
            .unwrap_or_default()
            .to_owned();
        Token::Ident(ident)
    }
}
