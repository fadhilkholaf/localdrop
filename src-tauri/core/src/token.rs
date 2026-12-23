use std::fmt;

use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use subtle::ConstantTimeEq;

/// 256 bits, comfortably above the 128-bit minimum.
const TOKEN_BYTES: usize = 32;
const FILE_ID_BYTES: usize = 16;

fn random_id<const N: usize>() -> String {
    let mut bytes = [0u8; N];
    // Without OS randomness there is no safe way to continue.
    getrandom::fill(&mut bytes).expect("the operating system could not provide random data");
    URL_SAFE_NO_PAD.encode(bytes)
}

pub fn random_file_id() -> String {
    random_id::<FILE_ID_BYTES>()
}

/// Secret that authorizes a phone for one sharing session.
///
/// `Debug` is redacted and there is no `Display`, so it cannot be logged by accident.
pub struct SessionToken(String);

impl SessionToken {
    pub fn generate() -> Self {
        Self(random_id::<TOKEN_BYTES>())
    }

    /// Compares in constant time with respect to the token's contents.
    pub fn matches(&self, candidate: &str) -> bool {
        self.0.as_bytes().ct_eq(candidate.as_bytes()).into()
    }

    /// Only for building the URL that is shown to the user.
    pub(crate) fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for SessionToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("SessionToken(<redacted>)")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn has_at_least_128_bits_and_is_unique() {
        let a = SessionToken::generate();
        let b = SessionToken::generate();
        assert!(URL_SAFE_NO_PAD.decode(a.expose()).unwrap().len() * 8 >= 128);
        assert_ne!(a.expose(), b.expose());
    }

    #[test]
    fn matches_only_the_exact_token() {
        let token = SessionToken::generate();
        let value = token.expose().to_owned();
        assert!(token.matches(&value));
        assert!(!token.matches(""));
        assert!(!token.matches(&value[..value.len() - 1]));
        assert!(!token.matches(&format!("{value}A")));
        assert!(!token.matches(SessionToken::generate().expose()));
    }

    #[test]
    fn debug_output_hides_the_token() {
        let token = SessionToken::generate();
        assert!(!format!("{token:?}").contains(token.expose()));
    }
}
