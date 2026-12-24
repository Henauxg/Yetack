//! The page an MCP server's sign-in opens, and the site it is on, which the app names before it
//! opens anything: the server's settings choose the page.

use url::{Host, Url};

use crate::render;

/// A sign-in page that a browser can open.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SignInPage {
    /// As the site was read from it, so that the browser goes where the app said.
    pub url: String,
    /// The host, with its port when it is not the scheme's own. A name that is not in plain
    /// letters is in its `xn--` form, since it may look like another one.
    pub site: String,
    /// Others on the network can read what the user types there.
    pub in_the_clear: bool,
}

impl SignInPage {
    /// `None` for an address that is no web page's.
    pub fn of(address: &str) -> Option<Self> {
        if !render::is_web_url(address) {
            return None;
        }
        let url = Url::parse(address).ok()?;
        let host = url.host()?;
        let on_this_device = match &host {
            Host::Domain(name) => *name == "localhost",
            Host::Ipv4(ip) => ip.is_loopback(),
            Host::Ipv6(ip) => ip.is_loopback(),
        };
        let site = match url.port() {
            Some(port) => format!("{host}:{port}"),
            None => host.to_string(),
        };
        Some(Self {
            site,
            in_the_clear: url.scheme() == "http" && !on_this_device,
            url: url.into(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn site(address: &str) -> Option<String> {
        SignInPage::of(address).map(|page| page.site)
    }

    #[test]
    fn the_site_is_the_one_the_browser_goes_to() {
        let sites = [
            "https://login.example.com/authorize?client=a",
            "https://login.example.com:8443/authorize",
            "https://login.example.com@evil.example/authorize",
            "https://evil.example\\@login.example.com/authorize",
            "https://LOGIN.example.com:443/",
            "http://[::1]:9000/authorize",
        ]
        .map(|address| site(address).unwrap_or_default());

        assert_eq!(
            sites,
            [
                "login.example.com",
                "login.example.com:8443",
                "evil.example",
                "evil.example",
                "login.example.com",
                "[::1]:9000",
            ]
        );
    }

    /// The first letter is a Cyrillic one.
    #[test]
    fn a_name_that_looks_like_another_shows_its_plain_form() {
        let site = site("https://\u{430}pple.example/authorize").unwrap();

        assert!(site.starts_with("xn--"), "{site}");
    }

    #[test]
    fn an_address_that_is_no_web_page_is_refused() {
        for address in [
            "file:///C:/Windows/System32/calc.exe",
            "C:\\Windows\\System32\\calc.exe",
            "javascript:alert(1)",
            "ms-settings:privacy",
            "https://login.example.com:99999/",
            "https://",
            "",
        ] {
            assert_eq!(SignInPage::of(address), None, "{address}");
        }
    }

    #[test]
    fn only_a_page_across_the_network_can_be_in_the_clear() {
        let in_the_clear = [
            "http://login.example.com/",
            "https://login.example.com/",
            "http://localhost:9000/",
            "http://127.0.0.1:9000/",
        ]
        .map(|address| SignInPage::of(address).unwrap().in_the_clear);

        assert_eq!(in_the_clear, [true, false, false, false]);
    }

    #[test]
    fn the_address_keeps_its_query() {
        let address = "https://wiki.example/authorize?scope=a%20b&state=s%2F1";

        assert_eq!(SignInPage::of(address).unwrap().url, address);
    }
}
