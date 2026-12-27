//! Lowercase hexadecimal text of bytes: the one spelling digests, keys, signatures and
//! audiences share. Reading is lowercase only, so a value that was written here reads back
//! and nothing else does.

use std::fmt;

/// `bytes` as lowercase hex, two digits each.
#[must_use]
pub fn encode(bytes: &[u8]) -> String {
    let mut text = String::with_capacity(bytes.len() * 2);
    write(bytes, &mut text).expect("writing to a String cannot fail");
    text
}

/// Write `bytes` as lowercase hex, two digits each, into `out`.
///
/// # Errors
/// Fails only when `out` does.
pub fn write(bytes: &[u8], out: &mut impl fmt::Write) -> fmt::Result {
    bytes.iter().try_for_each(|byte| write!(out, "{byte:02x}"))
}

/// The `N` bytes `value` spells, or `None` unless it is exactly `2 * N` lowercase hex digits.
#[must_use]
pub fn decode<const N: usize>(value: &str) -> Option<[u8; N]> {
    if !is_lower_hex(value, N * 2) {
        return None;
    }
    let mut bytes = [0; N];
    for (byte, pair) in bytes.iter_mut().zip(value.as_bytes().chunks(2)) {
        *byte = u8::from_str_radix(std::str::from_utf8(pair).ok()?, 16).ok()?;
    }
    Some(bytes)
}

#[must_use]
pub fn is_lower_hex(value: &str, len: usize) -> bool {
    value.len() == len
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

#[cfg(test)]
mod tests {

    #[test]
    fn decode_reads_lowercase_of_exactly_the_length() {
        assert_eq!(super::decode::<2>("00ff"), Some([0x00, 0xff]));
        for refused in ["00FF", "00fF", "00f", "00ff0", "", "00fg", "0x00", "00 f"] {
            assert_eq!(super::decode::<2>(refused), None, "{refused:?}");
        }
        assert_eq!(super::decode::<0>(""), Some([]));
        assert_eq!(super::decode::<0>("00"), None);
    }
}
