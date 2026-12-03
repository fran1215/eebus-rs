//! SHIP QR codes as images: a node's code scans back to what it was made from, and the
//! examples of SHIP TS 12.6 come out at the sizes the specification shows.
#![expect(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "test helpers panic to fail the test"
)]

#[path = "../examples/support/terminal.rs"]
mod terminal;

use eebus_ship::pairing::{Curve, PairingSecret, QrCode};
use eebus_ship_tokio::Identity;
use qrcodegen::QrCodeEcc;

/// Pixels per module of the test images.
const SCALE: usize = 4;
/// Light modules around the code (SHIP TS 12.6: at least 4).
const QUIET_ZONE: usize = 4;

fn encode(text: &str) -> qrcodegen::QrCode {
    qrcodegen::QrCode::encode_text(text, QrCodeEcc::Low).unwrap()
}

/// Draws the code as a greyscale image and reads it back, as a scanner would.
fn scan(code: &qrcodegen::QrCode) -> String {
    let size = usize::try_from(code.size()).unwrap();
    let modules: Vec<Vec<bool>> = (0..size)
        .map(|y| {
            (0..size)
                .map(|x| code.get_module(i32::try_from(x).unwrap(), i32::try_from(y).unwrap()))
                .collect()
        })
        .collect();
    scan_modules(&modules, QUIET_ZONE)
}

/// Reads back a grid of modules (`true` is dark) surrounded by `quiet` light modules.
fn scan_modules(modules: &[Vec<bool>], quiet: usize) -> String {
    let pixels = (modules.len() + 2 * quiet) * SCALE;
    let dark = |x: usize, y: usize| {
        let (x, y) = (
            (x / SCALE).checked_sub(quiet),
            (y / SCALE).checked_sub(quiet),
        );
        x.zip(y)
            .and_then(|(x, y)| modules.get(y)?.get(x).copied())
            .unwrap_or(false)
    };
    let mut image = rqrr::PreparedImage::prepare_from_greyscale(pixels, pixels, |x, y| {
        if dark(x, y) { 0 } else { 255 }
    });
    let grids = image.detect_grids();
    assert_eq!(grids.len(), 1, "one QR code in the image");
    let (_, content) = grids.first().unwrap().decode().expect("the code decodes");
    content
}

#[test]
fn a_node_qr_code_scans_back() {
    let identity = Identity::generate("qr test").unwrap();
    let secret = PairingSecret::from_bytes([0x5A; 16]);
    let qr = QrCode {
        ship_id: Some("EEBUSRS-TEST-1".to_owned()),
        brand: Some("EXAMPLEBRAND".to_owned()),
        fingerprints: vec![(Curve::Secp256r1, identity.fingerprint())],
        secret: Some(secret.clone()),
        ..QrCode::new(identity.ski())
    };
    let text = qr.encode().unwrap();

    let scanned = scan(&encode(&text));
    assert_eq!(scanned, text);
    let target = scanned
        .parse::<QrCode>()
        .unwrap()
        .pairing_target()
        .expect("SHIP ID, fingerprint and secret are in the code");
    assert_eq!(target.ship_id, "EEBUSRS-TEST-1");
    assert_eq!(target.fingerprint, identity.fingerprint());
    assert_eq!(target.secret, secret);
    assert_eq!(target.ski, Some(identity.ski()));
}

#[test]
fn the_terminal_drawing_scans_back() {
    let text = "SHIP;SKI:A805 56A2 43F5 7CA1 7B0D 577A 59B7 11B7 9EB4 856C;ID:i:1_u:TEST;ENDSHIP;";
    let drawing = terminal::draw(&terminal::encode(text).unwrap());
    // Every character cell is an upper half block: foreground 30 (black) or 97 (white)
    // for the upper module, background 40 (black) or 107 (white) for the lower one.
    let mut modules: Vec<Vec<bool>> = Vec::new();
    for line in drawing.lines() {
        let (mut upper, mut lower) = (Vec::new(), Vec::new());
        for cell in line
            .split("\x1b[")
            .filter(|cell| cell.ends_with('\u{2580}'))
        {
            let colours = cell.trim_end_matches('\u{2580}').trim_end_matches('m');
            let (foreground, background) = colours.split_once(';').unwrap();
            upper.push(foreground == "30");
            lower.push(background == "40");
        }
        modules.push(upper);
        modules.push(lower);
    }
    // The drawing already holds its quiet zone.
    assert_eq!(scan_modules(&modules, 0), text);
}

#[test]
fn ship_examples_have_the_specified_sizes() {
    // SHIP TS 12.6, figure 6: SKI and PIN in 33 x 33 modules.
    let ski_and_pin =
        "SHIP;SKI:5555 AAAA FFFF 1111 CCCC 3333 EEEE DDDD 9999 2222;PIN:5555 AAAA FF;";
    let code = encode(ski_and_pin);
    assert_eq!(code.size(), 33);
    assert_eq!(scan(&code), ski_and_pin);

    // Figure 7: all values. The specification shows 47 x 47 modules, which needs
    // mixed encoding modes; a single byte segment, as here, takes 49 x 49.
    let all = "SHIP;SKI:5555 AAAA FFFF 1111 CCCC 3333 EEEE DDDD 9999 2222;\
        PIN:5555 AAAA FF;ID:EXAMPLEBRAND-EEB01M3EU-001122334455;\
        BRAND:EXAMPLEBRAND;TYPE:DISHWASHER;MODEL:EEB01M3EU;";
    let code = encode(all);
    assert!(code.size() <= 49, "{} modules", code.size());
    assert_eq!(scan(&code), all);

    // Both are valid SHIP QR codes.
    for text in [ski_and_pin, all] {
        let qr: QrCode = text.parse().unwrap();
        assert_eq!(qr.pin, Some("5555AAAAFF".parse().unwrap()));
    }
}

#[test]
fn the_annex_a_pairing_code_scans_back() {
    // SHIP Pairing Service TS 1.0.0, Annex A.1: the QR code of devA.
    let annex = "SHIP;SKI:A805 56A2 43F5 7CA1 7B0D 577A 59B7 11B7 9EB4 856C;\
        ID:i:983327_u:C8277H008F-3;BRAND:EXAMPLEBRAND;TYPE:EMS;MODEL:EEB01devA814;\
        SERIAL:C8277H008F-3;CAT:2;\
        FPH256:C74B7855D3479415F62CC01E5F6D9A93EBC676057D85417ADA16FD1384338943;\
        SPSEC:7A37DCF81BDB50F8E92CFA4160CCB3DE;ENDSHIP;";
    let scanned = scan(&encode(annex));
    let target = scanned.parse::<QrCode>().unwrap().pairing_target().unwrap();
    assert_eq!(target.ship_id, "i:983327_u:C8277H008F-3");
    assert_eq!(target.secret.to_hex(), "7A37DCF81BDB50F8E92CFA4160CCB3DE");
}
