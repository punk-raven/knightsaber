pub use knightsaber_llm::EnvKeys;
use secrecy::{ExposeSecret, SecretString};

/// The last characters of a key, which tell it apart. A short key would give away too much.
pub(super) fn key_end(key: &SecretString) -> String {
    const SHOWN: usize = 4;
    let key = key.expose_secret();
    let count = key.chars().count();
    if count < 4 * SHOWN {
        return String::new();
    }
    key.chars().skip(count - SHOWN).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_end_of_a_long_key_is_shown() {
        assert_eq!(key_end(&"sk-0123456789abcdef".into()), "cdef");
        assert_eq!(key_end(&"short-key".into()), "");
    }
}
