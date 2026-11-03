//! The daemon's second loopback listener.
//!
//! `localhost` is two addresses, `127.0.0.1` and `[::1]`, and browsers try
//! `[::1]` first. A daemon bound to `127.0.0.1` alone leaves `[::1]` at its own
//! port free for any local process — a sandboxed agent shell with network on
//! may listen anywhere — and a page served from there carries the console's
//! origin, `http://localhost:<port>`, which the gate and CORS trust. So each
//! serve site also listens on the other loopback address with the same router,
//! and when someone already holds it, the names that may reach them stop
//! counting as the console ([`ConsoleOrigins::mark_not_held`]).
//!
//! Called after the main bind and before the main listener serves, so no
//! request is answered under a trust the bind is about to take back.

use std::io;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};

use tokio::net::TcpListener;

use super::auth::ConsoleOrigins;

/// What happened to the second loopback address.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Companion {
    /// The main bind already covers both names, or covers neither (a LAN
    /// address), so there is nothing to add.
    NotNeeded,
    /// Listening there with the same router.
    Serving,
    /// The address does not exist on this machine (no IPv6 loopback), so
    /// nothing else can listen there either and every name stays trusted.
    NoSuchAddress,
    /// Someone else may listen there; its names are no longer the console.
    NotHeld,
}

/// The loopback address the main bind leaves to others at its port.
/// `0.0.0.0` covers `127.0.0.1` but not `[::1]`; `[::]` is dual-stack by
/// default and covers both.
pub fn companion_of(main: SocketAddr) -> Option<SocketAddr> {
    let other: IpAddr = match main.ip() {
        IpAddr::V4(v4) if v4 == Ipv4Addr::LOCALHOST || v4.is_unspecified() => {
            Ipv6Addr::LOCALHOST.into()
        }
        IpAddr::V6(v6) if v6 == Ipv6Addr::LOCALHOST => Ipv4Addr::LOCALHOST.into(),
        _ => return None,
    };
    Some(SocketAddr::new(other, main.port()))
}

/// Listen on [`companion_of`] the main listener's address and serve `router`
/// there with `ConnectInfo`, as the main serve site does (without it the auth
/// middleware sees no peer and fails closed). `what` names the surface in
/// the log.
pub async fn serve_companion(
    main: &TcpListener,
    router: axum::Router,
    origins: &ConsoleOrigins,
    what: &str,
) -> Companion {
    let Some(addr) = main.local_addr().ok().and_then(companion_of) else {
        return Companion::NotNeeded;
    };
    match TcpListener::bind(addr).await {
        Ok(listener) => {
            tracing::info!("[SenClaw] {what} also listening on {addr}");
            let origins = origins.clone();
            let what = what.to_string();
            tokio::spawn(async move {
                if let Err(e) = axum::serve(
                    listener,
                    router.into_make_service_with_connect_info::<SocketAddr>(),
                )
                .await
                {
                    tracing::error!("[SenClaw] {what} at {addr}: {e}");
                }
                // The address is free again for anyone.
                origins.mark_not_held(addr.port(), addr.ip());
            });
            Companion::Serving
        }
        Err(e) if no_such_address(&e) => {
            tracing::debug!("[SenClaw] {what}: no {addr} on this machine ({e})");
            Companion::NoSuchAddress
        }
        Err(e) => {
            origins.mark_not_held(addr.port(), addr.ip());
            if e.kind() == io::ErrorKind::AddrInUse {
                let port = addr.port();
                let held = if addr.is_ipv6() { "127.0.0.1" } else { "[::1]" };
                tracing::warn!(
                    "[SenClaw] another process is listening on {addr}, beside {what}. \
                     localhost:{port} may open that process instead of SenClaw, so pages there \
                     are no longer trusted as the console — use {held}:{port}, and find the \
                     listener with `lsof -nP -iTCP:{port} -sTCP:LISTEN`"
                );
            } else {
                // Fail closed: an address the daemon could not take may be
                // one somebody else can.
                tracing::warn!(
                    "[SenClaw] cannot listen on {addr} for {what} ({e}); pages under the names \
                     that reach it are no longer trusted as the console"
                );
            }
            Companion::NotHeld
        }
    }
}

/// The address cannot exist here: no IPv6 loopback configured
/// (`EADDRNOTAVAIL`), or no IPv6 stack at all (`EAFNOSUPPORT`, which std has
/// no kind for).
fn no_such_address(e: &io::Error) -> bool {
    if e.kind() == io::ErrorKind::AddrNotAvailable {
        return true;
    }
    #[cfg(unix)]
    let no_family = e.raw_os_error() == Some(libc::EAFNOSUPPORT);
    #[cfg(windows)]
    let no_family = e.raw_os_error() == Some(10047); // WSAEAFNOSUPPORT
    #[cfg(not(any(unix, windows)))]
    let no_family = false;
    no_family
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gateway::ui_server::auth::{http_auth_mw, restrictive_cors, ApiAuth, AuthMode};
    use axum::{middleware::from_fn_with_state, routing::get, Router};
    use std::sync::Arc;

    #[test]
    fn the_companion_is_the_loopback_address_the_main_bind_leaves_free() {
        let c = |a: &str| companion_of(a.parse().unwrap()).map(|s| s.to_string());
        assert_eq!(c("127.0.0.1:18788").as_deref(), Some("[::1]:18788"));
        assert_eq!(c("0.0.0.0:18789").as_deref(), Some("[::1]:18789"), "IPv4 wildcard misses [::1]");
        assert_eq!(c("[::1]:18788").as_deref(), Some("127.0.0.1:18788"));
        assert_eq!(c("[::]:18788"), None, "dual-stack wildcard covers both");
        assert_eq!(c("127.0.0.2:18788"), None, "not a console name");
        assert_eq!(c("192.168.1.5:18788"), None);
    }

    /// The LAN posture (`auto`, token required off loopback): only a loopback
    /// peer seen through `ConnectInfo`, with a console origin, passes without
    /// the token — so a 200 here proves both reached the router.
    fn console(origins: ConsoleOrigins) -> Router {
        let auth = Arc::new(ApiAuth {
            env_mode: AuthMode::Auto,
            env_set: false,
            bind_is_loopback: false,
            token: Some("tok".into()),
            token_path: None,
            cookie_secure: None,
            db: None,
            console_origins: origins.clone(),
        });
        Router::new()
            .route("/api/ping", get(|| async { "console" }))
            .layer(restrictive_cors(origins))
            .layer(from_fn_with_state(auth, http_auth_mw))
    }

    fn serve(listener: TcpListener, router: Router) {
        tokio::spawn(async move {
            axum::serve(listener, router.into_make_service_with_connect_info::<SocketAddr>())
                .await
                .unwrap();
        });
    }

    async fn get_status(url: &str, origin: &str) -> u16 {
        reqwest::Client::builder()
            .no_proxy()
            .build()
            .unwrap()
            .get(url)
            .header("origin", origin)
            .send()
            .await
            .unwrap()
            .status()
            .as_u16()
    }

    /// A process that took `[::1]` at the daemon's port first — before the
    /// daemon started — owns what `localhost` opens, so its pages must not be
    /// the console. `127.0.0.1` stays the console, and other ports keep their
    /// names.
    #[tokio::test]
    async fn a_squatter_on_ipv6_loopback_makes_localhost_untrusted() {
        // The squatter's port, with the daemon's 127.0.0.1 bind free beside it.
        let mut found = None;
        for _ in 0..20 {
            let Ok(squatter) = TcpListener::bind("[::1]:0").await else {
                eprintln!("no IPv6 loopback here; nothing can squat it");
                return;
            };
            let port = squatter.local_addr().unwrap().port();
            if let Ok(main) = TcpListener::bind(("127.0.0.1", port)).await {
                found = Some((squatter, main, port));
                break;
            }
        }
        let (_squatter, main, port) = found.expect("a port free on 127.0.0.1");
        let origins = ConsoleOrigins::new(&[port, 18789], &[]);
        assert!(origins.trusts(&format!("http://localhost:{port}")), "trusted until the bind says otherwise");

        let router = console(origins.clone());
        let outcome = serve_companion(&main, router.clone(), &origins, "test UI").await;
        assert_eq!(outcome, Companion::NotHeld, "the squatter holds [::1]:{port}");
        assert!(!origins.trusts(&format!("http://localhost:{port}")));
        assert!(!origins.trusts(&format!("http://[::1]:{port}")));
        assert!(origins.trusts(&format!("http://127.0.0.1:{port}")));
        assert!(origins.trusts("http://localhost:18789"), "another port keeps its names");

        // Through the real gate: a page of the squatter calling the daemon.
        serve(main, router);
        let url = format!("http://127.0.0.1:{port}/api/ping");
        assert_eq!(get_status(&url, &format!("http://localhost:{port}")).await, 401);
        assert_eq!(get_status(&url, &format!("http://[::1]:{port}")).await, 401);
        assert_eq!(get_status(&url, &format!("http://127.0.0.1:{port}")).await, 200);
    }

    /// When the daemon holds `[::1]` too, `localhost` opens the daemon: the
    /// same router answers there, behind the same gate, and the names stay
    /// trusted.
    #[tokio::test]
    async fn a_held_ipv6_loopback_serves_the_console() {
        let mut found = None;
        for _ in 0..20 {
            let main = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let port = main.local_addr().unwrap().port();
            let origins = ConsoleOrigins::new(&[port], &[]);
            let router = console(origins.clone());
            match serve_companion(&main, router.clone(), &origins, "test UI").await {
                Companion::Serving => {
                    found = Some((main, router, origins, port));
                    break;
                }
                Companion::NoSuchAddress => {
                    // Nothing can squat what does not exist.
                    assert!(origins.trusts(&format!("http://localhost:{port}")));
                    eprintln!("no IPv6 loopback here; localhost stays trusted");
                    return;
                }
                // Someone happened to hold [::1] at this port: try another.
                Companion::NotHeld => continue,
                Companion::NotNeeded => unreachable!("127.0.0.1 always has a companion"),
            }
        }
        let (main, router, origins, port) = found.expect("a port free on both loopback addresses");
        serve(main, router);

        for name in ["localhost", "[::1]", "127.0.0.1"] {
            assert!(origins.trusts(&format!("http://{name}:{port}")), "{name}");
        }
        let over_v6 = format!("http://[::1]:{port}/api/ping");
        assert_eq!(get_status(&over_v6, &format!("http://localhost:{port}")).await, 200);
        assert_eq!(get_status(&over_v6, &format!("http://[::1]:{port}")).await, 200);
        assert_eq!(get_status(&over_v6, "http://localhost:5173").await, 401, "same gate on [::1]");
        let over_v4 = format!("http://127.0.0.1:{port}/api/ping");
        assert_eq!(get_status(&over_v4, &format!("http://localhost:{port}")).await, 200);
    }
}
