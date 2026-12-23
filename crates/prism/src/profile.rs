//! Connection profile (everything except the secret).

use std::path::PathBuf;

/// How the secret a client is given proves who it is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Scheme {
    /// The secret is `username`'s password, sent as HTTP Basic.
    #[default]
    Basic,
    /// The secret is a service account's API key, sent in `X-ntnx-api-key`. `username` is not
    /// sent: it is the service account's name, which is what the session is called on screen
    /// and what the account is looked up by when its roles are read.
    ApiKey,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Profile {
    pub host: String,
    pub port: u16,
    pub username: String,
    pub verify_tls: bool,
    pub ca_bundle: Option<PathBuf>,
    /// Plain HTTP, for the mock server in tests only.
    pub plain_http: bool,
    pub scheme: Scheme,
}

impl Profile {
    pub fn base_url(&self) -> String {
        let scheme = if self.plain_http { "http" } else { "https" };
        format!("{scheme}://{}:{}", self.host, self.port)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base_url_uses_https_by_default() {
        let p = Profile {
            host: "pc.lab".into(),
            port: 9440,
            username: "admin".into(),
            verify_tls: true,
            ca_bundle: None,
            plain_http: false,
            scheme: Scheme::Basic,
        };
        assert_eq!(p.base_url(), "https://pc.lab:9440");
        let p = Profile {
            plain_http: true,
            ..p
        };
        assert_eq!(p.base_url(), "http://pc.lab:9440");
    }
}
