//! UTF-7 (RFC 2152), decoding only: how Office editors write a file name
//! into an HTTP header (`X-WOPI-SuggestedTarget`, `X-WOPI-RequestedName`).

use base64::Engine;
use base64::alphabet;
use base64::engine::DecodePaddingMode;
use base64::engine::general_purpose::{GeneralPurpose, GeneralPurposeConfig};

/// RFC 2152 base64 has no padding, and the unused bits of the last
/// character are zero by rule but not by everyone's practice.
const MODIFIED_BASE64: GeneralPurpose = GeneralPurpose::new(
    &alphabet::STANDARD,
    GeneralPurposeConfig::new()
        .with_decode_allow_trailing_bits(true)
        .with_decode_padding_mode(DecodePaddingMode::RequireNone),
);

/// `None` when it is not UTF-7.
pub fn decode(input: &str) -> Option<String> {
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some((plain, shifted)) = rest.split_once('+') {
        out.push_str(ascii(plain)?);
        let end = shifted
            .find(|c: char| !(c.is_ascii_alphanumeric() || c == '+' || c == '/'))
            .unwrap_or(shifted.len());
        let (encoded, after) = shifted.split_at(end);
        if encoded.is_empty() {
            // `+-` is a plus sign; `+` before anything else is an error.
            rest = after.strip_prefix('-')?;
            out.push('+');
            continue;
        }
        out.push_str(&utf16(encoded)?);
        // The minus that ends a run is not part of the text.
        rest = after.strip_prefix('-').unwrap_or(after);
    }
    out.push_str(ascii(rest)?);
    Some(out)
}

fn ascii(text: &str) -> Option<&str> {
    text.is_ascii().then_some(text)
}

fn utf16(encoded: &str) -> Option<String> {
    let bytes = MODIFIED_BASE64.decode(encoded).ok()?;
    // Up to six bits of filler may show as a spare zero byte.
    let (pairs, filler) = bytes.as_chunks::<2>();
    if !matches!(filler, [] | [0]) {
        return None;
    }
    let units: Vec<u16> = pairs.iter().copied().map(u16::from_be_bytes).collect();
    String::from_utf16(&units).ok()
}

#[cfg(test)]
mod tests {
    use super::decode;

    /// The examples of RFC 2152 and names as editors send them.
    #[test]
    fn reads_names() {
        for (encoded, plain) in [
            ("report.docx", "report.docx"),
            ("A+ImIDkQ.", "A≢Α."),
            ("Hi Mom -+Jjo--!", "Hi Mom -☺-!"),
            ("+ZeVnLIqe-", "日本語"),
            ("1 +- 1 +AD0- 2", "1 + 1 = 2"),
            ("R+AOk-sum+AOk-.odt", "Résumé.odt"),
            ("+2D3cBA-.odt", "🐄.odt"),
            ("", ""),
        ] {
            assert_eq!(decode(encoded).as_deref(), Some(plain), "{encoded}");
        }
    }

    #[test]
    fn refuses_what_is_not_utf7() {
        for bad in ["a+", "a+ b", "+2D0-", "é", "+A-"] {
            assert_eq!(decode(bad), None, "{bad}");
        }
    }
}
