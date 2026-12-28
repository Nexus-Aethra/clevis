//! OS-backed random bytes (entropy for tokens, keys and nonces).

use std::io;

/// Fill `buf` with cryptographically secure random bytes from the OS CSPRNG.
pub fn fill(buf: &mut [u8]) -> io::Result<()> {
    getrandom::getrandom(buf).map_err(|error| io::Error::other(format!("CSPRNG failed: {error}")))
}

/// Return `bytes` random bytes encoded as lowercase hexadecimal.
pub fn token_hex(bytes: usize) -> io::Result<String> {
    let mut buf = vec![0u8; bytes];
    fill(&mut buf)?;
    Ok(hex_lower(&buf))
}

pub(crate) fn hex_lower(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push(HEX[(byte >> 4) as usize] as char);
        out.push(HEX[(byte & 0x0f) as usize] as char);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn token_hex_has_expected_length_and_alphabet() {
        let token = token_hex(32).unwrap();
        assert_eq!(token.len(), 64);
        assert!(token
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase()));
        assert_ne!(token, token_hex(32).unwrap());
    }

    #[test]
    fn fill_rejects_nothing_and_changes_output() {
        let mut first = [0u8; 16];
        let mut second = [0u8; 16];
        fill(&mut first).unwrap();
        fill(&mut second).unwrap();
        assert_ne!(first, second);
    }
}
