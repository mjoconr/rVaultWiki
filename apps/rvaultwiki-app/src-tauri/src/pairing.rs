//! Rendering of the iPhone-pairing QR code (see `rvaultwiki_core::pairing`).
//!
//! The SVG is generated locally by the `qrcode` crate — no network, no
//! JavaScript QR library — and handed to the UI as a `data:` URI so it is shown
//! through an `<img>` (never injected as HTML).

use base64::Engine;
use qrcode::render::svg;
use qrcode::{EcLevel, QrCode};

/// Black-on-white SVG QR code of `text`, with a quiet zone, as a `data:` URI.
pub fn qr_svg_data_uri(text: &str) -> Result<String, String> {
    let code = QrCode::with_error_correction_level(text.as_bytes(), EcLevel::M)
        .map_err(|_| "The setup code is too long to show as a QR code.".to_string())?;
    let svg = code
        .render()
        .min_dimensions(280, 280)
        .quiet_zone(true)
        .dark_color(svg::Color("#000000"))
        .light_color(svg::Color("#ffffff"))
        .build();
    Ok(format!(
        "data:image/svg+xml;base64,{}",
        base64::engine::general_purpose::STANDARD.encode(svg)
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use rvaultwiki_core::pairing::PairingPayload;

    fn decode(uri: &str) -> String {
        let b64 = uri.strip_prefix("data:image/svg+xml;base64,").unwrap();
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(b64)
            .unwrap();
        String::from_utf8(bytes).unwrap()
    }

    #[test]
    fn renders_a_self_contained_svg() {
        let p = PairingPayload::new(
            "https://sync.example.com",
            "3f2b6c1e-0000-4000-8000-000000000000",
            "Notes",
            "tok_0123456789abcdef",
        )
        .unwrap();
        let svg = decode(&qr_svg_data_uri(&p.to_uri()).unwrap());
        assert!(svg.contains("<svg"));
        assert!(svg.contains("#ffffff") && svg.contains("#000000"));
        // fully local: no external references, scripts or event handlers
        for bad in ["http://", "https://", "<script", "onload", "xlink:href"] {
            let body = svg
                .split("xmlns=\"http://www.w3.org/2000/svg\"")
                .collect::<String>();
            assert!(!body.contains(bad), "{bad}");
        }
        // the code is data-only: the secret text itself isn't readable in the SVG
        assert!(!svg.contains("tok_0123"));
    }

    #[test]
    fn largest_valid_payload_still_fits() {
        let p = PairingPayload::new(
            &format!("https://{}.example.com", "a".repeat(60)),
            &"v".repeat(128),
            &"n".repeat(100),
            &"t".repeat(256),
        )
        .unwrap();
        assert!(qr_svg_data_uri(&p.to_uri()).is_ok());
    }

    #[test]
    fn oversized_text_is_a_friendly_error() {
        assert!(qr_svg_data_uri(&"x".repeat(5000)).is_err());
    }
}
