//! The proxy and the addresses of the servers.

use crate::{
    accounts::{Accounts, time},
    connect::{Code, Context, Error, Result, Service},
    crypto,
    db::now,
    proto::*,
    proxy::Proxy,
    routing::{Routing, gateway, is_page, lan_ip, page_names},
    rpc::proxy_service as call,
    servers::{Servers, ports},
};
use axum::Router;
use std::sync::{Arc, OnceLock, Weak, atomic::Ordering::Relaxed};

/// The proxy, which exists after the services that it serves.
pub type Late = Arc<OnceLock<Weak<Proxy>>>;

struct Api {
    servers: Arc<Servers>,
    proxy: Late,
}

pub fn router(accounts: &Arc<Accounts>, servers: &Arc<Servers>, proxy: &Late) -> Router {
    Service::new(accounts, Api { servers: servers.clone(), proxy: proxy.clone() })
        .method(call::GetProxyRoutes, Api::routes)
        .method(call::GetProxyStatus, Api::status)
        .method(call::UpdateProxyConfig, Api::configure)
        .method(call::GetProxyListeners, Api::listeners)
        .method(call::CreateProxyListener, Api::create)
        .method(call::UpdateProxyListener, Api::update)
        .method(call::DeleteProxyListener, Api::delete)
        .method(call::GetServerRouting, Api::routing)
        .method(call::UpdateServerRouting, Api::route)
        .method(call::GetNetworkTopology, Api::topology)
        .router()
}

fn missing() -> Error {
    Error::new(Code::NotFound, "there is no such listener")
}

/// Only one listener is the usual one, and there is always one.
fn choose_default(routing: &mut Routing, wanted: Option<&str>) {
    let all = &mut routing.listeners;
    let chosen = wanted.and_then(|id| all.iter().position(|listener| listener.id == id));
    let chosen = chosen.or_else(|| all.iter().position(|listener| listener.is_default)).unwrap_or_default();
    all.iter_mut().enumerate().for_each(|(at, listener)| listener.is_default = at == chosen);
}

impl Api {
    fn proxy(&self) -> Result<Arc<Proxy>> {
        let proxy = self.proxy.get().and_then(Weak::upgrade);
        proxy.ok_or_else(|| Error::new(Code::Unavailable, "the panel is starting"))
    }

    fn all_routes(&self) -> Result<Vec<ProxyRoute>> {
        let (proxy, routing) = (self.proxy()?, self.servers.routing());
        let mut routes = Vec::new();
        for record in self.servers.list()? {
            let (config, status) = (&record.config, self.servers.status(&record.config.id));
            let count = proxy.count(&config.id);
            let state = match status {
                ServerStatus::Running | ServerStatus::Unhealthy | ServerStatus::Paused => ProxyRouteState::Online,
                ServerStatus::Provisioning | ServerStatus::Starting => ProxyRouteState::Starting,
                _ => ProxyRouteState::Offline,
            };
            let told = crate::settings::flag(&record.settings, "enableProxyProtocol");
            let route = |hostname: &str, listener: &ProxyListener| ProxyRoute {
                server_id: config.id.clone(),
                hostname: hostname.into(),
                backend_host: "127.0.0.1".into(),
                state: state as i32,
                listen_port: listener.port,
                listener_id: listener.id.clone(),
                owner_kind: NetworkOwnerKind::Server as i32,
                owner_id: config.id.clone(),
                ..Default::default()
            };
            if routing.serves(config)
                && let Some(listener) = routing.listener(&config.proxy_listener_id)
            {
                let rest = config.proxy_catch_all.then_some("");
                for name in config.proxy_hostnames.iter().map(String::as_str).chain(rest) {
                    routes.push(ProxyRoute {
                        backend_port: config.port,
                        protocol: ModuleProtocol::Minecraft as i32,
                        wakeable: crate::settings::flag(&record.settings, "enableWakeOnConnect"),
                        proxy_protocol: told,
                        preserve_hostname: crate::settings::flag(&record.settings, "proxyPreserveHostname"),
                        active_connections: count.active.load(Relaxed),
                        total_connections: count.total.load(Relaxed),
                        bytes_to_backend: count.to_server.load(Relaxed),
                        bytes_to_client: count.to_client.load(Relaxed),
                        last_protocol_version: count.protocol.load(Relaxed),
                        logins: count.logins.load(Relaxed),
                        status_pings: count.pings.load(Relaxed),
                        wakes: count.wakes.load(Relaxed),
                        ..route(name, listener)
                    });
                }
            }
            for port in config.additional_ports.iter().filter(|port| routing.config.enabled && is_page(port)) {
                let rest = port.catch_all.then_some("");
                for name in page_names(config, port).iter().map(String::as_str).chain(rest) {
                    // Web pages answer in all of them.
                    for listener in routing.listeners.iter().filter(|listener| listener.enabled) {
                        routes.push(ProxyRoute {
                            backend_port: port.host_port,
                            protocol: ModuleProtocol::Http as i32,
                            port_name: port.name.clone(),
                            ..route(name, listener)
                        });
                    }
                }
            }
        }
        Ok(routes)
    }

    async fn summary(&self) -> Result<GetProxyStatusResponse> {
        let (proxy, routing) = (self.proxy()?, self.servers.routing());
        let listeners = self.shown(&proxy, &routing);
        let open: Vec<i32> =
            listeners.iter().filter(|own| proxy.is_open(&own.id)).map(|listener| listener.port).collect();
        Ok(GetProxyStatusResponse {
            enabled: routing.config.enabled,
            hostnames: routing.config.hostnames.clone(),
            running: !open.is_empty(),
            listen_ports: open,
            listeners,
            listen_port: routing.listener("").map_or(0, |listener| listener.port),
            active_routes: self.all_routes()?.len() as i32,
            catch_all: routing.config.catch_all,
            waiting: proxy.waiting(),
            base_url: routing.config.base_url.clone(),
            effective_base_url: routing.base(),
            lan_ip: lan_ip().map(|ip| ip.to_string()).unwrap_or_default(),
            public_ip: proxy.known_public_ip(),
        })
    }

    fn shown(&self, proxy: &Proxy, routing: &Routing) -> Vec<ProxyListener> {
        let all = routing.listeners.iter().cloned();
        all.map(|listener| ProxyListener { error: proxy.failure(&listener.id), ..listener }).collect()
    }

    async fn routes(self: Arc<Self>, _: Context, _: GetProxyRoutesRequest) -> Result<GetProxyRoutesResponse> {
        Ok(GetProxyRoutesResponse { routes: self.all_routes()? })
    }

    async fn status(self: Arc<Self>, _: Context, _: GetProxyStatusRequest) -> Result<GetProxyStatusResponse> {
        self.summary().await
    }

    async fn configure(
        self: Arc<Self>,
        _: Context,
        request: UpdateProxyConfigRequest,
    ) -> Result<GetProxyStatusResponse> {
        self.proxy()?
            .change(|routing| {
                let config = &mut routing.config;
                config.enabled = request.enabled;
                config.hostnames = request.hostnames;
                config.catch_all = request.catch_all;
                if let Some(base) = request.base_url {
                    config.base_url = base;
                }
                config.updated_at = Some(time(now()));
                Ok(())
            })
            .await?;
        self.summary().await
    }

    async fn listeners(self: Arc<Self>, _: Context, _: GetProxyListenersRequest) -> Result<GetProxyListenersResponse> {
        let (proxy, routing, all) = (self.proxy()?, self.servers.routing(), self.servers.list()?);
        let routes = self.all_routes()?;
        let count = |listener: ProxyListener| {
            let own = |id: &str| routing.listener(id).is_some_and(|own| own.id == listener.id);
            let servers =
                all.iter().filter(|record| routing.serves(&record.config) && own(&record.config.proxy_listener_id));
            ProxyListenerWithCount {
                server_count: servers.count() as i32,
                workload_count: routes.iter().filter(|route| route.listener_id == listener.id).count() as i32,
                listener: Some(listener),
            }
        };
        Ok(GetProxyListenersResponse { listeners: self.shown(&proxy, &routing).into_iter().map(count).collect() })
    }

    async fn create(
        self: Arc<Self>,
        _: Context,
        request: CreateProxyListenerRequest,
    ) -> Result<CreateProxyListenerResponse> {
        let listener = self
            .proxy()?
            .change(|routing| {
                let listener = ProxyListener {
                    id: crypto::new_id(),
                    name: request.name,
                    description: request.description,
                    port: request.port,
                    enabled: request.enabled,
                    ingress_proxy_protocol: request.ingress_proxy_protocol,
                    trusted_proxies: request.trusted_proxies,
                    created_at: Some(time(now())),
                    updated_at: Some(time(now())),
                    ..Default::default()
                };
                routing.listeners.push(listener.clone());
                choose_default(routing, request.is_default.then_some(&listener.id));
                Ok(listener.id)
            })
            .await?;
        Ok(CreateProxyListenerResponse { listener: self.servers.routing().listener(&listener).cloned() })
    }

    async fn update(
        self: Arc<Self>,
        _: Context,
        request: UpdateProxyListenerRequest,
    ) -> Result<UpdateProxyListenerResponse> {
        let id = request.id.clone();
        if id.is_empty() {
            return Err(missing());
        }
        self.proxy()?
            .change(|routing| {
                let listener = routing.listeners.iter_mut().find(|own| own.id == request.id).ok_or_else(missing)?;
                listener.name = request.name;
                listener.description = request.description;
                listener.port = request.port;
                listener.enabled = request.enabled;
                listener.ingress_proxy_protocol = request.ingress_proxy_protocol;
                listener.trusted_proxies = request.trusted_proxies;
                listener.updated_at = Some(time(now()));
                choose_default(routing, request.is_default.then_some(&request.id));
                Ok(())
            })
            .await?;
        Ok(UpdateProxyListenerResponse { listener: self.servers.routing().listener(&id).cloned() })
    }

    async fn delete(
        self: Arc<Self>,
        _: Context,
        request: DeleteProxyListenerRequest,
    ) -> Result<DeleteProxyListenerResponse> {
        let used = self.servers.list()?;
        self.proxy()?
            .change(|routing| {
                let at = routing.listeners.iter().position(|own| own.id == request.id).ok_or_else(missing)?;
                let not_now = |what: String| Err(Error::new(Code::FailedPrecondition, what));
                if routing.config.enabled && routing.listeners.len() == 1 {
                    return not_now("turn the proxy off instead of deleting its last listener".into());
                }
                if let Some(record) = used.iter().find(|record| record.config.proxy_listener_id == request.id) {
                    return not_now(format!("the server {} uses it", record.config.name));
                }
                routing.listeners.remove(at);
                if !routing.listeners.is_empty() {
                    choose_default(routing, None);
                }
                Ok(())
            })
            .await?;
        Ok(DeleteProxyListenerResponse {})
    }

    async fn routing(
        self: Arc<Self>,
        _: Context,
        request: GetServerRoutingRequest,
    ) -> Result<GetServerRoutingResponse> {
        let (config, routing) = (self.servers.find(&request.server_id)?.config, self.servers.routing());
        let serves = routing.serves(&config);
        Ok(GetServerRoutingResponse {
            proxy_enabled: routing.config.enabled,
            listen_port: routing.listener(&config.proxy_listener_id).map_or(0, |listener| listener.port),
            current_route: config
                .proxy_hostnames
                .first()
                .filter(|_| serves)
                .map(|hostname| ServerRoute { hostname: hostname.clone() }),
            proxy_hostnames: config.proxy_hostnames,
            proxy_listener_id: config.proxy_listener_id,
            proxy_catch_all: config.proxy_catch_all,
        })
    }

    async fn route(
        self: Arc<Self>,
        cx: Context,
        request: UpdateServerRoutingRequest,
    ) -> Result<UpdateServerRoutingResponse> {
        let (record, ()) = self.servers.edit(&request.server_id, |record| {
            let config = &mut record.config;
            config.proxy_hostnames = request.proxy_hostnames;
            config.proxy_listener_id = request.proxy_listener_id;
            config.proxy_catch_all = request.proxy_catch_all;
            config.port = request.port.unwrap_or(config.port);
            Ok(())
        })?;
        let config = record.config;
        let (who, names) = (&cx.caller()?.user.username, config.proxy_hostnames.join(", "));
        self.servers.act(&config.id, who, ServerActionKind::RoutingUpdate, names);
        Ok(UpdateServerRoutingResponse {
            hostnames: config.proxy_hostnames,
            proxy_listener_id: config.proxy_listener_id,
        })
    }

    async fn topology(self: Arc<Self>, _: Context, _: GetNetworkTopologyRequest) -> Result<GetNetworkTopologyResponse> {
        let (proxy, routing) = (self.proxy()?, self.servers.routing());
        let mut reservations = vec![NetworkReservation {
            port: proxy.panel.into(),
            transport: NetworkTransport::Tcp as i32,
            kind: NetworkReservationKind::Exclusive as i32,
            protocol: ModuleProtocol::Http as i32,
            owner_kind: NetworkOwnerKind::Panel as i32,
            ..Default::default()
        }];
        for listener in routing.listeners.iter().filter(|listener| routing.config.enabled && listener.enabled) {
            reservations.push(NetworkReservation {
                port: listener.port,
                transport: NetworkTransport::Tcp as i32,
                kind: NetworkReservationKind::Socket as i32,
                owner_kind: NetworkOwnerKind::Listener as i32,
                owner_id: listener.id.clone(),
                detail: listener.name.clone(),
                ..Default::default()
            });
        }
        for record in self.servers.list()? {
            let config = &record.config;
            let game = !routing.serves(config);
            let more = config.additional_ports.iter().map(|port| !(routing.config.enabled && is_page(port)));
            for ((port, udp), direct) in ports(config).zip(std::iter::once(game).chain(more)) {
                if direct {
                    let transport = if udp { NetworkTransport::Udp } else { NetworkTransport::Tcp };
                    reservations.push(NetworkReservation {
                        port,
                        transport: transport as i32,
                        kind: NetworkReservationKind::Exclusive as i32,
                        owner_kind: NetworkOwnerKind::Server as i32,
                        owner_id: config.id.clone(),
                        detail: config.name.clone(),
                        ..Default::default()
                    });
                }
            }
        }
        let routes = self.all_routes()?;
        reservations.extend(routes.iter().map(|route| NetworkReservation {
            port: route.listen_port,
            transport: NetworkTransport::Tcp as i32,
            kind: NetworkReservationKind::Routed as i32,
            protocol: route.protocol,
            hostname: route.hostname.clone(),
            owner_kind: route.owner_kind,
            owner_id: route.owner_id.clone(),
            detail: route.port_name.clone(),
        }));
        let (open, closed) = proxy.glance();
        let numbers = |ports: Vec<u16>| ports.into_iter().map(Into::into).collect();
        Ok(GetNetworkTopologyResponse {
            open_ports: numbers(open),
            closed_ports: numbers(closed),
            proxy_enabled: routing.config.enabled,
            proxy_running: routing.listeners.iter().any(|listener| proxy.is_open(&listener.id)),
            panel_port: proxy.panel.into(),
            reservations,
            routes,
            public_ip: proxy.public_ip().await,
            lan_ip: lan_ip().map(|ip| ip.to_string()).unwrap_or_default(),
            gateway_ip: gateway().map(|ip| ip.to_string()).unwrap_or_default(),
        })
    }
}
