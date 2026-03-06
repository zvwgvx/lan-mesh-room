use std::{net::SocketAddr, sync::Arc};

use chrono::Local;
use tokio::{net::UdpSocket, time};

use lan_mesh_core::{
    message::DiscoveryMsg,
    room::{PeerInfo, SharedState, UiEvent},
};

const BROADCAST_INTERVAL_SECS: u64 = 3;

/// UDP peer discovery task.
pub async fn run_discovery(state: SharedState, udp_port: u16, tcp_port: u16) {
    let socket: Arc<UdpSocket> = match bind_broadcast_socket(udp_port).await {
        Ok(s) => Arc::new(s),
        Err(e) => {
            let _ = state
                .lock()
                .unwrap()
                .ui_tx
                .send(UiEvent::Error(format!("UDP bind failed: {e}")));
            return;
        }
    };

    let broadcast_addr: SocketAddr = format!("255.255.255.255:{udp_port}").parse().unwrap();
    let sender = Arc::clone(&socket);
    let state_sender = Arc::clone(&state);

    // ── Broadcast task ──────────────────────────────────────────────────────
    tokio::spawn(async move {
        let mut interval = time::interval(std::time::Duration::from_secs(BROADCAST_INTERVAL_SECS));
        loop {
            interval.tick().await;
            let (peer_id, username, rooms) = {
                let s = state_sender.lock().unwrap();
                (s.my_peer_id.clone(), s.username.clone(), s.room_names())
            };
            let msg = DiscoveryMsg {
                peer_id,
                username,
                rooms,
                tcp_port,
            };
            if let Ok(payload) = serde_json::to_vec(&msg) {
                let _ = sender.send_to(&payload, broadcast_addr).await;
            }
        }
    });

    // ── Receive task ────────────────────────────────────────────────────────
    let mut buf = vec![0u8; 4096];
    loop {
        match socket.recv_from(&mut buf).await {
            Ok((n, src)) => {
                if let Ok(msg) = serde_json::from_slice::<DiscoveryMsg>(&buf[..n]) {
                    let mut s = state.lock().unwrap();
                    if msg.peer_id == s.my_peer_id {
                        continue;
                    }
                    let peer_addr: std::net::IpAddr = src.ip();
                    let info = PeerInfo {
                        peer_id: msg.peer_id.clone(),
                        username: msg.username.clone(),
                        addr: peer_addr,
                        tcp_port: msg.tcp_port,
                        rooms: msg.rooms.clone(),
                        last_seen: Local::now(),
                    };
                    s.peers.insert(msg.peer_id, info);
                    let _ = s.ui_tx.send(UiEvent::PeerUpdated);
                }
            }
            Err(e) => {
                eprintln!("[discovery] recv error: {e}");
            }
        }
    }
}

async fn bind_broadcast_socket(port: u16) -> anyhow::Result<UdpSocket> {
    use socket2::{Domain, Protocol, Socket, Type};

    let socket = Socket::new(Domain::IPV4, Type::DGRAM, Some(Protocol::UDP))?;
    socket.set_reuse_address(true)?;
    #[cfg(unix)]
    socket.set_reuse_port(true)?;
    socket.set_broadcast(true)?;
    socket.set_nonblocking(true)?;
    let addr: std::net::SocketAddr = format!("0.0.0.0:{port}").parse()?;
    socket.bind(&addr.into())?;

    let std_socket: std::net::UdpSocket = socket.into();
    Ok(UdpSocket::from_std(std_socket)?)
}
