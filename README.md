# AirMic-Sink v2.0.0

Ultra-low-latency WebRTC remote microphone bridge built with **Rust**, **Tauri v2**, **Vue 3**, and **Tailwind CSS v4**. Stream your phone's microphone over direct WebRTC to a virtual audio device on Apple Silicon macOS for Microsoft Teams, Zoom, Discord, or OBS — with an embedded desktop tunnel server and zero separate client app to install.

> [!NOTE]
> Version `2.0.0` is a ground-up rewrite in Rust, Tauri, and Vue 3. The legacy `.NET 10` / Blazor / MudBlazor implementation is preserved on branch [`archive/v1-dotnet`](https://github.com/hubert17/AirMic-Sink/tree/archive/v1-dotnet).

---

## Key Features

- **Unified Desktop + Embedded Server:** The Tauri desktop app houses both the low-latency CoreAudio receiver and an embedded Axum HTTP/WebSocket signaling server connected via in-process channels — no standalone server process or container required.
- **Ultra-Low-Latency Apple Silicon Audio Pipeline:** Sequence-ordered adaptive jitter buffer, Opus (OSCE/FEC/PLC), PI clock-drift ASRC (`rubato`), toggleable Voice DSP (80 Hz Butterworth HPF, optional `nnnoiseless` RNNoise AI, 3:1 soft-knee compressor & −1 dBFS limiter), and 128-frame CoreAudio HAL `os_workgroup` real-time scheduling.
- **4 WebRTC Audio Presets:** `Studio Voice` (48 kbps · 20 ms · FEC), `Ultra-Low` (48 kbps · 10 ms), `Travel Resilient` (24 kbps · CBR · OSCE), and `Music Hi-Fi` (128 kbps Stereo raw).
- **Cloudflare Tunnel Ready (`cloudflared` in OrbStack/Docker or native):** Listens on `127.0.0.1:8443` by default (with an optional `0.0.0.0` bind toggle), sends 25s WebSocket keepalives, extracts `CF-Connecting-IP` for constant-time passcode rate limiting, and pairs phones via `#key=` URL hash-fragment QR codes.
- **Optional Free STUN & Cloudflare Realtime TURN:** Uses free STUN by default for direct P2P media, with optional server-side Cloudflare Realtime TURN (or custom Coturn) credential minting.
- **2-Way Meeting Return Audio (Optional):** Route meeting speaker audio (via a second virtual bus such as VB-Cable or BlackHole 16ch) back to your phone.
- **Menu Bar Tray & Global Mute Hotkey:** Hide-on-close when the server is active and system-wide `⌘⇧M` mute toggle.

---

## Requirements

- **Mac:** macOS 12.0 (Monterey) or newer on **Apple Silicon** (`arm64`) *(Windows 11 `x64`/`ARM64` WASAPI support is planned for a later phase)*
- **Virtual Audio Driver:** [**BlackHole 2ch**](https://existential.audio/blackhole/) (1-click install via Homebrew inside the app, or official `.pkg`)
- **Optional 2-Way Return Audio:** A second virtual audio bus such as **VB-Cable** or **BlackHole 16ch**
- **Remote Tunnel:** [**Cloudflare Tunnel (`cloudflared`)**](https://developers.cloudflare.com/cloudflare-one/connections/connect-networks/) in OrbStack / Docker or running natively on macOS
- **Mobile Client:** Modern iOS Safari or Android Chrome/Edge (supports PWA Home Screen installation)

---

## Installation & Setup (macOS)

1. Download **`AirMic_2.0.0_aarch64.dmg`** from [GitHub Releases](https://github.com/hubert17/AirMic-Sink/releases), open it, and drag **AirMic.app** into **`/Applications`**.
2. **Clear macOS Gatekeeper Quarantine (Required Once):**
   Because builds are not notarized with a paid Apple Developer ID certificate, run once in **Terminal**:
   ```bash
   xattr -cr /Applications/AirMic.app
   ```
3. **Install Virtual Audio Driver:**
   Open **AirMic.app**. If **BlackHole 2ch** is missing, click **Install BlackHole 2ch** in the banner (or run `brew install --cask blackhole-2ch`), then click **Rescan**.
4. **Point Cloudflare Tunnel (`cloudflared`) to AirMic:**
   - **OrbStack / Docker `cloudflared`:** point your public hostname ingress to `http://host.docker.internal:8443` *(enable `Bind 0.0.0.0` in **Pair / Tunnel** if your container bridge does not forward loopback)*.
   - **Native macOS `cloudflared`:** point your public hostname ingress to `http://127.0.0.1:8443`.
   - Enter your public `https://...` URL under **Pair / Tunnel** and click **Save & Apply**.
5. **Configure Microsoft Teams / Zoom / Discord:**
   - Select **BlackHole 2ch** as your **Microphone**.
   - *(Optional 2-way audio)* Choose **VB-Cable** (or **BlackHole 16ch**) under **Return Audio Capture** in AirMic, and set your call **Speaker** to that same device.
6. **Pair Your Phone:**
   Open **Pair / Tunnel**, scan the QR code on your phone (or visit your tunnel URL and enter the 8-character stream passcode), pick your phone mic/preset, and tap **Start Audio Stream**.

---

## Local Development

### Prerequisites
- **Node.js** 22+ & `npm`
- **Rust** stable toolchain (Edition 2024)
- **CMake** (`brew install cmake`, needed by bundled `opusic-sys` OSCE build)
- Xcode Command Line Tools (`xcode-select --install`)

### Commands

```bash
# Install frontend dependencies
npm install

# Run desktop Tauri window + Vite HMR dev server (proxies /ws, /api, /healthz -> 127.0.0.1:8443)
npm run tauri dev

# Run frontend tests & build embedded web bundle (dist/)
npm run test
npm run build

# Lint and test the Rust workspace (requires dist/ from npm run build)
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace

# Build macOS .app bundle
npm run tauri build -- --target aarch64-apple-darwin --bundles app
```

---

## Workspace Layout

- `crates/airmic-protocol` — Wire signaling, telemetry control frames, ICE/TURN types, and audio preset definitions
- `crates/airmic-audio` — Adaptive jitter buffer, Opus (OSCE/FEC/PLC), `rubato` clock-drift ASRC, Voice DSP chain, and CoreAudio HAL / driver setup
- `crates/airmic-rtc` — `webrtc 0.21` PeerConnection engine, Opus FMTP negotiation, ICE Restart, and upstream return-audio capture
- `crates/airmic-server` — Embedded Axum 0.8 server (`rust-embed` static client, constant-time auth + IP rate limiter, WebSocket keepalive hub)
- `src-tauri` — Tauri v2 desktop runtime, tray icon, global mute shortcut, config persistence, and native macOS window controls
- `src/` — Shared full-dark-mode Vue 3 + Tailwind CSS v4 frontend serving both the Desktop Console and Mobile WebRTC Client

---

## License

MIT © 2026 [hubert17 (Gabs)](LICENSE)
