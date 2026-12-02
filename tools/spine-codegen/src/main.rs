//! Generates `eebus-spine-model` from the EEBUS SPINE XSDs.
//!
//! ```sh
//! cargo run -p spine-codegen -- doc/XSDs crates/eebus-spine-model/src/generated
//! ```
//!
//! Previously generated files in the output directory are replaced; other files there
//! are left alone. The output is formatted with `rustfmt` when it is available.

mod emit;
mod schema;

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, bail};

fn main() -> Result<()> {
    let mut args = std::env::args_os().skip(1);
    let (Some(xsd_dir), Some(out_dir), None) = (args.next(), args.next(), args.next()) else {
        bail!("usage: spine-codegen <xsd-dir> <out-dir>");
    };
    let (xsd_dir, out_dir) = (PathBuf::from(xsd_dir), PathBuf::from(out_dir));

    let schema = schema::Schema::load(&xsd_dir)?;
    let modules = emit::generate(&schema)?;

    fs::create_dir_all(&out_dir).with_context(|| format!("creating {}", out_dir.display()))?;
    remove_generated_files(&out_dir)?;
    let mut written = Vec::new();
    for module in &modules {
        let path = out_dir.join(format!("{}.rs", module.name));
        fs::write(&path, &module.code).with_context(|| format!("writing {}", path.display()))?;
        written.push(path);
    }

    match Command::new("rustfmt")
        .args(["--edition", "2024"])
        .args(&written)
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
        modules.len(),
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
