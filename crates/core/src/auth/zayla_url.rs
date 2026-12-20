//! `ZAYLA_URL`: the address the browser opens Zayla at. Behind a reverse
//! proxy the request's own scheme and host are the local hop, so everything
//! bound to the address (passkeys, and connected apps' OAuth issuer) comes
//! from here, never from the request.

use url::Url;

/// The address Zayla is opened at: an origin, with no path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ZaylaUrl {
    /// The origin, with no trailing slash, such as `https://zayla.example.com:8443`.
    pub origin: String,
    /// Its host, without a port: the passkeys' Relying Party ID.
    pub host: String,
}

impl ZaylaUrl {
    /// The address `raw` names, or None when it is unset or blank. An address
    /// Zayla can't be served at is refused, in words that name `ZAYLA_URL`:
    /// not http(s), or more than an origin (a path, query, fragment or credentials).
    pub fn parse(raw: Option<&str>) -> Result<Option<ZaylaUrl>, String> {
        let Some(raw) = raw.map(str::trim).filter(|r| !r.is_empty()) else {
            return Ok(None);
        };
        let refuse = |why: &str| {
            format!("ZAYLA_URL={raw} {why}; give an origin like https://zayla.example.com")
        };
        let url = Url::parse(raw).map_err(|_| refuse("isn't an address"))?;
        if url.scheme() != "https" && url.scheme() != "http" {
            return Err(refuse("isn't http or https"));
        }
        if !url.username().is_empty() || url.password().is_some() {
            return Err(refuse("carries credentials"));
        }
        if url.path() != "/" || url.query().is_some() || url.fragment().is_some() {
            return Err(refuse(
                "has more than an origin; Zayla is served at the root of its address",
            ));
        }
        let host = url
            .host_str()
            .ok_or_else(|| refuse("isn't an address"))?
            .to_owned();
        Ok(Some(ZaylaUrl {
            origin: url.origin().ascii_serialization(),
            host,
        }))
    }

    /// The address in the environment's `ZAYLA_URL`.
    pub fn from_env() -> Result<Option<ZaylaUrl>, String> {
        Self::parse(std::env::var("ZAYLA_URL").ok().as_deref())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_origin_keeps_its_port_and_loses_its_trailing_slash() {
        let url = ZaylaUrl::parse(Some(" https://zayla.example.com:8443/ ")).unwrap();
        assert_eq!(
            url,
            Some(ZaylaUrl {
                origin: "https://zayla.example.com:8443".into(),
                host: "zayla.example.com".into(),
            })
        );
        assert_eq!(ZaylaUrl::parse(Some("")).unwrap(), None);
        assert_eq!(ZaylaUrl::parse(None).unwrap(), None);
    }

    #[test]
    fn an_address_zayla_cant_be_served_at_is_refused_naming_zayla_url() {
        for raw in [
            "zayla.example.com",
            "ftp://zayla.example.com",
            "https://zayla.example.com/zayla",
            "https://zayla.example.com/?a=1",
            "https://me:secret@zayla.example.com",
        ] {
            let refused = ZaylaUrl::parse(Some(raw)).unwrap_err();
            assert!(
                refused.starts_with(&format!("ZAYLA_URL={raw} ")),
                "{refused}"
            );
        }
    }
}
