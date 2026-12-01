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

use std::io::Write;

use bsmr_client_ctx::common::PrintOutputsFormat;
use bsmr_client_ctx::exit_result::ClientIoError;
use bsmr_core::fs::project::ProjectRoot;
use bsmr_core::fs::project_rel_path::ProjectRelativePath;

pub struct PrintOutputs<W> {
    out: W,
    root_path: ProjectRoot,
    format: PrintOutputsFormat,
    empty: bool,
}

impl<W: Write> PrintOutputs<W> {
    /// Creates an output path formatter that always resolves logical paths to real paths on disk.
    pub fn new(
        mut out: W,
        root_path: ProjectRoot,
        format: PrintOutputsFormat,
    ) -> Result<Self, ClientIoError> {
        if format == PrintOutputsFormat::Json {
            write!(out, "{{")?;
        }
        Ok(PrintOutputs {
            out,
            root_path,
            format,
            empty: true,
        })
    }

    pub fn output(&mut self, target: &str, path: Option<&str>) -> Result<(), ClientIoError> {
        let absolute_path;
        let absolute_path_lossy;
        let path = if let Some(path) = path {
            let rel = ProjectRelativePath::new(path)?;
            absolute_path = self.root_path.resolve(rel).into_path_buf();
            absolute_path_lossy = absolute_path.to_string_lossy();
            &absolute_path_lossy
        } else {
            ""
        };

        match self.format {
            PrintOutputsFormat::Plain => {
                writeln!(self.out, "{target} {path}")?;
            }
            PrintOutputsFormat::Simple => {
                writeln!(self.out, "{path}")?;
            }
            PrintOutputsFormat::Json => {
                if !self.empty {
                    write!(self.out, ",")?;
                }
                serde_json::to_writer(&mut self.out, target)?;
                write!(self.out, ":")?;
                serde_json::to_writer(&mut self.out, path)?;
                self.empty = false;
            }
        }

        Ok(())
    }

    pub fn finish(&mut self) -> Result<(), ClientIoError> {
        if self.format == PrintOutputsFormat::Json {
            writeln!(self.out, "}}")?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::str;

    use bsmr_core::fs::project::ProjectRoot;
    use bsmr_fs::paths::abs_norm_path::AbsNormPathBuf;

    use super::PrintOutputs;
    use super::PrintOutputsFormat;

    #[test]
    fn test() -> bsmr_error::Result<()> {
        let project = if cfg!(not(windows)) {
            "/home/metaguest"
        } else {
            "C:\\metaguest"
        };
        let external_out = if cfg!(not(windows)) {
            "/home/metaguest/.bsmr/checkouts/abc"
        } else {
            "C:\\metaguest\\.bsmr\\checkouts\\abc"
        };
        for (format, output_root, expected) in [
            (
                PrintOutputsFormat::Plain,
                None,
                #[cfg(not(windows))]
                "\
                fb//third-party/rust:syn /home/metaguest/bsmr-out/third-party/rust/syn.rlib\n\
                fb//third-party/rust:serde_derive \n\
                ",
                #[cfg(windows)]
                "\
                fb//third-party/rust:syn C:\\metaguest\\bsmr-out\\third-party\\rust\\syn.rlib\n\
                fb//third-party/rust:serde_derive \n\
                ",
            ),
            (
                PrintOutputsFormat::Plain,
                Some(external_out),
                #[cfg(not(windows))]
                "\
                fb//third-party/rust:syn /home/metaguest/.bsmr/checkouts/abc/third-party/rust/syn.rlib\n\
                fb//third-party/rust:serde_derive \n\
                ",
                #[cfg(windows)]
                "\
                fb//third-party/rust:syn C:\\metaguest\\.bsmr\\checkouts\\abc\\third-party\\rust\\syn.rlib\n\
                fb//third-party/rust:serde_derive \n\
                ",
            ),
            (
                PrintOutputsFormat::Simple,
                Some(external_out),
                #[cfg(not(windows))]
                "\
                /home/metaguest/.bsmr/checkouts/abc/third-party/rust/syn.rlib\n\
                \n\
                ",
                #[cfg(windows)]
                "\
                C:\\metaguest\\.bsmr\\checkouts\\abc\\third-party\\rust\\syn.rlib\n\
                \n\
                ",
            ),
            (
                PrintOutputsFormat::Json,
                Some(external_out),
                #[cfg(not(windows))]
                "\
                {\"fb//third-party/rust:syn\":\"/home/metaguest/.bsmr/checkouts/abc/third-party/rust/syn.rlib\",\"fb//third-party/rust:serde_derive\":\"\"}\n\
                ",
                #[cfg(windows)]
                "\
                {\"fb//third-party/rust:syn\":\"C:\\\\metaguest\\\\.bsmr\\\\checkouts\\\\abc\\\\third-party\\\\rust\\\\syn.rlib\",\"fb//third-party/rust:serde_derive\":\"\"}\n\
                ",
            ),
        ] {
            let mut out = Vec::new();
            let mut root_path =
                ProjectRoot::new_unchecked(AbsNormPathBuf::try_from(project.to_owned()).unwrap());
            if let Some(output_root) = output_root {
                root_path = root_path
                    .with_output_root(AbsNormPathBuf::try_from(output_root.to_owned()).unwrap());
            }
            let mut print = PrintOutputs::new(&mut out, root_path, format)?;
            print.output(
                "fb//third-party/rust:syn",
                Some("bsmr-out/third-party/rust/syn.rlib"),
            )?;
            print.output("fb//third-party/rust:serde_derive", None)?;
            print.finish()?;
            assert_eq!(str::from_utf8(&out).unwrap(), expected);
        }

        Ok(())
    }

    #[test]
    fn test_json_empty() -> bsmr_error::Result<()> {
        let mut out = Vec::new();
        let root_path = ProjectRoot::new_unchecked(
            AbsNormPathBuf::try_from(if cfg!(not(windows)) {
                "/home/metaguest".to_owned()
            } else {
                "C:\\metaguest".to_owned()
            })
            .unwrap(),
        );
        let mut print = PrintOutputs::new(&mut out, root_path, PrintOutputsFormat::Json)?;
        print.finish()?;
        assert_eq!(str::from_utf8(&out).unwrap(), "{}\n");
        Ok(())
    }
}
