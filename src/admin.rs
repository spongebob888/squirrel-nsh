//! Standalone remote control-plane client for ShadowQUIC & SunnyQUIC servers (`UserManager`).
//! Does not require starting the local proxy engine.

use std::{path::Path, sync::Arc, time::Duration};

use shadowquic::{
    Inbound, Outbound,
    config::{AuthUser, Config, DnsCfg, OutboundCfg},
    dns::{DnsService, ResolverManager},
    msgs::squic::SQExtError,
    shadowquic::outbound::ShadowQuicClient,
    squic::inbound::UserManager,
    sunnyquic::outbound::SunnyQuicClient,
    utils::socket_opt::UdpSocketFactory,
};
use tokio::task::JoinSet;

use crate::{models::RemoteUserStatRow, profiles::prepare_runtime_config};

#[derive(Debug, Clone)]
pub enum AdminResponse {
    Users(Vec<String>),
    Stats(Vec<RemoteUserStatRow>),
    Mutated(String),
}

pub async fn run_admin_operation(
    yaml: &str,
    private_root: &Path,
    outbound_tag: &str,
    operation: &str,
    username: &str,
    password: &str,
) -> Result<AdminResponse, String> {
    validate_inputs(operation, username, password)?;
    let (cfg, _) = prepare_runtime_config(yaml, private_root)?;
    tokio::time::timeout(
        Duration::from_secs(18),
        execute_remote(cfg, outbound_tag, operation, username, password),
    )
    .await
    .map_err(|_| "Remote admin request timed out after 18s".to_owned())?
}

fn validate_inputs(operation: &str, username: &str, password: &str) -> Result<(), String> {
    if !matches!(
        operation,
        "list-users" | "add-user" | "remove-user" | "kill-conn" | "get-stats" | "clear-stats"
    ) {
        return Err(format!("Unsupported admin operation: {operation}"));
    }
    if matches!(operation, "add-user" | "remove-user" | "kill-conn") && username.trim().is_empty() {
        return Err("Enter a target username for this operation".to_owned());
    }
    if username.len() > 4096 || username.chars().any(char::is_control) {
        return Err("Username must be a single line of at most 4096 bytes".to_owned());
    }
    if operation == "add-user" && (password.is_empty() || password.len() > 4096) {
        return Err("Enter a password (1–4096 bytes) for add-user".to_owned());
    }
    Ok(())
}

async fn execute_remote(
    mut cfg: Config,
    tag: &str,
    operation: &str,
    username: &str,
    password: &str,
) -> Result<AdminResponse, String> {
    let outbound = cfg
        .outbounds
        .into_iter()
        .find(|c| c.tag() == tag)
        .ok_or_else(|| format!("Outbound '{tag}' not found in profile"))?;

    let (login, resolver_tag) = match &outbound {
        OutboundCfg::ShadowQuic(c) => (&c.username, c.addr_resolver.as_deref()),
        OutboundCfg::SunnyQuic(c) => (&c.username, c.addr_resolver.as_deref()),
        _ => return Err("Select a ShadowQUIC or SunnyQUIC outbound".to_owned()),
    };

    if !login.starts_with("admin") {
        return Err(
            "PermissionDenied: outbound username must start with 'admin' to administer a ShadowQUIC server."
                .to_owned(),
        );
    }

    let mut dns_tasks = JoinSet::new();
    let resolver: Option<Arc<dyn DnsService>> = if let Some(rtag) =
        resolver_tag.filter(|t| *t != "default-system")
    {
        let mut dns = cfg
            .dns
            .drain(..)
            .find(|c| c.tag() == rtag)
            .ok_or_else(|| format!("Configured address resolver '{rtag}' not found"))?;
        let ephemeral = "127.0.0.1:0".parse().unwrap();
        match &mut dns {
            DnsCfg::Udp(c) => c.bind_addr = ephemeral,
            DnsCfg::Tcp(c) => c.bind_addr = ephemeral,
            DnsCfg::Tls(c) => c.bind_addr = ephemeral,
            DnsCfg::Quic(c) => c.bind_addr = ephemeral,
            DnsCfg::System(c) => c.bind_addr = ephemeral,
            DnsCfg::FakeIp(_) => {
                return Err("Fake-IP DNS cannot resolve remote admin server addresses".to_owned());
            }
        }
        let mut server = dns
            .build()
            .await
            .map_err(|_| "Failed to start address resolver".to_owned())?;
        let resolver_handle = server.resolver.clone();
        dns_tasks.spawn(async move {
            let direct = shadowquic::direct::outbound::DirectOut::default();
            let mut reqs = JoinSet::new();
            loop {
                tokio::select! {
                    req = server.accept() => match req {
                        Ok(r) => {
                            let d = direct.clone();
                            reqs.spawn(async move { let _ = d.handle(r).await; });
                        }
                        Err(_) => break,
                    },
                    _ = reqs.join_next(), if !reqs.is_empty() => {}
                }
            }
        });
        Some(resolver_handle)
    } else {
        None
    };

    macro_rules! run_client {
        ($kind:ty, $config:expr, $dual_stack:literal $(, $idx:literal)?) => {{
            let mut config = $config;
            config.addr_resolver = None;
            let mut client = <$kind>::new(config, Arc::new(ResolverManager::new()));
            if let Some(res) = resolver {
                client.socket_factory$([$idx])? = Arc::new(UdpSocketFactory {
                    addr: client.config.addr.clone(),
                    interface: client.config.socket_opt.bind_interface.clone(),
                    fw_mark: client.config.socket_opt.fw_mark,
                    protect_path: client.config.protect_path.clone(),
                    try_dual_stack: $dual_stack,
                    resolver: res.clone(),
                    // The app supplies its own ResolverManager; None keeps its address order.
                    addr_dns_strategy: None,
                });
                client.addr_resolver = res;
            }
            dispatch(&client, operation, username.trim(), password).await
        }};
    }

    match outbound {
        OutboundCfg::ShadowQuic(c) => run_client!(ShadowQuicClient, c, true),
        OutboundCfg::SunnyQuic(c) => run_client!(SunnyQuicClient, c, false, 0),
        _ => unreachable!(),
    }
}

fn format_sq_err(err: SQExtError) -> String {
    match err {
        SQExtError::PermissionDenied => {
            "PermissionDenied: server rejected admin credentials".to_owned()
        }
        SQExtError::NotFound => "NotFound: specified username does not exist on server".to_owned(),
        SQExtError::NotAvailable => {
            "NotAvailable: remote server does not support this admin operation".to_owned()
        }
        SQExtError::Other(msg) => format!("Remote API error: {msg}"),
    }
}

async fn dispatch(
    client: &dyn UserManager,
    operation: &str,
    username: &str,
    password: &str,
) -> Result<AdminResponse, String> {
    match operation {
        "list-users" => {
            let mut users = client.list_users().await.map_err(format_sq_err)?;
            users.sort();
            Ok(AdminResponse::Users(users))
        }
        "get-stats" => {
            let mut stats = if username.is_empty() {
                client.get_all_stats().await.map_err(format_sq_err)?
            } else {
                vec![
                    client
                        .get_user_stats(username)
                        .await
                        .map_err(format_sq_err)?,
                ]
            };
            stats.sort_by(|a, b| a.username.cmp(&b.username));
            let rows = stats
                .into_iter()
                .map(|s| RemoteUserStatRow {
                    username: if s.username.is_empty() {
                        username.to_owned()
                    } else {
                        s.username
                    },
                    conn_num: s.conn_num as u64,
                    tcp_conns: s.tcp_conns,
                    udp_conns: s.udp_conns,
                    tcp_sent: s.tcp_sent,
                    tcp_recv: s.tcp_recv,
                    udp_sent: s.udp_sent,
                    udp_recv: s.udp_recv,
                })
                .collect();
            Ok(AdminResponse::Stats(rows))
        }
        "add-user" => {
            client
                .add_user(AuthUser {
                    username: username.to_owned(),
                    password: password.to_owned(),
                })
                .await
                .map_err(format_sq_err)?;
            Ok(AdminResponse::Mutated(format!(
                "Added / updated user '{username}'"
            )))
        }
        "remove-user" => {
            client.remove_user(username).await.map_err(format_sq_err)?;
            Ok(AdminResponse::Mutated(format!("Removed user '{username}'")))
        }
        "kill-conn" => {
            client
                .kill_user_conns(username)
                .await
                .map_err(format_sq_err)?;
            Ok(AdminResponse::Mutated(format!(
                "Terminated active connections for '{username}'"
            )))
        }
        "clear-stats" => {
            if username.is_empty() {
                client.clear_all_stats().await.map_err(format_sq_err)?;
                Ok(AdminResponse::Mutated(
                    "Cleared traffic counters for all users".to_owned(),
                ))
            } else {
                client
                    .clear_user_stats(username)
                    .await
                    .map_err(format_sq_err)?;
                Ok(AdminResponse::Mutated(format!(
                    "Cleared traffic counters for '{username}'"
                )))
            }
        }
        _ => Err(format!("Unknown operation: {operation}")),
    }
}
