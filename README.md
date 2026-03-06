# LAN Mesh Room 🔒

Cross-platform (Windows / Linux / macOS) **P2P encrypted chat** that runs entirely on your local network — no server, no cloud.

## Features

- **Auto peer discovery** – UDP broadcast finds everyone on the same LAN within seconds
- **Multiple rooms** – create or join as many named rooms as you like
- **Encrypted rooms** – AES-256-GCM end-to-end encryption with a shared passphrase
- **Open rooms** – no passphrase needed for casual chat
- **TUI** – clean terminal UI with three panes: rooms, peers, and messages
- **Cross-platform** – Windows, Linux, macOS

## Quick Start

```bash
# Alice creates a room
cargo run -- --username Alice create myroom --password secret123

# Bob joins the room (knows the name)
cargo run -- --username Bob join myroom --password secret123

# Carol discovers & picks a room interactively
cargo run -- --username Carol join
```

## CLI Usage

```
lan-mesh-room --username <NAME> <COMMAND>

Commands:
  create <ROOM> [-p PASSWORD]   Create a new room
  join   [ROOM] [-p PASSWORD]   Join a room (omit name to list & pick)

Options:
  -u, --username <NAME>         Your display name (required)
      --udp-port <PORT>         Discovery port [default: 55123]
      --tcp-port <PORT>         Messaging port [default: 55124]
```

### Examples

```bash
# Create an open (unencrypted) room
cargo run -- -u Alice create general

# Create an encrypted room
cargo run -- -u Alice create secret-room -p mypassword

# Join a known room
cargo run -- -u Bob join secret-room -p mypassword

# Scan LAN and pick a room interactively
cargo run -- -u Bob join
# → shows list of discovered rooms, you pick one
```

## TUI Keybindings

| Key | Action |
|-----|--------|
| `Enter` | Send message |
| `Tab` | Switch active room |
| `Esc` | Leave current room |
| `Ctrl+C` | Quit |
| `PageUp/Down` | Scroll messages |

## TUI Commands

| Command | Action |
|---------|--------|
| `/create <room> [pass]` | Create another room |
| `/join <room> [pass]` | Join another room |
| `/leave` | Leave current room |
| `/peers` | List LAN peers |
| `/help` | Show help |

## Architecture

```
UDP 55123  →  peer discovery (broadcast every 3 s)
TCP 55124  →  P2P chat (newline-delimited JSON)
AES-256-GCM  →  per-room encryption derived from passphrase
```

## Build (release)

```bash
cargo build --release
# Binary: ./target/release/lan-mesh-room
```

## Firewall note

Open UDP **55123** and TCP **55124** on your firewall if peers are not discovered automatically.
