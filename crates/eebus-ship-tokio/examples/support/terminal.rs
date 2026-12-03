//! Draws QR codes in a terminal.

use core::fmt::Write as _;

use qrcodegen::{QrCode, QrCodeEcc};

/// Light modules around the code; SHIP TS 12.6 asks for at least 4.
pub(crate) const QUIET_ZONE: i32 = 4;

/// The QR code of `text`: Model 2 with at least the "low" error correction level, as
/// SHIP TS 12.6 recommends (a higher level is used when it fits the same size).
pub(crate) fn encode(text: &str) -> Result<QrCode, qrcodegen::DataTooLong> {
    QrCode::encode_text(text, QrCodeEcc::Low)
}

/// The code drawn with half blocks, two modules per character cell, in black on white
/// whatever the terminal's colours, so phones can scan it from the screen.
pub(crate) fn draw(code: &QrCode) -> String {
    let dark = |x: i32, y: i32| code.get_module(x, y);
    let mut drawing = String::new();
    let end = code.size() + QUIET_ZONE;
    for y in (-QUIET_ZONE..end).step_by(2) {
        for x in -QUIET_ZONE..end {
            // The upper half block takes the foreground colour, the lower half the
            // background colour.
            let foreground = if dark(x, y) { 30 } else { 97 };
            let background = if dark(x, y + 1) { 40 } else { 107 };
            // Writing to a String cannot fail.
            let _ = write!(drawing, "\x1b[{foreground};{background}m\u{2580}");
        }
        drawing.push_str("\x1b[0m\n");
    }
    drawing
}
