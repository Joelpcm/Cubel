//! Which server answers at each address that the proxy serves.

use crate::{
    connect::{Code, Error, Result},
    db,
    proto::{ModuleProtocol, NetworkPort, ProxyConfig, ProxyListener, Server},
    servers::{Record, ports},
};
use rusqlite::{Transaction, params};
use std::net::{IpAddr, Ipv4Addr, UdpSocket};

const CONFIG: &str = "proxy";

/// What the proxy was told to do.
#[derive(Clone, Debug, Default)]
pub struct Routing {
    pub config: ProxyConfig,
    pub listeners: Vec<ProxyListener>,
}

fn wrong(what: impl Into<String>) -> Error {
    Error::new(Code::InvalidArgument, what)
}

fn taken(what: impl Into<String>) -> Error {
    Error::new(Code::AlreadyExists, what)
}

/// A name as it is compared: without the case, the port or the final dot.
pub fn tidy(host: &str) -> String {
    let host = host.trim();
    let host = match host.rsplit_once(':') {
        Some((name, port)) if !name.contains(':') && port.chars().all(|c| c.is_ascii_digit()) => name,
        _ => host,
    };
    host.trim_end_matches('.').to_ascii_lowercase()
}

/// Check the names that somebody wrote.
pub fn names(written: &[String]) -> Result<Vec<String>> {
    let mut all = Vec::new();
    for name in written.iter().map(|name| tidy(name)).filter(|name| !name.is_empty()) {
        let label = |label: &str| {
            (1..=63).contains(&label.len())
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label.chars().all(|c| c.is_ascii_alphanumeric() || "-_".contains(c))
        };
        if name.len() > 253 || !name.split('.').all(label) {
            return Err(wrong(format!("{name} is not the name of a domain, such as survival.example.com")));
        }
        if !all.contains(&name) {
            all.push(name);
        }
    }
    Ok(all)
}

/// Whether a port of a server is a web page that the proxy serves by its name.
pub fn is_page(port: &NetworkPort) -> bool {
    port.proxy_enabled && port.protocol == ModuleProtocol::Http as i32
}

/// The names of a web page of a server.
pub fn page_names<'a>(server: &'a Server, port: &'a NetworkPort) -> &'a [String] {
    if port.hostnames.is_empty() { &server.proxy_hostnames } else { &port.hostnames }
}

impl Routing {
    pub fn load(tx: &Transaction) -> Result<Self> {
        let config = db::setting(tx, CONFIG)?;
        let config = config.map(|raw| serde_json::from_str(&raw)).transpose().map_err(Error::internal)?;
        let rows: Vec<String> = tx
            .prepare("SELECT data FROM listeners ORDER BY rowid")?
            .query_map([], |row| row.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        let listeners = rows.iter().map(|raw| serde_json::from_str(raw)).collect::<serde_json::Result<_>>();
        Ok(Self { config: config.unwrap_or_default(), listeners: listeners.map_err(Error::internal)? })
    }

    pub fn save(&self, tx: &Transaction) -> Result<()> {
        db::set_setting(tx, CONFIG, &serde_json::to_string(&self.config).map_err(Error::internal)?)?;
        tx.execute("DELETE FROM listeners", [])?;
        for listener in &self.listeners {
            let data = serde_json::to_string(listener).map_err(Error::internal)?;
            tx.execute("INSERT INTO listeners VALUES (?1, ?2)", params![listener.id, data])?;
        }
        Ok(())
    }

    /// The listener of a server: the one it chose, or the usual one.
    pub fn listener(&self, id: &str) -> Option<&ProxyListener> {
        match id {
            "" => self.listeners.iter().find(|listener| listener.is_default),
            id => self.listeners.iter().find(|listener| listener.id == id),
        }
    }

    /// Whether players reach a server through the proxy, and not by its port.
    pub fn serves(&self, server: &Server) -> bool {
        self.config.enabled && (!server.proxy_hostnames.is_empty() || server.proxy_catch_all)
    }

    /// Check what a server asks of the proxy, against the rest.
    pub fn check(&self, server: &mut Server, others: &[Record]) -> Result<()> {
        server.proxy_hostnames = names(&server.proxy_hostnames)?;
        for port in &mut server.additional_ports {
            port.hostnames = names(&port.hostnames)?;
            if port.proxy_enabled && port.protocol != ModuleProtocol::Http as i32 {
                return Err(wrong("the proxy only serves by name the additional ports of web pages (HTTP)"));
            }
        }
        if !server.proxy_listener_id.is_empty() && self.listener(&server.proxy_listener_id).is_none() {
            return Err(wrong("there is no such listener"));
        }
        for (port, udp) in ports(server) {
            let mut open = self.listeners.iter().filter(|listener| self.config.enabled && listener.enabled);
            if let Some(listener) = open.find(|listener| listener.port == port && !udp) {
                return Err(taken(format!("the port {port} belongs to the listener {} of the proxy", listener.name)));
            }
        }
        let place = |server: &Server| self.listener(&server.proxy_listener_id).map(|listener| listener.id.clone());
        let own = place(server);
        for other in others.iter().map(|other| &other.config).filter(|other| other.id != server.id) {
            if own == place(other) {
                if let Some(name) = server.proxy_hostnames.iter().find(|name| other.proxy_hostnames.contains(name)) {
                    return Err(taken(format!("{name} belongs to the server {}", other.name)));
                }
                if server.proxy_catch_all && other.proxy_catch_all {
                    return Err(taken(format!("the unknown addresses already go to the server {}", other.name)));
                }
            }
        }
        let mut pages: Vec<(&str, &str)> = self.config.hostnames.iter().map(|name| (name.as_str(), "panel")).collect();
        let servers = others.iter().map(|other| &other.config).filter(|other| other.id != server.id).chain([&*server]);
        for server in servers {
            for port in server.additional_ports.iter().filter(|port| is_page(port)) {
                for name in page_names(server, port) {
                    if let Some((_, owner)) = pages.iter().find(|(other, _)| other == name) {
                        return Err(taken(format!("{name} is already the address of another web page, of {owner}")));
                    }
                    pages.push((name, &server.name));
                }
            }
        }
        Ok(())
    }

    /// The domain that new addresses hang from.
    pub fn base(&self) -> String {
        if !self.config.base_url.is_empty() {
            return self.config.base_url.clone();
        }
        // A public service of names that only gives back the address in them.
        lan_ip().map_or_else(String::new, |ip| format!("{}.sslip.io", ip.to_string().replace('.', "-")))
    }
}

/// The address of this machine in its network.
pub fn lan_ip() -> Option<Ipv4Addr> {
    // Connecting without sending anything only asks which way it would go.
    let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).ok()?;
    socket.connect((Ipv4Addr::new(192, 0, 2, 1), 9)).ok()?;
    match socket.local_addr().ok()?.ip() {
        IpAddr::V4(ip) if !ip.is_unspecified() => Some(ip),
        _ => None,
    }
}

/// The address of the router.
pub fn gateway() -> Option<Ipv4Addr> {
    let table = std::fs::read_to_string("/proc/net/route").ok()?;
    let gateway = table.lines().skip(1).find_map(|line| {
        let mut columns = line.split_whitespace().skip(1);
        (columns.next()? == "00000000").then(|| columns.next().map(str::to_owned))?
    })?;
    u32::from_str_radix(&gateway, 16).ok().map(|raw| Ipv4Addr::from(raw.swap_bytes()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::Settings;

    fn server(id: &str, names: &[&str]) -> Server {
        let proxy_hostnames = names.iter().map(|name| name.to_string()).collect();
        Server { id: id.into(), name: id.into(), port: 26000, proxy_hostnames, ..Default::default() }
    }

    #[test]
    fn names_are_the_same_however_they_are_written() {
        let written = ["Play.Example.com.".to_owned(), " play.example.com:25565 ".to_owned(), String::new()];
        assert_eq!(names(&written).unwrap(), ["play.example.com"]);
        for bad in ["a b.com", "https://a.com", "-a.com", "a..b", "ñ.com"] {
            assert!(names(&[bad.to_owned()]).is_err(), "{bad}");
        }
    }

    #[test]
    fn an_address_belongs_to_only_one() {
        let listener = |id: &str, port, is_default| ProxyListener {
            id: id.into(),
            port,
            is_default,
            enabled: true,
            ..Default::default()
        };
        let config = ProxyConfig { enabled: true, hostnames: vec!["panel.lan".into()], ..Default::default() };
        let routing = Routing { config, listeners: vec![listener("one", 25565, true), listener("two", 25570, false)] };
        let other = Record {
            config: Server { proxy_catch_all: true, ..server("a", &["a.lan"]) },
            settings: Settings::new(),
            installed: None,
            pack: None,
        };
        let check = |mut new: Server| routing.check(&mut new, std::slice::from_ref(&other));
        assert!(check(server("b", &["A.lan"])).is_err());
        assert!(check(Server { proxy_listener_id: "one".into(), ..server("b", &["a.lan"]) }).is_err());
        assert!(check(Server { proxy_listener_id: "two".into(), ..server("b", &["a.lan"]) }).is_ok());
        assert!(check(Server { proxy_listener_id: "three".into(), ..server("b", &[]) }).is_err());
        assert!(check(Server { proxy_catch_all: true, ..server("b", &[]) }).is_err());
        assert!(check(Server { port: 25570, ..server("b", &[]) }).is_err());
        let page = |names: &[&str], protocol: ModuleProtocol| NetworkPort {
            host_port: 8100,
            protocol: protocol as i32,
            proxy_enabled: true,
            hostnames: names.iter().map(|name| name.to_string()).collect(),
            ..Default::default()
        };
        let with = |page| Server { additional_ports: vec![page], ..server("b", &["b.lan"]) };
        assert!(check(with(page(&[], ModuleProtocol::Http))).is_ok(), "a game and a page share their name");
        assert!(check(with(page(&["panel.lan"], ModuleProtocol::Http))).is_err());
        assert!(check(with(page(&[], ModuleProtocol::Tcp))).is_err());
    }
}
