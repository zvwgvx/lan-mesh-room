use clap::{Parser, Subcommand};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::broadcast;
use uuid::Uuid;

mod ui;

use lan_mesh_core::{
    crypto,
    message::{ChatLine, NetworkMsg},
    room::{AppState, RoomInfo, SharedState, UiEvent},
};
use lan_mesh_network::{discovery, server};

/// LAN Mesh Room – Encrypted P2P chat over your local network
#[derive(Parser, Debug)]
#[command(author, version, about, long_about = None)]
struct Args {
    /// Your display name
    #[arg(short, long)]
    username: String,

    /// Room action
    #[command(subcommand)]
    action: Action,

    /// UDP port for peer discovery
    #[arg(long, default_value_t = 55123, global = true)]
    udp_port: u16,

    /// TCP port for messaging
    #[arg(long, default_value_t = 55124, global = true)]
    tcp_port: u16,
}

#[derive(Subcommand, Debug)]
enum Action {
    /// Create a new room
    Create {
        /// Room name
        room: String,
        /// Room password (optional, empty = open room)
        #[arg(short, long, default_value = "")]
        password: String,
    },
    /// Join an existing room (scans LAN to find it)
    Join {
        /// Room name (omit to list discovered rooms)
        room: Option<String>,
        /// Room password
        #[arg(short, long, default_value = "")]
        password: String,
    },
}
#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let args = Args::parse();
    let peer_id = Uuid::new_v4().to_string();
    let (ui_tx, ui_rx) = broadcast::channel::<UiEvent>(256);

    let state: SharedState = Arc::new(Mutex::new(AppState::new(
        peer_id,
        args.username.clone(),
        args.udp_port,
        args.tcp_port,
        ui_tx,
    )));

    // ── Spawn background tasks ────────────────────────────────────────────
    {
        let s = Arc::clone(&state);
        let udp = args.udp_port;
        let tcp = args.tcp_port;
        tokio::spawn(async move {
            discovery::run_discovery(s, udp, tcp).await;
        });
    }
    {
        let s = Arc::clone(&state);
        let tcp = args.tcp_port;
        tokio::spawn(async move {
            server::run_server(s, tcp).await;
        });
    }

    // ── Handle startup action ─────────────────────────────────────────────
    match args.action {
        Action::Create { room, password } => {
            startup_create_room(&state, &room, &password).await;
        }
        Action::Join { room, password } => {
            startup_join_room(&state, room, &password).await?;
        }
    }

    // ── Run TUI ───────────────────────────────────────────────────────────
    let mut app = ui::TuiApp::new(Arc::clone(&state), ui_rx);
    app.run().await?;

    Ok(())
}

async fn startup_create_room(state: &SharedState, room: &str, password: &str) {
    let pass_hash = crypto::pass_hash(password);
    let key: Option<[u8; 32]> = if password.is_empty() {
        None
    } else {
        Some(crypto::derive_key(password))
    };
    let username = state.lock().unwrap().username.clone();
    let ri = RoomInfo {
        name: room.to_string(),
        pass_hash,
        members: vec![username],
    };
    let mut s = state.lock().unwrap();
    s.rooms.insert(room.to_string(), (ri, key));
    s.active_room = Some(room.to_string());
    let encrypted = !password.is_empty();
    s.push_message(
        room,
        ChatLine::system(format!(
            "Room '{}' created ({}). Waiting for peers…",
            room,
            if encrypted { "🔒 encrypted" } else { "🔓 open" }
        )),
    );
}

async fn startup_join_room(
    state: &SharedState,
    room_name: Option<String>,
    password: &str,
) -> anyhow::Result<()> {
    eprintln!("🔍 Scanning LAN for peers (3 seconds)…");
    tokio::time::sleep(Duration::from_secs(3)).await;

    let room = match room_name {
        Some(name) => name,
        None => {
            let s = state.lock().unwrap();
            let peers = s.peer_list();
            let mut all_rooms: Vec<(String, String)> = Vec::new();
            for p in &peers {
                for r in &p.rooms {
                    if !all_rooms.iter().any(|(name, _)| name == r) {
                        all_rooms.push((r.clone(), p.username.clone()));
                    }
                }
            }
            drop(s);

            if all_rooms.is_empty() {
                eprintln!("❌ No rooms found on LAN.");
                eprintln!("   Use: lan-mesh-room -u NAME create <room>");
                std::process::exit(1);
            }

            eprintln!("\n📋 Available rooms on LAN:");
            for (i, (name, host)) in all_rooms.iter().enumerate() {
                eprintln!("  [{}] {} (hosted by {})", i + 1, name, host);
            }
            eprint!("\n👉 Select room number: ");

            let mut input = String::new();
            std::io::stdin().read_line(&mut input)?;
            let idx: usize = input.trim().parse().unwrap_or(0);
            if idx == 0 || idx > all_rooms.len() {
                eprintln!("❌ Invalid selection.");
                std::process::exit(1);
            }
            all_rooms[idx - 1].0.clone()
        }
    };

    let target = {
        let s = state.lock().unwrap();
        s.peer_list()
            .into_iter()
            .find(|p| p.rooms.contains(&room))
            .map(|p| (p.addr, p.tcp_port, p.username.clone()))
    };

    match target {
        None => {
            eprintln!("⚠️  Room '{}' not found. Creating locally.", room);
            startup_create_room(state, &room, password).await;
        }
        Some((addr, tcp_port, host)) => {
            eprintln!("🔗 Connecting to '{}' on {} (hosted by {})…", room, addr, host);
            let my_id = state.lock().unwrap().my_peer_id.clone();
            let my_name = state.lock().unwrap().username.clone();
            let target_addr = std::net::SocketAddr::new(addr, tcp_port);

            let join_msg = NetworkMsg::Join {
                room: room.clone(),
                from: my_name,
                peer_id: my_id,
                pass_hash: crypto::pass_hash(password),
            };

            match server::send_to_peer(target_addr, &join_msg).await {
                Ok(Some(NetworkMsg::Welcome { room: rn, members })) => {
                    let key: Option<[u8; 32]> = if password.is_empty() {
                        None
                    } else {
                        Some(crypto::derive_key(password))
                    };
                    let ri = RoomInfo {
                        name: rn.clone(),
                        pass_hash: crypto::pass_hash(password),
                        members,
                    };
                    let mut s = state.lock().unwrap();
                    s.rooms.insert(rn.clone(), (ri, key));
                    s.active_room = Some(rn.clone());
                    s.push_message(
                        &rn,
                        ChatLine::system(format!("Joined '{}' (hosted by {})", rn, host)),
                    );
                }
                Ok(Some(NetworkMsg::Reject { reason })) => {
                    eprintln!("❌ Rejected: {}", reason);
                    std::process::exit(1);
                }
                Ok(_) => {
                    eprintln!("❌ Unexpected response.");
                    std::process::exit(1);
                }
                Err(e) => {
                    eprintln!("❌ Connection failed: {}", e);
                    std::process::exit(1);
                }
            }
        }
    }

    Ok(())
}
