//! Generates `eebus-spine-model` from the EEBUS SPINE XSDs.
//!
//! ```sh
//! cargo run -p spine-codegen -- doc/XSDs crates/eebus-spine-model/src/generated
//! ```
//!
//! One module per XSD file is written to the output directory, and the root module
//! that declares them next to it (`generated.rs` for `generated/`). Previously
//! generated files are replaced; other files are left alone. The output is formatted
//! with `rustfmt` when it is available.
#![forbid(unsafe_code)]

extern crate alloc;

mod emit;
mod schema;

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context as _, Result, bail};

#[expect(
    clippy::print_stderr,
    reason = "a command-line tool reports to the terminal"
)]
fn main() -> Result<()> {
    let mut args = std::env::args_os().skip(1);
    let (Some(xsd_dir), Some(out_dir), None) = (args.next(), args.next(), args.next()) else {
        bail!("usage: spine-codegen <xsd-dir> <out-dir>");
    };
    let (xsd_dir, out_dir) = (PathBuf::from(xsd_dir), PathBuf::from(out_dir));

    let schema = schema::Schema::load(&xsd_dir)?;
    let generated = emit::generate(&schema)?;

    fs::create_dir_all(&out_dir).with_context(|| format!("creating {}", out_dir.display()))?;
    remove_generated_files(&out_dir)?;
    let root = out_dir.with_extension("rs");
    let mut files = vec![(root, &generated.root)];
    files.extend(
        generated
            .modules
            .iter()
            .map(|module| (out_dir.join(format!("{}.rs", module.name)), &module.code)),
    );
    for (path, code) in &files {
        fs::write(path, code).with_context(|| format!("writing {}", path.display()))?;
    }

    match Command::new("rustfmt")
        .args(["--edition", "2024"])
        .args(files.iter().map(|(path, _)| path))
        .status()
    {
        Ok(status) if status.success() => {}
        Ok(status) => eprintln!("warning: rustfmt exited with {status}"),
        Err(error) => eprintln!("warning: could not run rustfmt: {error}"),
    }

    eprintln!(
        "SPINE {}: {} simple types, {} complex types, {} modules written to {}",
        schema.version,
        schema.simple_types.len(),
        schema.complex_types.len(),
        generated.modules.len(),
        out_dir.display()
    );
    Ok(())
}

/// Deletes `*.rs` files that carry the generated-file marker, so that modules which
/// no longer exist do not linger. Hand-written files are never touched.
fn remove_generated_files(dir: &Path) -> Result<()> {
    for entry in fs::read_dir(dir)? {
        let path = entry?.path();
        if path.extension().is_some_and(|ext| ext == "rs")
            && fs::read_to_string(&path)?.starts_with(emit::GENERATED_MARKER)
        {
            fs::remove_file(&path).with_context(|| format!("removing {}", path.display()))?;
        }
    }
    Ok(())
}
