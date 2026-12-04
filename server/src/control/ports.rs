//! Save-time admission checks for the ports this app is about to listen on.

use tokio::net::TcpListener;

use crate::{anthropic::ClaudeSettings, codex::CodexSettings, store::Store, Error, Result};

/// Refuses a Codex settings save whose port could not be listened on.
///
/// The Codex gateway binds its port without a fallback, and a port taken by our
/// own service/proxy/Claude listener (or by another program) used to surface as
/// "saved, not listening" with a raw io error nobody could act on. `own_listener`
/// is the port the running gateway already holds — that one is ours, not an occupier.
pub(super) async fn ensure_codex_port_usable(
    store: &Store,
    settings: &CodexSettings,
    own_listener: Option<u16>,
) -> Result<()> {
    let port = settings.port;
    if port == 0 {
        return Err(Error::Config("Codex port must be non-zero".into()));
    }
    for (owned, description) in app_ports_for_codex(store).await? {
        if owned == port {
            return Err(Error::Config(format!(
                "Codex gateway port {port} is already used by BYOK as the {description}; choose a different port for the gateway"
            )));
        }
    }
    if own_listener == Some(port) {
        return Ok(());
    }
    if !settings.enabled {
        return Ok(());
    }
    if let Some(error) = bind_conflict(port).await {
        return Err(Error::Config(match error.kind() {
            std::io::ErrorKind::AddrInUse => format!(
                "Codex gateway port {port} is already in use by another program on this machine; \
                 close it or choose a different port for the gateway"
            ),
            _ => format!(
                "Codex gateway port {port} cannot be listened on by this app: {error}; \
                 choose a different port for the gateway"
            ),
        }));
    }
    Ok(())
}

/// The Claude gateway binds one loopback port with the same no-fallback rule as
/// Codex: a port held by another program, or by this app's own listeners, would
/// otherwise surface as "saved, not listening" after the settings were written.
/// `own_listener` is the port the running gateway already holds.
pub(super) async fn ensure_claude_port_usable(
    store: &Store,
    settings: &ClaudeSettings,
    own_listener: Option<u16>,
) -> Result<()> {
    let port = settings.port;
    if port == 0 {
        return Err(Error::Config("Claude port must be non-zero".into()));
    }
    for (owned, description) in app_ports_for_claude(store).await? {
        if owned == port {
            return Err(Error::Config(format!(
                "Claude gateway port {port} is already used by BYOK as the {description}; choose a different port for the gateway"
            )));
        }
    }
    if own_listener == Some(port) {
        return Ok(());
    }
    if !settings.enabled {
        return Ok(());
    }
    if let Some(error) = bind_conflict(port).await {
        return Err(Error::Config(match error.kind() {
            std::io::ErrorKind::AddrInUse => format!(
                "Claude gateway port {port} is already in use by another program on this machine; \
                 close it or choose a different port for the gateway"
            ),
            _ => format!(
                "Claude gateway port {port} cannot be listened on by this app: {error}; \
                 choose a different port for the gateway"
            ),
        }));
    }
    Ok(())
}

/// Listeners owned by the other integrations. A settings read that fails only
/// costs this check one comparison; its own page reports the real problem.
async fn app_ports_for_claude(store: &Store) -> Result<Vec<(u16, &'static str)>> {
    let ports = store.port_settings().await?;
    let mut own = Vec::new();
    for (port, description) in [
        (ports.service_port, "management service port"),
        (ports.proxy_port, "Cursor proxy port"),
    ] {
        if port != 0 {
            own.push((port, description));
        }
    }
    match store.codex_settings().await {
        Ok(codex) if codex.port != 0 => {
            own.push((codex.port, "Codex gateway port"));
        }
        Ok(_) => {}
        Err(error) => tracing::warn!(
            %error,
            "Codex settings could not be read; the Claude port check skips its port"
        ),
    }
    Ok(own)
}
/// The other listeners this app owns; the Codex port itself is deliberately not
/// in the list (saving the same port again must stay a no-op, not a conflict).
async fn app_ports_for_codex(store: &Store) -> Result<Vec<(u16, &'static str)>> {
    let ports = store.port_settings().await?;
    let mut own = Vec::new();
    for (port, description) in [
        (ports.service_port, "management service port"),
        (ports.proxy_port, "Cursor proxy port"),
    ] {
        if port != 0 {
            own.push((port, description));
        }
    }
    match store.claude_settings().await {
        Ok(claude) if claude.port != 0 => {
            own.push((claude.port, "Claude gateway port"));
        }
        Ok(_) => {}
        Err(error) => tracing::warn!(
            %error,
            "Claude settings could not be read; the Codex port check skips its port"
        ),
    }
    Ok(own)
}

/// Whether something on this machine already holds the loopback port. Binding is
/// the probe: the gateway listens on `127.0.0.1`, so a program that only holds
/// another interface does not block it. The probe listener is dropped before this
/// function returns, so the check leaves no socket of its own behind.
async fn bind_conflict(port: u16) -> Option<std::io::Error> {
    match TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, port)).await {
        Ok(listener) => {
            drop(listener);
            None
        }
        Err(error) => Some(error),
    }
}

#[cfg(test)]
mod tests {
    use std::net::{Ipv4Addr, TcpListener as StdTcpListener};

    use super::*;
    use crate::{anthropic::ClaudeSettings, codex::CodexSettings, store::Store};

    /// A temp store with an isolated database file.
    async fn temp_store() -> (tempfile::TempDir, Store) {
        let directory = tempfile::tempdir().unwrap();
        let url = format!("sqlite://{}", directory.path().join("test.db").display());
        let store = Store::connect(&url).await.unwrap();
        (directory, store)
    }

    /// A loopback port held for as long as the value lives, standing in for
    /// another program on this machine.
    struct OccupiedPort {
        _listener: StdTcpListener,
        port: u16,
    }

    impl OccupiedPort {
        fn new() -> Self {
            let listener = StdTcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
            let port = listener.local_addr().unwrap().port();
            Self {
                _listener: listener,
                port,
            }
        }

        fn port(&self) -> u16 {
            self.port
        }
    }

    fn free_port() -> u16 {
        let listener = StdTcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        drop(listener);
        port
    }

    /// Codex 的端口准入：被本应用自己的监听器占着时要指名道姓，而不是让保存成功、
    /// 监听失败、重启也不管用。
    #[tokio::test]
    async fn a_codex_port_held_by_our_own_listeners_is_refused_by_name() {
        let (_directory, store) = temp_store().await;
        store.set_service_port(42_001).await.unwrap();
        store.set_proxy_port(42_002).await.unwrap();
        store
            .set_claude_settings(ClaudeSettings {
                port: 42_003,
                ..ClaudeSettings::default()
            })
            .await
            .unwrap();

        for (port, expected) in [
            (42_001, "management service port"),
            (42_002, "Cursor proxy port"),
            (42_003, "Claude gateway port"),
        ] {
            let error = ensure_codex_port_usable(
                &store,
                &CodexSettings {
                    port,
                    ..CodexSettings::default()
                },
                None,
            )
            .await
            .unwrap_err()
            .to_string();
            assert!(
                error.contains(expected) && error.contains(&port.to_string()),
                "port {port} should name {expected}: {error}"
            );
        }
    }

    /// 同一个端口再存一次不算冲突（那是我们自己的监听器），空闲端口可以直接保存。
    #[tokio::test]
    async fn the_codex_gateways_own_port_and_a_free_port_are_accepted() {
        let (_directory, store) = temp_store().await;
        ensure_codex_port_usable(
            &store,
            &CodexSettings {
                port: 42_010,
                ..CodexSettings::default()
            },
            Some(42_010),
        )
        .await
        .unwrap();

        let port = free_port();
        ensure_codex_port_usable(
            &store,
            &CodexSettings {
                port,
                ..CodexSettings::default()
            },
            None,
        )
        .await
        .unwrap();
        tokio::net::TcpListener::bind((Ipv4Addr::LOCALHOST, port))
            .await
            .unwrap();
    }

    /// 别的程序占着、或者开关没打开（不监听）时的两种结果。
    #[tokio::test]
    async fn a_codex_port_held_by_another_program_is_refused_unless_the_gateway_is_disabled() {
        let (_directory, store) = temp_store().await;
        let occupied = OccupiedPort::new();
        let error = ensure_codex_port_usable(
            &store,
            &CodexSettings {
                enabled: true,
                port: occupied.port(),
                ..CodexSettings::default()
            },
            None,
        )
        .await
        .unwrap_err()
        .to_string();
        assert!(
            error.contains("another program") && error.contains(&occupied.port().to_string()),
            "{error}"
        );

        ensure_codex_port_usable(
            &store,
            &CodexSettings {
                enabled: false,
                port: occupied.port(),
                ..CodexSettings::default()
            },
            None,
        )
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn a_zero_codex_port_is_refused() {
        let (_directory, store) = temp_store().await;
        let error = ensure_codex_port_usable(
            &store,
            &CodexSettings {
                port: 0,
                ..CodexSettings::default()
            },
            None,
        )
        .await
        .unwrap_err()
        .to_string();
        assert!(error.contains("Codex port must be non-zero"), "{error}");
    }

    /// Claude 页面的端口准入与 Codex 同规则：本应用自己的监听器按名字拒绝，
    /// 网关自己已持有的端口与空闲端口可以再存。
    #[tokio::test]
    async fn claude_ports_are_checked_against_our_own_listeners_and_the_gateway_itself() {
        let (_directory, store) = temp_store().await;
        store.set_service_port(43_001).await.unwrap();
        let error = ensure_claude_port_usable(
            &store,
            &ClaudeSettings {
                enabled: true,
                port: 43_001,
                ..ClaudeSettings::default()
            },
            None,
        )
        .await
        .unwrap_err()
        .to_string();
        assert!(
            error.contains("management service port") && error.contains("43001"),
            "{error}"
        );

        ensure_claude_port_usable(
            &store,
            &ClaudeSettings {
                enabled: true,
                port: 43_002,
                ..ClaudeSettings::default()
            },
            Some(43_002),
        )
        .await
        .unwrap();

        let port = free_port();
        ensure_claude_port_usable(
            &store,
            &ClaudeSettings {
                enabled: true,
                port,
                ..ClaudeSettings::default()
            },
            None,
        )
        .await
        .unwrap();

        let error = ensure_claude_port_usable(
            &store,
            &ClaudeSettings {
                enabled: true,
                port: 0,
                ..ClaudeSettings::default()
            },
            None,
        )
        .await
        .unwrap_err()
        .to_string();
        assert!(error.contains("Claude port must be non-zero"), "{error}");
    }
}
