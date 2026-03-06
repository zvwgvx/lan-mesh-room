use std::{io, time::Duration};

use chrono::Local;
use crossterm::{
    event::{self, Event, KeyCode, KeyModifiers},
    execute,
    terminal::{disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen},
};
use ratatui::{
    backend::CrosstermBackend,
    layout::{Constraint, Direction, Layout, Rect},
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Block, Borders, List, ListItem, Paragraph, Wrap},
    Frame, Terminal,
};
use tokio::sync::broadcast;

use lan_mesh_core::{
    crypto,
    message::{ChatLine, NetworkMsg},
    room::{AppState, RoomInfo, SharedState, UiEvent},
};
use lan_mesh_network::server::send_to_peer;

// ─── Palette ─────────────────────────────────────────────────────────────────
const COLORS: &[Color] = &[
    Color::Cyan,
    Color::Green,
    Color::Yellow,
    Color::Magenta,
    Color::LightBlue,
    Color::LightGreen,
    Color::LightYellow,
    Color::LightMagenta,
    Color::LightCyan,
    Color::LightRed,
];

fn username_color(name: &str) -> Color {
    let idx = name.bytes().fold(0usize, |a, b| a.wrapping_add(b as usize)) % COLORS.len();
    COLORS[idx]
}

// ─── TUI App ─────────────────────────────────────────────────────────────────

pub struct TuiApp {
    state: SharedState,
    ui_rx: broadcast::Receiver<UiEvent>,
    input: String,
    cursor: usize,
    scroll: u16,
    error_msg: Option<String>,
}

impl TuiApp {
    pub fn new(state: SharedState, ui_rx: broadcast::Receiver<UiEvent>) -> Self {
        TuiApp {
            state,
            ui_rx,
            input: String::new(),
            cursor: 0,
            scroll: 0,
            error_msg: None,
        }
    }

    pub async fn run(&mut self) -> anyhow::Result<()> {
        enable_raw_mode()?;
        let mut stdout = io::stdout();
        execute!(stdout, EnterAlternateScreen)?;
        let backend = CrosstermBackend::new(stdout);
        let mut terminal = Terminal::new(backend)?;

        let mut last_draw = std::time::Instant::now();
        let mut dirty = true;

        loop {
            while let Ok(ev) = self.ui_rx.try_recv() {
                dirty = true;
                match ev {
                    UiEvent::Error(e) => self.error_msg = Some(e),
                    _ => {}
                }
            }

            if dirty || last_draw.elapsed() > Duration::from_secs(1) {
                let s = self.state.lock().unwrap();
                terminal.draw(|f| draw_ui(f, &s, &self.input, self.scroll, &self.error_msg))?;
                drop(s);
                dirty = false;
                last_draw = std::time::Instant::now();
            }

            if event::poll(Duration::from_millis(50))? {
                if let Event::Key(key) = event::read()? {
                    if key.kind == crossterm::event::KeyEventKind::Press {
                        dirty = true;
                        match (key.code, key.modifiers) {
                            (KeyCode::Char('c'), KeyModifiers::CONTROL)
                            | (KeyCode::Char('q'), KeyModifiers::CONTROL) => break,

                            (KeyCode::Enter, _) => {
                                let cmd = self.input.trim().to_string();
                                self.input.clear();
                                self.cursor = 0;
                                self.error_msg = None;
                                if !cmd.is_empty() {
                                    self.handle_input(cmd).await;
                                }
                            }

                            (KeyCode::Char(c), _) => {
                                let mut chars: Vec<char> = self.input.chars().collect();
                                chars.insert(self.cursor, c);
                                self.input = chars.into_iter().collect();
                                self.cursor += 1;
                            }

                            (KeyCode::Backspace, _) => {
                                if self.cursor > 0 {
                                    self.cursor -= 1;
                                    let mut chars: Vec<char> = self.input.chars().collect();
                                    chars.remove(self.cursor);
                                    self.input = chars.into_iter().collect();
                                }
                            }

                            (KeyCode::Left, _) => {
                                if self.cursor > 0 {
                                    self.cursor -= 1;
                                }
                            }
                            (KeyCode::Right, _) => {
                                let chars: Vec<char> = self.input.chars().collect();
                                if self.cursor < chars.len() {
                                    self.cursor += 1;
                                }
                            }

                            (KeyCode::PageUp, _) => self.scroll = self.scroll.saturating_add(5),
                            (KeyCode::PageDown, _) => self.scroll = self.scroll.saturating_sub(5),

                            (KeyCode::Tab, _) => {
                                let mut s = self.state.lock().unwrap();
                                let rooms = s.room_names();
                                if !rooms.is_empty() {
                                    let cur = s.active_room.clone().unwrap_or_default();
                                    let idx = rooms.iter().position(|r| r == &cur).unwrap_or(0);
                                    s.active_room = Some(rooms[(idx + 1) % rooms.len()].clone());
                                }
                            }

                            (KeyCode::Esc, _) => {
                                let active = self.state.lock().unwrap().active_room.clone();
                                if let Some(room) = active {
                                    self.leave_room(&room).await;
                                }
                            }

                            _ => {}
                        }
                    }
                }
            }
        }

        disable_raw_mode()?;
        execute!(terminal.backend_mut(), LeaveAlternateScreen)?;
        Ok(())
    }

    async fn handle_input(&mut self, input: String) {
        if input.starts_with('/') {
            self.handle_command(input).await;
        } else {
            self.send_chat(input).await;
        }
    }

    async fn handle_command(&mut self, input: String) {
        let parts: Vec<&str> = input.splitn(4, ' ').collect();
        match parts.as_slice() {
            ["/join", room] => self.join_room(room, "").await,
            ["/join", room, pass] => self.join_room(room, pass).await,
            ["/create", room] => self.create_room(room, "").await,
            ["/create", room, pass] => self.create_room(room, pass).await,
            ["/leave"] => {
                let active = self.state.lock().unwrap().active_room.clone();
                if let Some(r) = active {
                    self.leave_room(&r).await;
                }
            }
            ["/peers"] => {
                let s = self.state.lock().unwrap();
                let peers = s.peer_list();
                if peers.is_empty() {
                    self.error_msg = Some("No peers found on LAN".to_string());
                } else {
                    let names: Vec<_> = peers.iter().map(|p| p.username.clone()).collect();
                    self.error_msg = Some(format!("Peers: {}", names.join(", ")));
                }
            }
            ["/help"] | ["/h"] => {
                self.error_msg = Some(
                    "/create <room> [pass]  /join <room> [pass]  /leave  /peers  Tab=switch  Esc=leave  Ctrl+C=quit"
                        .to_string(),
                );
            }
            _ => self.error_msg = Some(format!("Unknown command: {}", parts[0])),
        }
    }

    pub async fn create_room(&mut self, room: &str, pass: &str) {
        let pass_hash = crypto::pass_hash(pass);
        let key: Option<[u8; 32]> = if pass.is_empty() {
            None
        } else {
            Some(crypto::derive_key(pass))
        };
        let ri = RoomInfo {
            name: room.to_string(),
            pass_hash,
            members: {
                let s = self.state.lock().unwrap();
                vec![s.username.clone()]
            },
        };
        let mut s = self.state.lock().unwrap();
        s.rooms.insert(room.to_string(), (ri.clone(), key));
        s.active_room = Some(room.to_string());
        let encrypted = !pass.is_empty();
        s.push_message(
            room,
            ChatLine::system(format!(
                "Room '{}' created ({}). Share the name{} with peers.",
                room,
                if encrypted { "🔒 encrypted" } else { "🔓 open" },
                if encrypted { " and passphrase" } else { "" }
            )),
        );
    }

    pub async fn join_room(&mut self, room: &str, pass: &str) {
        let target = {
            let s = self.state.lock().unwrap();
            s.peer_list()
                .into_iter()
                .find(|p| p.rooms.contains(&room.to_string()))
                .map(|p| (p.addr, p.tcp_port, p.username.clone()))
        };

        match target {
            None => {
                self.create_room(room, pass).await;
            }
            Some((addr, tcp_port, host_name)) => {
                let (my_id, my_name) = {
                    let s = self.state.lock().unwrap();
                    (s.my_peer_id.clone(), s.username.clone())
                };
                let addr = std::net::SocketAddr::new(addr, tcp_port);
                let join_msg = NetworkMsg::Join {
                    room: room.to_string(),
                    from: my_name,
                    peer_id: my_id,
                    pass_hash: crypto::pass_hash(pass),
                };
                match send_to_peer(addr, &join_msg).await {
                    Ok(Some(NetworkMsg::Welcome { room: rn, members })) => {
                        let key: Option<[u8; 32]> = if pass.is_empty() {
                            None
                        } else {
                            Some(crypto::derive_key(pass))
                        };
                        let ri = RoomInfo {
                            name: rn.clone(),
                            pass_hash: crypto::pass_hash(pass),
                            members,
                        };
                        let mut s = self.state.lock().unwrap();
                        s.rooms.insert(rn.clone(), (ri, key));
                        s.active_room = Some(rn.clone());
                        s.push_message(
                            &rn,
                            ChatLine::system(format!("Joined room '{}' (hosted by {})", rn, host_name)),
                        );
                    }
                    Ok(Some(NetworkMsg::Reject { reason })) => {
                        self.error_msg = Some(format!("Join rejected: {reason}"));
                    }
                    Ok(_) => {
                        self.error_msg = Some("Unexpected response from peer".to_string());
                    }
                    Err(e) => {
                        self.error_msg = Some(format!("Could not connect: {e}"));
                    }
                }
            }
        }
    }

    async fn leave_room(&mut self, room: &str) {
        let (username, peers_to_notify) = {
            let s = self.state.lock().unwrap();
            let peers: Vec<std::net::SocketAddr> = s
                .rooms
                .get(room)
                .map(|(ri, _)| {
                    ri.members
                        .iter()
                        .filter(|m| *m != &s.username)
                        .filter_map(|m| {
                            s.peers.values().find(|p| &p.username == m).map(|p| {
                                std::net::SocketAddr::new(p.addr, p.tcp_port)
                            })
                        })
                        .collect()
                })
                .unwrap_or_default();
            (s.username.clone(), peers)
        };

        let leave_msg = NetworkMsg::Leave {
            room: room.to_string(),
            from: username,
        };
        for addr in peers_to_notify {
            let msg = leave_msg.clone();
            tokio::spawn(async move {
                let _ = send_to_peer(addr, &msg).await;
            });
        }

        let mut s = self.state.lock().unwrap();
        s.rooms.remove(room);
        if s.active_room.as_deref() == Some(room) {
            s.active_room = s.room_names().into_iter().next();
        }
        s.push_message(room, ChatLine::system(format!("You left '{room}'")));
    }

    async fn send_chat(&mut self, mut text: String) {
        let active = self.state.lock().unwrap().active_room.clone();
        let room = match active {
            Some(r) => r,
            None => {
                self.error_msg = Some("You're not in a room. Use /create or /join".to_string());
                return;
            }
        };

        // Parse and inline file=@path
        let mut search_start = 0;
        while let Some(idx) = text[search_start..].find("file=@") {
            let true_idx = search_start + idx;
            let path_start = true_idx + 6;
            let path_len = text[path_start..].find(' ').unwrap_or(text.len() - path_start);
            let path = &text[path_start..path_start + path_len];
            
            match std::fs::read_to_string(path) {
                Ok(content) => {
                    let formatted_content = format!("\n📄 {}:\n{}", path, content);
                    text.replace_range(true_idx..path_start+path_len, &formatted_content);
                    search_start = true_idx + formatted_content.len();
                }
                Err(e) => {
                    self.error_msg = Some(format!("Could not read text file '{}': {}", path, e));
                    return; 
                }
            }
        }

        let (username, key, peer_addrs) = {
            let s = self.state.lock().unwrap();
            let key = s.rooms.get(&room).and_then(|(_, k)| *k);
            let addrs: Vec<_> = s
                .rooms
                .get(&room)
                .map(|(ri, _)| {
                    ri.members
                        .iter()
                        .filter(|m| *m != &s.username)
                        .filter_map(|m| {
                            s.peers.values().find(|p| &p.username == m).map(|p| {
                                std::net::SocketAddr::new(p.addr, p.tcp_port)
                            })
                        })
                        .collect()
                })
                .unwrap_or_default();
            (s.username.clone(), key, addrs)
        };

        let (text_enc, nonce) = if let Some(key) = key {
            crypto::encrypt(&key, &text)
        } else {
            (text.clone(), String::new())
        };

        let ts = Local::now().to_rfc3339();
        let msg = NetworkMsg::Chat {
            room: room.clone(),
            from: username.clone(),
            timestamp: ts,
            text_enc,
            nonce,
        };

        for addr in peer_addrs {
            let msg = msg.clone();
            tokio::spawn(async move {
                let _ = send_to_peer(addr, &msg).await;
            });
        }

        let mut s = self.state.lock().unwrap();
        let line = ChatLine::chat(username, text, Local::now());
        s.messages.entry(room.clone()).or_default().push(line);
    }
}

// ─── Draw ─────────────────────────────────────────────────────────────────────

fn draw_ui(
    f: &mut Frame,
    state: &AppState,
    input: &str,
    scroll: u16,
    error: &Option<String>,
) {
    let area = f.size();

    let columns = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Percentage(25), Constraint::Percentage(75)])
        .split(area);

    draw_left_panel(f, state, columns[0]);
    draw_right_panel(f, state, input, scroll, error, columns[1]);
}

fn draw_left_panel(f: &mut Frame, state: &AppState, area: Rect) {
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Percentage(50), Constraint::Percentage(50)])
        .split(area);

    let mut room_items: Vec<ListItem> = state
        .room_names()
        .iter()
        .map(|r| {
            let active = state.active_room.as_deref() == Some(r.as_str());
            let style = if active {
                Style::default().fg(Color::Green).add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(Color::Gray)
            };
            let prefix = if active { "▶ " } else { "  " };
            let encrypted = state
                .rooms
                .get(r)
                .map(|(ri, _)| !ri.pass_hash.is_empty())
                .unwrap_or(false);
            let icon = if encrypted { "🔒" } else { "💬" };
            ListItem::new(Line::from(format!("{prefix}{icon} {r}"))).style(style)
        })
        .collect();

    let discovered = state.discovered_rooms();
    if !discovered.is_empty() {
        if !room_items.is_empty() {
            room_items.push(ListItem::new(Line::from(" ")));
        }
        room_items.push(ListItem::new(Line::from(" 🌐 Discovered LAN Rooms:")).style(Style::default().fg(Color::DarkGray).add_modifier(Modifier::BOLD)));
        for r in discovered {
            room_items.push(
                ListItem::new(Line::from(vec![
                    Span::raw("  "),
                    Span::styled(format!("🔍 {r}"), Style::default().fg(Color::DarkGray)),
                ]))
            );
        }
    }

    let rooms_block = Block::default()
        .borders(Borders::ALL)
        .title(" 📁 Rooms ")
        .border_style(Style::default().fg(Color::DarkGray));
    f.render_widget(List::new(room_items).block(rooms_block), chunks[0]);

    let peers = state.peer_list();
    let peer_items: Vec<ListItem> = peers
        .iter()
        .map(|p| {
            let color = username_color(&p.username);
            ListItem::new(Line::from(vec![
                Span::styled("● ", Style::default().fg(Color::Green)),
                Span::styled(p.username.clone(), Style::default().fg(color)),
            ]))
        })
        .collect();

    if peer_items.is_empty() {
        let discovering = Paragraph::new("Searching for\npeers on LAN…")
            .style(Style::default().fg(Color::DarkGray))
            .block(
                Block::default()
                    .borders(Borders::ALL)
                    .title(" 👥 Peers ")
                    .border_style(Style::default().fg(Color::DarkGray)),
            );
        f.render_widget(discovering, chunks[1]);
    } else {
        let peers_block = Block::default()
            .borders(Borders::ALL)
            .title(format!(" 👥 Peers ({}) ", peer_items.len()))
            .border_style(Style::default().fg(Color::DarkGray));
        f.render_widget(List::new(peer_items).block(peers_block), chunks[1]);
    }
}

fn draw_right_panel(
    f: &mut Frame,
    state: &AppState,
    input: &str,
    scroll: u16,
    error: &Option<String>,
    area: Rect,
) {
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Min(3),
            Constraint::Length(3),
            Constraint::Length(3),
        ])
        .split(area);

    let room_name = state.active_room.as_deref().unwrap_or("—");
    let messages = state
        .active_room
        .as_ref()
        .and_then(|r| state.messages.get(r))
        .cloned()
        .unwrap_or_default();

    let msg_lines: Vec<Line> = messages
        .iter()
        .flat_map(|line| {
            if line.is_system {
                let lines: Vec<Line> = line.text.lines().map(|t| {
                    Line::from(vec![
                        Span::styled(" ⚡ ", Style::default().fg(Color::DarkGray)),
                        Span::styled(t.to_string(), Style::default().fg(Color::DarkGray)),
                    ])
                }).collect();
                lines
            } else {
                let ts = line.timestamp.format("%H:%M:%S").to_string();
                let color = username_color(&line.from);
                let padding = " ".repeat(10 + line.from.chars().count() + 1);
                
                let mut lines = Vec::new();
                for (i, t) in line.text.lines().enumerate() {
                    if i == 0 {
                        lines.push(Line::from(vec![
                            Span::styled(format!(" {ts} "), Style::default().fg(Color::DarkGray)),
                            Span::styled(
                                format!("{} ", line.from),
                                Style::default().fg(color).add_modifier(Modifier::BOLD),
                            ),
                            Span::raw(t.to_string()),
                        ]));
                    } else {
                        lines.push(Line::from(vec![
                            Span::raw(padding.clone()),
                            Span::raw(t.to_string()),
                        ]));
                    }
                }
                if lines.is_empty() {
                    lines.push(Line::from(vec![
                        Span::styled(format!(" {ts} "), Style::default().fg(Color::DarkGray)),
                        Span::styled(
                            format!("{} ", line.from),
                            Style::default().fg(color).add_modifier(Modifier::BOLD),
                        ),
                    ]));
                }
                lines
            }
        })
        .collect();

    let available_width = chunks[0].width.saturating_sub(2) as usize;
    let mut total_wrapped_lines = 0;
    
    for line in &msg_lines {
        let w = line.width();
        if w == 0 {
            total_wrapped_lines += 1;
        } else {
            total_wrapped_lines += (w + available_width.saturating_sub(1)) / available_width;
        }
    }

    let max_scroll = total_wrapped_lines.saturating_sub(chunks[0].height as usize - 2) as u16;
    let current_scroll = max_scroll.saturating_sub(scroll);

    let msg_widget = Paragraph::new(msg_lines.clone())
        .wrap(Wrap { trim: false })
        .scroll((current_scroll, 0))
        .block(
            Block::default()
                .borders(Borders::ALL)
                .title(format!(" 💬 {room_name} "))
                .border_style(Style::default().fg(Color::Blue)),
        );
    f.render_widget(msg_widget, chunks[0]);

    let hint_text = error
        .clone()
        .unwrap_or_else(|| "/create <room> [pass]  /join <room> [pass]  /leave  /help".to_string());
    let hint_color = if error.is_some() { Color::Red } else { Color::DarkGray };
    let hint = Paragraph::new(hint_text)
        .style(Style::default().fg(hint_color))
        .block(
            Block::default()
                .borders(Borders::ALL)
                .border_style(Style::default().fg(Color::DarkGray)),
        );
    f.render_widget(hint, chunks[1]);

    let username = &state.username;
    let input_widget = Paragraph::new(format!("{username}▸ {input}"))
        .style(Style::default().fg(Color::White))
        .block(
            Block::default()
                .borders(Borders::ALL)
                .border_style(Style::default().fg(Color::Cyan)),
        );
    f.render_widget(input_widget, chunks[2]);
}
