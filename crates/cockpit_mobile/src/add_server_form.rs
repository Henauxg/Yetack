//! The "Add a server" form, and the server it names.

use std::net::Ipv6Addr;

use cockpit_protocol::PROGRAM;

use crate::server::{DEFAULT_PORT, Server};

/// The form as the user left it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AddServerForm {
    /// `user@host`.
    pub address: String,
    pub name: String,
    pub port: String,
    /// The absolute path of `yetack` on the server.
    pub path: String,
    pub error: Option<FormError>,
}

impl Default for AddServerForm {
    fn default() -> Self {
        Self {
            address: String::new(),
            name: String::new(),
            port: DEFAULT_PORT.to_string(),
            path: String::new(),
            error: None,
        }
    }
}

/// The field an error is about.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FormField {
    Address,
    Name,
    Port,
    Path,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum FormError {
    #[error("Name the user and the host, such as ops@lark.example.org.")]
    Address,
    #[error("The port is a number from 1 to 65535.")]
    Port,
    #[error("Give the absolute path of {PROGRAM} on the server.")]
    Path,
    #[error("Another server has this name.")]
    NameTaken,
    #[error("{0}")]
    NotSaved(String),
}

impl FormError {
    /// `None` when the server's fields are fine.
    pub fn field(&self) -> Option<FormField> {
        match self {
            Self::Address => Some(FormField::Address),
            Self::Port => Some(FormField::Port),
            Self::Path => Some(FormField::Path),
            Self::NameTaken => Some(FormField::Name),
            Self::NotSaved(_) => None,
        }
    }
}

impl AddServerForm {
    /// The server the form names, once it holds what the app needs to reach it. An empty name
    /// takes the host's. `others` are the servers the app has.
    pub fn check<'server>(
        &self,
        mut others: impl Iterator<Item = &'server Server>,
    ) -> Result<Server, FormError> {
        let (user, host) = self
            .address
            .trim()
            .rsplit_once('@')
            .ok_or(FormError::Address)?;
        // OpenSSH's own client writes an IPv6 address in brackets beside a port.
        let host = host
            .strip_prefix('[')
            .and_then(|host| host.strip_suffix(']'))
            .unwrap_or(host);
        let breaks = |text: &str| {
            let refused = |character: char| character.is_whitespace() || character.is_control();
            text.is_empty() || text.contains(refused)
        };
        // A bracket or another at sign is a typing mistake, which no host or user holds.
        // A colon is IPv6's alone: "lark:2222" names a port in the wrong field.
        let ipv6 = host.contains(':');
        if breaks(user)
            || breaks(host)
            || host.contains(['[', ']', '/'])
            || user.contains('@')
            || (ipv6 && host.parse::<Ipv6Addr>().is_err())
        {
            return Err(FormError::Address);
        }
        let port: u16 = match self.port.trim().parse() {
            Ok(port @ 1..) => port,
            Ok(0) | Err(_) => return Err(FormError::Port),
        };
        let remote_command = self.path.trim();
        if !remote_command.starts_with('/') || remote_command.contains(char::is_control) {
            return Err(FormError::Path);
        }
        let name = match self.name.trim() {
            "" => host,
            name => name,
        };
        // The preferences name a machine by it.
        if others.any(|other| other.name == name) {
            return Err(FormError::NameTaken);
        }
        Ok(Server {
            name: name.to_owned(),
            host: host.to_owned(),
            port,
            user: user.to_owned(),
            remote_command: remote_command.to_owned(),
            confirmed: None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn form(address: &str) -> AddServerForm {
        AddServerForm {
            address: address.to_owned(),
            path: "/opt/yetack/bin/yetack".to_owned(),
            ..AddServerForm::default()
        }
    }

    fn check(form: &AddServerForm) -> Result<Server, FormError> {
        form.check(std::iter::empty())
    }

    #[test]
    fn a_server_takes_its_hosts_name_and_the_usual_port() {
        let server = check(&form(" ops@lark.example.org ")).unwrap();

        assert_eq!(
            server,
            Server {
                name: "lark.example.org".to_owned(),
                host: "lark.example.org".to_owned(),
                port: 22,
                user: "ops".to_owned(),
                remote_command: "/opt/yetack/bin/yetack".to_owned(),
                confirmed: None,
            }
        );
    }

    #[test]
    fn a_name_and_a_port_are_the_users() {
        let mut named = form("ops@192.0.2.7");
        named.name = " lark ".to_owned();
        named.port = " 2222 ".to_owned();

        let server = check(&named).unwrap();

        assert_eq!((server.name.as_str(), server.port), ("lark", 2222));
    }

    #[test]
    fn an_ipv6_address_loses_its_brackets() {
        for address in ["ops@[2001:db8::7]", "ops@2001:db8::7"] {
            assert_eq!(check(&form(address)).unwrap().host, "2001:db8::7");
        }
    }

    #[test]
    fn an_address_without_a_user_or_a_host_is_refused() {
        for address in [
            "",
            "lark",
            "@lark",
            "ops@",
            "ops@ lark",
            "o ps@lark",
            "a@b@c",
            "ops@[]",
            "ops@[lark",
            "ops@lark/home",
            "ops@la\u{7}rk",
            "ops@lark:2222",
            "ops@[lark]:2222",
        ] {
            assert_eq!(check(&form(address)), Err(FormError::Address), "{address}");
        }
    }

    #[test]
    fn a_port_out_of_range_is_refused() {
        for port in ["", "0", "65536", "-1", "22a"] {
            let mut bad = form("ops@lark");
            bad.port = port.to_owned();

            assert_eq!(check(&bad), Err(FormError::Port), "{port}");
        }
    }

    #[test]
    fn a_path_must_be_absolute() {
        for path in ["", "yetack", "~/bin/yetack", "/opt/\nyetack"] {
            let mut bad = form("ops@lark");
            bad.path = path.to_owned();

            assert_eq!(check(&bad), Err(FormError::Path), "{path}");
        }
    }

    #[test]
    fn two_servers_never_share_a_name() {
        let first = check(&form("ops@lark")).unwrap();

        let second = form("root@lark").check([&first].into_iter());

        assert_eq!(second, Err(FormError::NameTaken));
    }
}
