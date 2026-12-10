# OpenTermius Architecture Guide

This document defines the architectural layers, system topology, component interactions, and data flow of OpenTermius.

## 1. Concentric Layer Structure (Hexagonal / Clean Architecture)

Dependencies point strictly inward:

```
┌─────────────────────────────────────────────────────────────┐
│ Adapters Layer (External)                                   │
│  - HTTP Handlers (Gin/Chi)      - Postgres Repositories     │
│  - WebSocket Terminal Bridges   - OS Native / Cloud APIs    │
├─────────────────────────────────────────────────────────────┤
│ Ports Layer (Contracts)                                     │
│  - Inbound: AuthUseCase, VaultUseCase, TerminalUseCase      │
│  - Outbound: UserRepository, VaultRepository, SessionStore  │
├─────────────────────────────────────────────────────────────┤
│ UseCase Layer (Application Business Rules)                  │
│  - User registration & team management                      │
│  - E2EE vault synchronization and conflict resolution       │
│  - SSH connection proxying & multiplayer session broadcast  │
├─────────────────────────────────────────────────────────────┤
│ Domain Entities (Core Enterprise Logic)                     │
│  - User, Vault, VaultItem (Host, Key, Snippet, Tunnel)      │
│  - Zero external framework dependencies                     │
└─────────────────────────────────────────────────────────────┘
```

## 2. Directory Structure & Layer Responsibilities

```
backend/
├── cmd/
│   └── api/
│       └── main.go                 # Composition Root: Dependency Injection & bootstrap
└── internal/
    ├── domain/                     # Pure Enterprise Entities
    │   ├── entity.go               # Struct definitions (Host, Vault, Key, Snippet)
    │   └── errors.go               # Standard Domain error definitions
    ├── ports/                      # Layer Boundaries & Contracts
    │   ├── services.go             # Inbound interfaces (called by handlers)
    │   ├── repositories.go         # Outbound interfaces (called by use cases)
    │   └── ssh.go                  # SSH service and session contracts
    ├── usecase/                    # Application Business Rules
    │   ├── auth_usecase.go         # Login, register, token issuance
    │   ├── vault_usecase.go        # Vault CRUD, sync, versioning
    │   └── terminal_usecase.go     # SSH connection session orchestration
    └── adapters/                   # Infrastructure Implementations
        ├── handler/
        │   └── http/               # Transport: HTTP & WebSocket handlers
        │       ├── routes.go       # Route definitions
        │       ├── auth_handler.go # REST handlers for auth
        │       ├── vault_handler.go# REST handlers for vaults & items
        │       └── terminal_ws.go  # WebSocket duplex SSH stream
        ├── repository/
        │   └── postgres/           # Persistence: Database access via pgx
        │       ├── user_repository.go
        │       └── vault_repository.go
        └── ssh/                    # SSH PTY Engine (golang.org/x/crypto/ssh)
            └── client.go           # Real SSH client, PTY, password & key auth
```

## 3. Communication Flows

### A. Vault Synchronization Flow
1. Client encrypts item payload with AES-GCM-256 using the local Vault Key.
2. Client sends encrypted ciphertext and item metadata to `POST /api/v1/vaults/:id/items`.
3. `VaultHandler` parses DTO -> calls `VaultService.CreateItem(ctx, item)`.
4. `VaultUseCase` validates membership and team permissions -> calls `VaultRepository.SaveItem(ctx, item)`.
5. `VaultRepository` writes to PostgreSQL `vault_items` table with parameterized SQL.
6. Server broadcasts a sync notification event to other active clients of that vault.

### B. Interactive SSH Terminal Flow
1. Client establishes WebSocket connection to `/ws/terminal/:host_id`.
2. Server validates user JWT and decrypts client SSH parameters if provided or requests credentials.
3. Server SSH bridge establishes connection to target SSH server.
4. Input and output buffers are streamed full-duplex through the WebSocket to xterm.js in the browser/desktop.
5. If multiplayer sharing is enabled, additional clients joining `/ws/sessions/:id/join` receive replicated terminal stdout.

## 4. Error Handling Strategy

Standard domain errors map deterministically to HTTP response codes:
- `domain.ErrNotFound` -> `404 Not Found`
- `domain.ErrUnauthorized` -> `401 Unauthorized`
- `domain.ErrForbidden` -> `403 Forbidden`
- `domain.ErrConflict` -> `409 Conflict`
- `domain.ErrInvalidInput` -> `400 Bad Request`
- Unhandled/Internal -> `500 Internal Server Error` (with sanitized public message)

## 5. Multiplatform Client Topology (Tauri v2 + Svelte 5)

OpenTermius uses a unified multiplatform architecture targeting **macOS, Windows, Linux, and Android**:

```
opentermius/
├── backend/                       # Go 1.24 Clean Architecture Sync & SSH Streaming Gateway
│   ├── internal/domain/           # Entities (User, Vault, VaultItem)
│   ├── internal/ports/            # Contracts (SSH, Vault, Auth, Logs)
│   └── internal/adapters/         # HTTP/WS handlers, Postgres repository
├── client-app/                    # Multiplatform Client App (Desktop macOS/Win/Linux, Mobile Android)
│   ├── src/                       # Svelte 5 (Runes), xterm.js terminal, E2EE WebCrypto
│   └── src-tauri/                 # Tauri v2 Multiplatform Core (Rust In-Memory PTY, OS Keychain)
│       ├── tauri.conf.json        # Bundle identifiers, window specs, permissions
│       └── src/lib.rs             # Native PTY session manager (zero listening ports)
└── gateway-web/                   # Gateway Admin & Team Management Portal (Web)
    └── src/                       # Svelte 5 + Tailwind CSS cluster overview, audit logs, team invites
```

### Operational Modes:
- **Connect to Gateways (Cloud / Team Sync)**: Client connects to self-hosted Go backend via custom REST API URL (`http://<ip>:8080/api/v1`) and WebSocket bridge (`ws://<ip>:8080/ws`). Synchronizes vaults, items, and audit logs with remote PostgreSQL.
- **Standalone Mode (Local-First Offline - Zero Open Ports)**: Client runs 100% locally with zero network requirement. All vault items, keys, and configurations are encrypted locally using WebCrypto (AES-256-GCM) and persisted atomically to native disk (`~/.opentermius/app_state.json` on desktop with `0600` Unix permissions, or `app_data_dir/app_state.json` on Android/iOS) alongside `localStorage` auto-migration so Windows WebView2 updates never reset user vaults or sessions. Microsoft Store (`\WindowsApps\`) builds skip NSIS self-updates so Store updates never create duplicate installations. In desktop apps, SSH sessions run via Native In-Memory PTY IPC (`portable-pty`) directly to the target SSH server without opening any local listening ports on the machine.

### Targets & Packaging:
- **macOS Desktop**: Bundled via Tauri into native `.app` and `.dmg` (`aarch64` Apple Silicon & `x86_64` Intel).
- **Android Mobile**: Ready for `npx tauri android init` and APK bundling once Android SDK/NDK is configured.
- **Port Forwarding & Proxies**:
  - **Jump Host (Bastion)**: ProxyJump SSH chaining between hosts.
  - **Dynamic SOCKS5**: Local SOCKS5 proxy server routed through SSH (`ssh -D`).
  - **Local Port Forwarding**: Direct TCP mapping (`127.0.0.1:localPort -> remoteHost:remotePort`).
  - Stored in PostgreSQL under `vault_items` table with `kind: 'tunnel'`.
- **Native Serial Console (`serialport`)**: RS-232 / USB-to-Serial console connections (`FTDI`, `CH340`, `CP210x`, `PL2303`) on macOS (`/dev/cu.*`), Windows (`COM*`), and Linux (`/dev/ttyUSB*`, `/dev/ttyACM*`) with configurable baud rate, data bits, parity, stop bits, and flow control (`serial_list_ports`, `terminal_open`). Stored in E2EE `host` vault items with `connectionType: 'serial'`.

### 5. SFTP File Manager Subsystem
- **Native Rust SFTP Engine & Session Pool (`client-app/src-tauri/src/lib.rs`)**:
  - Uses `russh` + `russh-sftp` directly from the client device (`sftp_list`, `sftp_mkdir`, `sftp_delete`, `sftp_read_bytes`, `sftp_write_bytes`).
  - Pools active `SftpSession` connections per `host:port:username` in `SftpPoolState` with automatic transparent reconnect on channel expiry so directory navigation is instant without repeating SSH handshakes.
- **Frontend Dual-Pane File Explorer (`SftpView.svelte` + `SftpPane.svelte`)**:
  - Termius-style side-by-side dual-pane layout on macOS/desktop (Left/Right pane switcher on mobile).
  - Each pane independently targets **Local Machine** (via native Tauri FS IPC commands `local_fs_*`) or any saved SSH Host (including same-host or cross-host).
  - Multi-file selection with one-click **Copy** and **Move** across Local <-> Remote, Remote <-> Remote, and Local <-> Local, plus folder creation, upload, and delete.

### 6. Runtime Platform Detection & Adaptive UI (`platform.svelte.ts`)
- **Reactive Platform Store (`client-app/src/lib/stores/platform.svelte.ts`)**:
  - Uses Svelte 5 Runes (`$state`, `$derived`) to expose `platform.isNativeDesktop`, `platform.isMobile`, `platform.isTablet`, `platform.isDesktop`, `platform.isHandheld`, `platform.isAndroid`, `platform.isIOS`, `platform.isTouch`, and `platform.layoutMode`.
  - Native desktop builds (Windows, macOS, Linux) and non-touch desktop browsers stay locked in `'desktop'` layout at all window sizes (including compact windowed or snapped half-screen modes with 125%–150% DPI scaling), while Android/iOS handhelds dynamically switch between `'mobile'` (`<768px`) and `'tablet'` (`768px–1180px`).
- **Mobile Handheld (<768px / `platform.isMobile`)**:
  - **Native App Bar & Session Switcher**: Replaces desktop tab strip with a Material-style `h-14` top bar (drawer toggle, centered screen title or clickable terminal session pill opening a bottom-sheet session switcher, quick `+` shell button).
  - **Material 3 Bottom Navigation Bar (`h-16`)**: Thumb-friendly navigation (`Hosts`, `Terminal` with session badge, `SFTP`, `Tunnels`, `Menu`) with active pill indicator.
  - **Native Host List Tiles (`HostCard.svelte`)**: Full-width tap-to-connect rows with quick `SFTP` button and `⋮` overflow menu (`Connect SSH`, `Browse SFTP`, `Edit Host`, `Move Host`, `Delete`), plus a Floating Action Button (`+`) on the Hosts screen.
  - **Terminal & Touch Ergonomics**: Adaptive terminal font size (`12px` mobile / `14px` desktop), hides desktop split buttons on mobile, `h-9` touch-sized Virtual Key Accessory Bar when `platform.isHandheld`, and global `overscroll-behavior: none`, `touch-action: manipulation`, and disabled tap highlight.
- **Tablet (768px - 1024px / `platform.isTablet`)**:
  - Collapsible persistent sidebar with keyboard shortcut (`⌘B`) and 2-column responsive host grid (`sm:grid-cols-2`).
- **Laptop & Desktop (>1024px / `platform.isDesktop`)**:
  - Full persistent multi-pane terminal split (Horizontal / Vertical) and 3-4 column host cards grid (`lg:grid-cols-3 xl:grid-cols-4`).
