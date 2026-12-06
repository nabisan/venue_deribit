use std::fmt::{self, Write as _};

use aws_lc_rs::hmac;

#[derive(Clone)]
pub struct Secret(String);

impl Secret {
    pub fn new(s: impl Into<String>) -> Secret {
        Secret(s.into())
    }

    // Signs "<ts_ms>\n<nonce>\n" with empty data: lowercase hex HMAC-SHA256.
    pub fn sign(&self, ts_ms: i64, nonce: &str) -> String {
        let key = hmac::Key::new(hmac::HMAC_SHA256, self.0.as_bytes());
        let mut msg = String::new();
        write!(msg, "{ts_ms}\n{nonce}\n").expect("String write");
        let tag = hmac::sign(&key, msg.as_bytes());
        let mut hex = String::with_capacity(64);
        for b in tag.as_ref() {
            write!(hex, "{b:02x}").expect("String write");
        }
        hex
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Secret(<secret>)")
    }
}
