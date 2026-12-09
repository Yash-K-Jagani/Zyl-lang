//! Literal decoding. The lexer only classifies a literal and validates its
//! spelling; the parser and constant evaluator use these to get a value.

/// The numeric value of an ASCII digit, in any base up to 36.
pub fn digit_value(byte: u8) -> Option<u32> {
    match byte {
        b'0'..=b'9' => Some((byte - b'0') as u32),
        b'a'..=b'z' => Some((byte - b'a') as u32 + 10),
        b'A'..=b'Z' => Some((byte - b'A') as u32 + 10),
        _ => None,
    }
}

pub fn is_hex_digit(byte: u8) -> bool {
    byte.is_ascii_hexdigit()
}

/// The character an escape's payload denotes. `\u{...}` is handled separately
/// because it has variable width.
pub fn simple_escape(byte: u8) -> Option<char> {
    Some(match byte {
        b'n' => '\n',
        b'r' => '\r',
        b't' => '\t',
        b'0' => '\0',
        b'\\' => '\\',
        b'\'' => '\'',
        b'"' => '"',
        b'$' => '$',
        _ => return None,
    })
}

/// Decode an integer literal, including its prefix and `_` separators.
pub fn parse_int(text: &str) -> Option<u128> {
    let (digits, base) = if let Some(rest) = text.strip_prefix("0x").or(text.strip_prefix("0X")) {
        (rest, 16)
    } else if let Some(rest) = text.strip_prefix("0b").or(text.strip_prefix("0B")) {
        (rest, 2)
    } else if let Some(rest) = text.strip_prefix("0o").or(text.strip_prefix("0O")) {
        (rest, 8)
    } else {
        (text, 10)
    };

    let mut value: u128 = 0;
    let mut any = false;
    let mut previous_underscore = false;
    for byte in digits.bytes() {
        if byte == b'_' {
            if !any || previous_underscore {
                return None;
            }
            previous_underscore = true;
            continue;
        }
        let digit = digit_value(byte)?;
        if digit >= base {
            return None;
        }
        value = value
            .checked_mul(base as u128)?
            .checked_add(digit as u128)?;
        any = true;
        previous_underscore = false;
    }
    if !any || previous_underscore {
        return None;
    }
    Some(value)
}

/// Decode a float literal, including `_` separators.
pub fn parse_float(text: &str) -> Option<f64> {
    if text.contains('_') {
        let cleaned: String = text.chars().filter(|&c| c != '_').collect();
        cleaned.parse().ok()
    } else {
        text.parse().ok()
    }
}

/// Decode the body of a character literal, which must denote exactly one
/// Unicode scalar value.
pub fn char_value(body: &str) -> Option<char> {
    let mut chars = body.chars();
    let first = chars.next()?;
    if first == '\\' {
        let rest = chars.as_str();
        if let Some(hex) = rest.strip_prefix("u{") {
            let hex = hex.strip_suffix('}')?;
            if hex.is_empty() || hex.len() > 6 || !hex.bytes().all(is_hex_digit) {
                return None;
            }
            return char::from_u32(u32::from_str_radix(hex, 16).ok()?);
        }
        let mut payload = rest.bytes();
        let byte = payload.next()?;
        if payload.next().is_some() {
            return None;
        }
        simple_escape(byte)
    } else {
        if chars.next().is_some() {
            return None;
        }
        Some(first)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn integers_decode_in_every_base() {
        assert_eq!(parse_int("42"), Some(42));
        assert_eq!(parse_int("1_000_000"), Some(1_000_000));
        assert_eq!(parse_int("0xFF"), Some(255));
        assert_eq!(parse_int("0b1010"), Some(10));
        assert_eq!(parse_int("0o777"), Some(511));
        assert_eq!(parse_int("0x_dead"), None);
        assert_eq!(parse_int("1_"), None);
        assert_eq!(parse_int("1__0"), None);
        assert_eq!(parse_int("0b102"), None);
        assert_eq!(parse_int(""), None);
    }

    #[test]
    fn floats_decode() {
        assert_eq!(parse_float("3.5"), Some(3.5));
        assert_eq!(parse_float("1_000.5_0"), Some(1000.5));
        assert_eq!(parse_float("1e10"), Some(1e10));
        assert_eq!(parse_float("not"), None);
    }

    #[test]
    fn characters_decode() {
        assert_eq!(char_value("a"), Some('a'));
        assert_eq!(char_value("λ"), Some('λ'));
        assert_eq!(char_value(r"\n"), Some('\n'));
        assert_eq!(char_value(r"\u{1F600}"), Some('😀'));
        assert_eq!(char_value(""), None);
        assert_eq!(char_value("ab"), None);
        assert_eq!(char_value(r"\u{110000}"), None);
    }
}
