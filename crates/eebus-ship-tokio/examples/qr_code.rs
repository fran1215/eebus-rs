//! Shows the SHIP QR code of a node in the terminal, e.g. to scan it with a phone, and
//! writes it as an SVG to print, at the size SHIP TS 12.6 requires.
//!
//! ```sh
//! # The QR code of the node kept in <state-dir>, the same node `pairing listen` runs:
//! cargo run -p eebus-ship-tokio --example qr_code -- <state-dir> [<file.svg>]
//! # Any SHIP QR code text, e.g. from another device:
//! cargo run -p eebus-ship-tokio --example qr_code -- --text '<QR code text>' [<file.svg>]
//! ```
#![expect(clippy::print_stdout, reason = "the example reports to the terminal")]

#[path = "support/state.rs"]
mod state;
#[path = "support/terminal.rs"]
mod terminal;

use core::error::Error;
use core::fmt::Write as _;
use std::fs;
use std::path::Path;

use eebus_ship::pairing::{Curve, QrCode};

const USAGE: &str = "usage: qr_code <state-dir> [<file.svg>]\n       \
    qr_code --text '<QR code text>' [<file.svg>]";

/// Smallest module size in mm (SHIP TS 12.6): 4 pixels at 300 dpi.
const MODULE_MM: f64 = 0.33;

fn main() -> Result<(), Box<dyn Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (text, svg) = match args.as_slice() {
        [flag, text, rest @ ..] if flag == "--text" => (text.clone(), rest.first()),
        [dir, rest @ ..] if !dir.starts_with('-') => (node_qr_code(Path::new(dir))?, rest.first()),
        _ => return Err(USAGE.into()),
    };
    // Only valid SHIP QR codes are shown.
    let parsed: QrCode = text.parse()?;
    println!("SKI:         {}", parsed.ski.to_user_string());
    if let Some(ship_id) = &parsed.ship_id {
        println!("SHIP ID:     {ship_id}");
    }
    for (curve, fingerprint) in &parsed.fingerprints {
        println!("Fingerprint: {fingerprint} ({})", curve.as_str());
    }
    if let Some(secret) = &parsed.secret {
        println!("Secret:      {}", secret.to_hex());
    }
    println!(
        "Pairing:     {}",
        if parsed.pairing_target().is_some() {
            "possible (SHIP ID, fingerprint and secret present)"
        } else {
            "not possible (SHIP ID, fingerprint or secret missing)"
        }
    );
    println!("Text:        {text}");

    let code = terminal::encode(&text)?;
    println!();
    print!("{}", terminal::draw(&code));
    println!(
        "QR code Model 2, version {}, error correction {:?}, {} x {} modules",
        code.version().value(),
        code.error_correction_level(),
        code.size(),
        code.size()
    );
    if let Some(path) = svg {
        fs::write(path, svg_of(&code))?;
        let side = f64::from(code.size() + 2 * terminal::QUIET_ZONE) * MODULE_MM;
        println!("wrote {path}: {side:.1} mm wide with the quiet zone");
    }
    Ok(())
}

/// The QR code text of the node kept in `dir`, as devA of the SHIP Pairing Service.
fn node_qr_code(dir: &Path) -> Result<String, Box<dyn Error>> {
    let identity = state::identity(dir)?;
    let code = QrCode {
        ship_id: Some(state::ship_id(&identity)),
        fingerprints: vec![(Curve::Secp256r1, identity.fingerprint())],
        secret: Some(state::secret(dir)?),
        ..QrCode::new(identity.ski())
    };
    Ok(code.encode()?)
}

/// The code as SVG, with modules of 0.33 mm and a quiet zone of 4 modules.
fn svg_of(code: &qrcodegen::QrCode) -> String {
    let quiet = terminal::QUIET_ZONE;
    let modules = code.size() + 2 * quiet;
    let side = f64::from(modules) * MODULE_MM;
    let mut svg = format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="{side:.2}mm" height="{side:.2}mm" viewBox="0 0 {modules} {modules}" shape-rendering="crispEdges"><rect width="{modules}" height="{modules}" fill="#fff"/><path fill="#000" d=""##
    );
    for y in 0..code.size() {
        for x in 0..code.size() {
            if code.get_module(x, y) {
                // Writing to a String cannot fail.
                let _ = write!(svg, "M{},{}h1v1h-1z", x + quiet, y + quiet);
            }
        }
    }
    svg.push_str("\"/></svg>\n");
    svg
}
