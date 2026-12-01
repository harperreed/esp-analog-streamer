// ABOUTME: Bytes as lowercase hexadecimal text and back, for the records the device stores as NVS strings.
// ABOUTME: Decoding takes either letter case and refuses anything that is not whole pairs of digits.

/// Two lowercase hexadecimal digits for each byte.
pub fn encode(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// `None` unless `text` is pairs of hexadecimal digits and nothing else.
pub fn decode(text: &str) -> Option<Vec<u8>> {
    let pairs = text.as_bytes().chunks_exact(2);
    if !pairs.remainder().is_empty() {
        return None;
    }
    pairs
        .map(|pair| Some(value(pair[0])? << 4 | value(pair[1])?))
        .collect()
}

fn value(digit: u8) -> Option<u8> {
    char::from(digit).to_digit(16).map(|value| value as u8)
}
