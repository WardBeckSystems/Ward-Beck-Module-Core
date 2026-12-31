// Copyright (c) 2016 Tony Kuzub, contributor and maintainer (i@like.audio). Licensed under the Apache License, Version 2.0 (http://www.apache.org/licenses/LICENSE-2.0). Ward-Beck Systems is a trademark (Ward-Beck.com - Ward-Beck.ca).
//! Which names are those of a password, a token or another secret.
//!
//! Why here: the command journal and the log (host), the console file (apps/setup) and the support zip
//! (apps/diagnostics) each leave the secrets out. With one list, a new word covers all of them.

/// A name that holds one of these is secret.
const SECRET_PARTS: [&str; 13] = ["password", "passwd", "passphrase", "secret", "token", "community", "credential", "authorization", "apikey", "privatekey", "streamkey", "accesskey", "psk"];

/// Tells if a field name or a variable name names a secret. A plain "key" does not: the racks keep a side chain source
/// under that name. Why: the fields and the texts use one rule.
pub fn is_secret_name(name: &str) -> bool {
    let plain: String = name.chars().filter(char::is_ascii_alphanumeric).collect::<String>().to_ascii_lowercase();
    plain == "pass" || plain == "pwd" || SECRET_PARTS.iter().any(|part| plain.contains(part))
}

#[cfg(test)]
mod tests {
    use super::is_secret_name;

    /// Checks the secret names, and that ordinary names are not secret.
    #[test]
    fn names() {
        for name in ["password", "obs_password", "passphrase", "token", "WBS_API_TOKEN", "community", "stream_key", "api-key", "Authorization", "credentials"] {
            assert!(is_secret_name(name), "{name}");
        }
        for name in ["key", "keys", "key_db", "user", "bypass", "high_pass", "host"] {
            assert!(!is_secret_name(name), "{name}");
        }
    }
}
