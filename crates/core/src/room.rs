use std::{collections::HashMap, sync::{Arc, Mutex}};

use chrono::Local;
use tokio::sync::broadcast;

use crate::message::ChatLine;

/// Information about a discovered peer on the LAN.
#[derive(Debug, Clone)]
pub struct PeerInfo {
    pub peer_id: String,
    pub username: String,
    pub addr: std::net::IpAddr,
    pub tcp_port: u16,
    pub rooms: Vec<String>,
    pub last_seen: chrono::DateTime<Local>,
}

/// State of a chat room.
#[derive(Debug, Clone)]
pub struct RoomInfo {
    pub name: String,
    pub pass_hash: String,
    pub members: Vec<String>,
}

/// UI event sent from network/discovery tasks to the UI loop.
#[derive(Debug, Clone)]
pub enum UiEvent {
    PeerUpdated,
    MessageReceived,
    Error(String),
}

/// Max messages to keep per room (prevents unbounded memory growth).
const MAX_MESSAGES_PER_ROOM: usize = 1000;

/// Shared application state (Arc-wrapped for async tasks).
pub struct AppState {
    pub my_peer_id: String,
    pub username: String,
    pub udp_port: u16,
    pub tcp_port: u16,

    pub peers: HashMap<String, PeerInfo>,
    pub rooms: HashMap<String, (RoomInfo, Option<[u8; 32]>)>,
    pub active_room: Option<String>,
    pub messages: HashMap<String, Vec<ChatLine>>,
    pub ui_tx: broadcast::Sender<UiEvent>,
}

impl AppState {
    pub fn new(
        peer_id: String,
        username: String,
        udp_port: u16,
        tcp_port: u16,
        ui_tx: broadcast::Sender<UiEvent>,
    ) -> Self {
        AppState {
            my_peer_id: peer_id,
            username,
            udp_port,
            tcp_port,
            peers: HashMap::new(),
            rooms: HashMap::new(),
            active_room: None,
            messages: HashMap::new(),
            ui_tx,
        }
    }

    pub fn push_message(&mut self, room: &str, line: ChatLine) {
        let msgs = self.messages.entry(room.to_string()).or_default();
        msgs.push(line);
        // Evict oldest messages to prevent unbounded memory growth
        if msgs.len() > MAX_MESSAGES_PER_ROOM {
            let drain_count = msgs.len() - MAX_MESSAGES_PER_ROOM;
            msgs.drain(..drain_count);
        }
        let _ = self.ui_tx.send(UiEvent::MessageReceived);
    }

    pub fn room_names(&self) -> Vec<String> {
        let mut v: Vec<_> = self.rooms.keys().cloned().collect();
        v.sort_unstable();
        v
    }

    /// Returns all rooms advertised by active peers that we haven't joined yet
    pub fn discovered_rooms(&self) -> Vec<String> {
        let mut all_rooms: Vec<String> = Vec::new();
        let now = Local::now();
        for peer in self.peers.values() {
            if (now - peer.last_seen).num_seconds() < 15 {
                for r in &peer.rooms {
                    if !self.rooms.contains_key(r) && !all_rooms.contains(r) {
                        all_rooms.push(r.clone());
                    }
                }
            }
        }
        all_rooms.sort_unstable();
        all_rooms
    }

    pub fn peer_list(&self) -> Vec<PeerInfo> {
        let now = Local::now();
        self.peers
            .values()
            .filter(|p| (now - p.last_seen).num_seconds() < 15)
            .cloned()
            .collect()
    }

    /// Look up a peer's SocketAddr by username. Returns None if peer is stale or unknown.
    pub fn peer_addr_by_username(&self, username: &str) -> Option<std::net::SocketAddr> {
        let now = Local::now();
        self.peers.values().find(|p| {
            p.username == username && (now - p.last_seen).num_seconds() < 15
        }).map(|p| std::net::SocketAddr::new(p.addr, p.tcp_port))
    }

    /// Get SocketAddrs for all room members that are NOT us.
    pub fn room_peer_addrs(&self, room: &str) -> Vec<std::net::SocketAddr> {
        self.rooms
            .get(room)
            .map(|(ri, _)| {
                ri.members
                    .iter()
                    .filter(|m| *m != &self.username)
                    .filter_map(|m| self.peer_addr_by_username(m))
                    .collect()
            })
            .unwrap_or_default()
    }
}

pub type SharedState = Arc<Mutex<AppState>>;
