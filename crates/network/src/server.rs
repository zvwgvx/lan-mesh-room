use std::net::SocketAddr;

use chrono::Local;
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    net::{TcpListener, TcpStream},
    time::{timeout, Duration},
};

use lan_mesh_core::{
    crypto,
    message::{ChatLine, NetworkMsg},
    room::{SharedState, UiEvent},
};

/// TCP connect + send timeout to avoid hanging on unresponsive peers.
const PEER_TIMEOUT: Duration = Duration::from_secs(3);

// ─── TCP Server ───────────────────────────────────────────────────────────────

pub async fn run_server(state: SharedState, tcp_port: u16) {
    let addr = format!("0.0.0.0:{tcp_port}");
    let listener = match TcpListener::bind(&addr).await {
        Ok(l) => l,
        Err(e) => {
            let _ = state
                .lock()
                .unwrap()
                .ui_tx
                .send(UiEvent::Error(format!("TCP bind {addr} failed: {e}")));
            return;
        }
    };

    loop {
        match listener.accept().await {
            Ok((stream, peer_addr)) => {
                let state = state.clone();
                tokio::spawn(handle_connection(stream, peer_addr, state));
            }
            Err(e) => eprintln!("[server] accept error: {e}"),
        }
    }
}

async fn handle_connection(stream: TcpStream, _peer_addr: SocketAddr, state: SharedState) {
    let (reader, mut writer) = stream.into_split();
    let mut lines = BufReader::new(reader).lines();

    while let Ok(Some(line)) = lines.next_line().await {
        let msg: NetworkMsg = match serde_json::from_str(&line) {
            Ok(m) => m,
            Err(_) => continue,
        };

        match msg {
            NetworkMsg::Join {
                ref room,
                ref from,
                peer_id: _,
                ref pass_hash,
            } => {
                let (should_accept, members, missing) = {
                    let s = state.lock().unwrap();
                    if let Some((room_info, _)) = s.rooms.get(room) {
                        if !room_info.pass_hash.is_empty() && room_info.pass_hash != *pass_hash {
                            (false, vec![], false)
                        } else {
                            (true, room_info.members.clone(), false)
                        }
                    } else {
                        (false, vec![], true)
                    }
                };

                if missing {
                    let reply = NetworkMsg::Reject {
                        reason: format!("Room '{room}' not found on this peer"),
                    };
                    let _ = send_msg(&mut writer, &reply).await;
                    continue;
                }

                if !should_accept {
                    let reply = NetworkMsg::Reject {
                        reason: "Wrong passphrase".to_string(),
                    };
                    let _ = send_msg(&mut writer, &reply).await;
                    continue;
                }

                // Send Welcome
                let reply = NetworkMsg::Welcome {
                    room: room.clone(),
                    members: members.clone(),
                };
                let _ = send_msg(&mut writer, &reply).await;

                // Collect fan_out targets BEFORE modifying state
                let addrs = {
                    let s = state.lock().unwrap();
                    s.room_peer_addrs(room)
                };

                // Notify existing members (lock released)
                let joined_msg = NetworkMsg::PeerJoined {
                    room: room.clone(),
                    username: from.clone(),
                };
                fire_and_forget(addrs, joined_msg);

                // Now update state
                {
                    let mut s = state.lock().unwrap();
                    if let Some((ri, _)) = s.rooms.get_mut(room) {
                        if !ri.members.contains(from) {
                            ri.members.push(from.clone());
                        }
                    }
                    s.push_message(
                        room,
                        ChatLine::system(format!("→ {from} joined the room")),
                    );
                }
            }

            NetworkMsg::Chat {
                ref room,
                ref from,
                ref timestamp,
                ref text_enc,
                ref nonce,
            } => {
                let key = {
                    let s = state.lock().unwrap();
                    s.rooms.get(room).and_then(|(_, k)| *k)
                };

                let text = if let Some(key) = key {
                    if nonce.is_empty() {
                        text_enc.clone()
                    } else {
                        match crypto::decrypt(&key, text_enc, nonce) {
                            Ok(t) => t,
                            Err(_) => "[unreadable – wrong key]".to_string(),
                        }
                    }
                } else {
                    text_enc.clone()
                };

                let ts = chrono::DateTime::parse_from_rfc3339(timestamp)
                    .map(|dt| dt.with_timezone(&Local))
                    .unwrap_or_else(|_| Local::now());

                let mut s = state.lock().unwrap();
                s.push_message(room, ChatLine::chat(from.clone(), text, ts));
            }

            NetworkMsg::Leave { ref room, ref from } => {
                let mut s = state.lock().unwrap();
                if let Some((ri, _)) = s.rooms.get_mut(room) {
                    ri.members.retain(|m| m != from);
                }
                s.push_message(room, ChatLine::system(format!("← {from} left the room")));
            }

            NetworkMsg::PeerJoined { ref room, ref username } => {
                let mut s = state.lock().unwrap();
                if let Some((ri, _)) = s.rooms.get_mut(room) {
                    if !ri.members.contains(username) {
                        ri.members.push(username.clone());
                    }
                }
                s.push_message(room, ChatLine::system(format!("→ {username} joined")));
            }

            _ => {}
        }
    }
}

// ─── Client helpers ───────────────────────────────────────────────────────────

/// Send a single typed message to a remote peer over TCP, with timeout.
pub async fn send_to_peer(addr: SocketAddr, msg: &NetworkMsg) -> anyhow::Result<Option<NetworkMsg>> {
    let mut stream = timeout(PEER_TIMEOUT, TcpStream::connect(addr))
        .await
        .map_err(|_| anyhow::anyhow!("Connection timed out"))??;

    send_msg(&mut stream, msg).await?;

    // Read one response line (for Join→Welcome/Reject flow)
    let mut line = String::new();
    let mut reader = BufReader::new(&mut stream);
    match timeout(PEER_TIMEOUT, reader.read_line(&mut line)).await {
        Ok(Ok(_)) => {}
        Ok(Err(e)) => return Err(e.into()),
        Err(_) => return Ok(None), // timeout = no response expected
    }
    if line.trim().is_empty() {
        return Ok(None);
    }
    Ok(serde_json::from_str(line.trim()).ok())
}

/// Fire-and-forget: send a message to a list of peers without waiting.
/// Each send is spawned into its own task with timeout.
fn fire_and_forget(addrs: Vec<SocketAddr>, msg: NetworkMsg) {
    for addr in addrs {
        let msg = msg.clone();
        tokio::spawn(async move {
            let _ = timeout(PEER_TIMEOUT, async {
                if let Ok(mut stream) = TcpStream::connect(addr).await {
                    let _ = send_msg(&mut stream, &msg).await;
                }
            })
            .await;
        });
    }
}

async fn send_msg<W: AsyncWriteExt + Unpin>(writer: &mut W, msg: &NetworkMsg) -> anyhow::Result<()> {
    let mut payload = serde_json::to_vec(msg)?;
    payload.push(b'\n');
    writer.write_all(&payload).await?;
    writer.flush().await?;
    Ok(())
}
