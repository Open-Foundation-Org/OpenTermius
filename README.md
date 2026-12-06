<div align="center">
  <img src="site/icon-256.png" alt="OpenTermius Logo" width="104" height="104" />
  <h1>OpenTermius</h1>
  <p><strong>Open-source, zero-paywall SSH and SFTP client with encrypted Team Vaults and a self-hostable Gateway.</strong></p>

  <p>
    <a href="https://github.com/Open-Foundation-Org/OpenTermius/releases/latest">
      <img src="https://img.shields.io/github/v/release/Open-Foundation-Org/OpenTermius?style=for-the-badge&color=10b981" alt="Latest Release" />
    </a>
    <a href="https://apps.microsoft.com/store/detail/9NWD5QF1C876?cid=DevShareMCLPCS">
      <img src="https://img.shields.io/badge/Microsoft_Store-Windows-0078D4?style=for-the-badge&logo=microsoft&logoColor=white" alt="Get it from Microsoft Store" />
    </a>
    <a href="LICENSE">
      <img src="https://img.shields.io/github/license/Open-Foundation-Org/OpenTermius?style=for-the-badge&color=3b82f6" alt="Apache-2.0 License" />
    </a>
    <img src="https://img.shields.io/badge/Platforms-Windows%20%7C%20macOS%20%7C%20Android%20%7C%20Linux-18181b?style=for-the-badge" alt="Supported Platforms" />
  </p>

  <p>
    <a href="https://open-foundation-org.github.io/OpenTermius/">Website</a> ·
    <a href="#download">Download</a> ·
    <a href="#self-host-gateway-1-command">Self-Host Gateway</a> ·
    <a href="#building-from-source">Build from Source</a> ·
    <a href="docs/architecture.md">Architecture</a> ·
    <a href="docs/api.md">API Docs</a>
  </p>
</div>

---

## Download

| Platform | Primary Source | Alternative / Notes |
| :--- | :--- | :--- |
| **Windows (`x64`)** | [**Get from Microsoft Store**](https://apps.microsoft.com/store/detail/9NWD5QF1C876?cid=DevShareMCLPCS) | [**Standalone `.exe` installer**](https://github.com/Open-Foundation-Org/OpenTermius/releases/latest) (`opentermius_X.Y.Z_x64-setup.exe`) + auto-updater |
| **macOS (`aarch64` Apple Silicon)** | [**Download `.dmg`**](https://github.com/Open-Foundation-Org/OpenTermius/releases/latest) (`OpenTermius_X.Y.Z_aarch64.dmg`) | Built-in desktop auto-updater (`tauri-plugin-updater`) |
| **Android (`8.0+`)** | [**Download universal `.apk`**](https://github.com/Open-Foundation-Org/OpenTermius/releases/latest) (`app-universal-release.apk`) | Foreground keep-alive service (`SshKeepAliveService`) |
| **Linux (`x64`)** | [**Build from source**](#building-from-source) | Compile native `.deb` / `.AppImage` with Tauri v2 + Rust |

> [!NOTE]
> **Windows installation:** Installing from the [Microsoft Store](https://apps.microsoft.com/store/detail/9NWD5QF1C876?cid=DevShareMCLPCS) provides signed background updates without SmartScreen prompts. If you choose the standalone `.exe` installer and Windows Defender SmartScreen shows `Windows protected your PC`, select **More info** then **Run anyway**.
>
> **macOS Gatekeeper (un-notarized OSS build):** If macOS reports `"OpenTermius" is damaged and can't be opened` after downloading from GitHub Releases, move `OpenTermius.app` to `/Applications` and run once:
> ```bash
> xattr -cr /Applications/OpenTermius.app
> ```

---

## Key Capabilities

- **Standalone or Gateway Mode** — Work 100% offline with encrypted local storage, or sync with your self-hosted Gateway with automatic `Online · Gateway` / `Offline · Local` fallback.
- **Zero-Knowledge E2EE Vaults** — Hosts, passwords, private keys, identities, snippets, and tunnel configurations are encrypted on-device using WebCrypto (`PBKDF2-HMAC-SHA256` + `AES-256-GCM`). The server never holds vault keys.
- **Team Live SSH & Remote Relay** — View teammates' online presence and active SSH sessions inside shared Team Vaults, request `View-Only` or `Control` access, stream PTY frames through a blind WebSocket binary relay, **Rejoin** in one click, and auto-close remote viewers when sharing stops.
- **Native Rust Engine (`russh`) & SFTP** — Direct SSH sessions, split terminal panes, Quick Connect (`Cmd/Ctrl+K`), dual-pane local/remote SFTP browser with pooled channels, hidden dotfile toggle, and multi-file transfer.
- **Keychain, Snippets & Port Forwarding** — Ed25519 / RSA-4096 key generator, PEM import, startup snippets, jump hosts, Local (`-L`) and Dynamic SOCKS5 (`-D`) port forwarding, and session logs.
- **Mobile-Ready Android Client** — Android Foreground Service (`SshKeepAliveService` + partial `WakeLock`) so screen locks or app switches keep sessions alive, plus Focus Mode, unbuffered IME input, touch selection handles, and Termux-style 2x7 extra keys.

---

## Self-Host Gateway (1-Command)

Install PostgreSQL, Go, Node.js, database migrations, the Gateway API, and the Gateway Web Admin Console on **Ubuntu, Debian, Fedora, RHEL/AlmaLinux/Rocky, Arch, Alpine, or macOS**:

```bash
curl -fsSL https://raw.githubusercontent.com/Open-Foundation-Org/OpenTermius/main/scripts/install.sh | bash
```

- Automatically detects existing PostgreSQL setups (native, Docker, or external TLS Postgres) and occupied ports (`8080` / `5174`).
- To connect an external PostgreSQL database directly:
  ```bash
  DATABASE_URL="postgres://user:pass@host:5432/opentermius?sslmode=require" curl -fsSL https://raw.githubusercontent.com/Open-Foundation-Org/OpenTermius/main/scripts/install.sh | bash
  ```
- **Default Gateway Admin login:** `admin@opentermius.local` / `OpenTermius2026!` (change immediately after first sign-in).
- **Client Gateway URL format:** `http://<your-server-ip>:<api-port>/api/v1` (or `https://<your-domain>/api/v1`).

---

## Repository Layout

| Directory | Stack | Role |
| :--- | :--- | :--- |
| [`backend/`](backend/) | Go 1.24 (Clean / Hexagonal) | REST API, JWT auth, E2EE vault sync, Presence & WebSocket Binary Relay |
| [`client-app/`](client-app/) | Tauri v2 + Rust (`russh`) + Svelte 5 + Vite 8 | Multiplatform SSH/SFTP client for Windows, macOS, Android, and Linux |
| [`gateway-web/`](gateway-web/) | Svelte 5 + Vite 8 + Tailwind CSS | Web admin portal for users, team vaults, live presence, and audit logs |
| [`migrations/`](migrations/) | PostgreSQL SQL | Versioned schema migrations |
| [`scripts/`](scripts/) | Bash | Cross-platform Gateway installer and service setup scripts |
| [`site/`](site/) | Static HTML / CSS / JS | GitHub Pages product site and privacy policy |
| [`docs/`](docs/) | Markdown | Living architecture, database, API, security docs, and ADRs |

---

## Building from Source

### Prerequisites
- Go 1.24+, Node.js 24 LTS+, PostgreSQL 15+ (or 18+)
- Rust (`rustup default stable`) for desktop and mobile client builds
- *(Windows cross-build on macOS/Linux)* `cargo-xwin`, `llvm` (`lld`), `nsis` (`makensis`)
- *(Android builds)* Android SDK (`ANDROID_HOME`) and NDK (`NDK_HOME`)

### Local Development

```bash
# 1. Configure environment & apply migrations
cp .env.example .env
psql "$DATABASE_URL" -f migrations/000001_init.up.sql

# 2. Run Gateway API (:8080)
cd backend && go run cmd/api/main.go

# 3. Run Gateway Web (:5174)
cd gateway-web && npm install && npm run dev

# 4. Run Desktop Client
cd client-app && npm install && npm run tauri:dev
```

### Build Client Installers

```bash
# macOS aarch64 DMG (+ updater .app.tar.gz & .sig)
cd client-app && ./scripts/build-dmg.sh

# Windows x64 NSIS Installer (.exe + .sig via cargo-xwin)
cd client-app && npx tauri build --runner cargo-xwin --target x86_64-pc-windows-msvc --bundles nsis

# Android Universal Release APK
cd client-app && ./scripts/build-apk.sh release
```

---

## Documentation

- [Architecture Guide](docs/architecture.md)
- [API Reference](docs/api.md)
- [Database Schema](docs/database.md)
- [Security Model](docs/security.md)

## Privacy Policy

- Read the full policy at [https://open-foundation-org.github.io/OpenTermius/privacy.html](https://open-foundation-org.github.io/OpenTermius/privacy.html).
- OpenTermius never sends data to external servers unless you explicitly initiate an SSH/SFTP connection or sign in to your own self-hosted Gateway.

## License

Licensed under the [Apache-2.0 License](LICENSE).
