# AirMic-Sink

An ultra-low latency, zero-compromise Remote Microphone Streaming Pipeline. `AirMic-Sink` v2 is a unified **Rust**, **Tauri v2**, and **Vue 3** desktop application and embedded web client designed to capture broadcast-grade voice from a mobile phone, traverse restrictive international networks, and inject the stream directly into a native virtual audio bus on your base machine.

The resulting virtual device serves as an enterprise-grade hardware microphone source for platforms like **Microsoft Teams**, **Zoom**, **Discord**, and **OBS**, eliminating standalone signaling servers, high-overhead client runtimes, and generic streaming utilities.

> [!NOTE]
> Version `2.0.0` is a complete architectural rewrite in **Rust + Tauri v2 + Vue 3 + Tailwind CSS v4** (full dark mode). The legacy `.NET 10` / Blazor / MudBlazor / WASAPI codebase is preserved on branch [`archive/v1-dotnet`](https://github.com/hubert17/AirMic-Sink/tree/archive/v1-dotnet).

---

## 🌌 The Mission & Architectural Intent

When working remotely across international boundaries—often bound to unpredictable hotel Wi-Fi, complex symmetric NATs, and high-jitter residential ISP routings—joining critical corporate meetings with stable audio is a massive hurdle. Generic streaming apps favor heavy media buffering (introducing noticeable latency) or pile on bloated containers and heavy web runtimes.

`AirMic-Sink` solves this by stripping away everything except the raw essentials needed for high-velocity, resilient voice processing—packing both the **CoreAudio receiver** and the **embedded signaling/PWA web server** into one native desktop binary.

### Project Pillars

* **Zero-Overhead Native Plumbing:** Pure **Rust** audio/WebRTC engine paired with a **Tauri v2** desktop console and an ultra-lightweight **Vue 3** frontend embedded directly via `rust-embed` (~64 KB gzipped, zero external server binary or container needed).
* **Zero-Setup Managed `cloudflared` Sidecar:** Built directly into AirMic-Sink—paste any Cloudflare Zero Trust dashboard command/token (**Built-in Token**) or click once for an instant zero-account **`*.trycloudflare.com`** tunnel (**Quick Tunnel**), complete with SHA-256 verified auto-downloads, automatic update checks, live URL/QR console banner, and **External** OrbStack/Docker compatibility.
* **Direct Hardware Injection:** Feeds CoreAudio HAL at **128-frame (~2.67 ms)** quantum on macOS Apple Silicon (`os_workgroup_t` / `QOS_CLASS_USER_INTERACTIVE` + App Nap suppression) and **Windows 11 (`x64` & `ARM64`) WASAPI Exclusive Event-Driven / `IAudioClient3` Low-Latency Shared** with MMCSS `"Pro Audio"` thread priority, `1 ms` multimedia timer resolution, and driverless **WASAPI Loopback** 2-way return audio.
* **Resilient Network Traversal:** Built specifically to survive aggressive hospitality firewalls via direct P2P WebRTC UDP, **Cloudflare Tunnel (`cloudflared`)** hardening, seamless **ICE Restart**, and optional **Cloudflare Realtime TURN** credential minting.
* **Antigravity 2.0 Realization:** Fully realized and optimized using **Antigravity 2.0** principles to maintain deterministic memory behavior, zero-allocation audio callbacks, clean crate boundaries, and extreme resilience against jitter and packet loss.

---

## 🏗️ System Architecture

Version 2 is organized as a modular Rust Cargo workspace + shared Vue 3 frontend:

```text
📁 AirMic-Sink/
│
├── 📁 crates/
│   ├── 📁 airmic-protocol/    # Wire signaling, telemetry control frames, ICE/TURN types & 4 audio presets
│   ├── 📁 airmic-audio/       # Adaptive jitter buffer, Opus (OSCE/FEC/PLC), Rubato PI-ASRC, DSP, CoreAudio HAL & WASAPI
│   ├── 📁 airmic-rtc/         # webrtc 0.21 PeerConnection engine, Opus FMTP tuning, ICE Restart & return capture
│   └── 📁 airmic-server/      # Embedded Axum 0.8 HTTP/WS hub (rust-embed client, rate limiter, Cloudflare TURN)
│
├── 📁 src-tauri/              # Tauri v2 desktop shell (macOS + Windows 11), managed cloudflared sidecar, tray & config
│   └── 📁 src/
│       ├── 📄 tunnel.rs       # Managed cloudflared sidecar (SHA-256 auto-fetch, /ready poller, Windows Job Object)
│       └── 📄 ...             # Audio routing, config (.secrets.json 0600), logging & tray
├── 📁 src/                    # Full-dark-mode Vue 3 + Tailwind CSS v4 (Desktop Console + Embedded Mobile PWA)
│   ├── 📁 components/desktop/ # TopBar, TunnelUrlBanner (Copy Link + QR), ServerPairingModal, DSP & Routing
│   └── 📁 utils/tunnelToken.ts# Free-paste token extractor for macOS/Windows/Debian/RedHat/Docker commands
├── 📁 .github/workflows/      # Multi-platform release matrix (macOS DMG + Windows x64 MSI/NSIS + Windows ARM64 NSIS)
├── 📄 Cargo.toml              # Rust Edition 2024 workspace manifest
└── 📄 package.json            # Vite 8 + Vue 3.5 + Vitest + Tauri v2 CLI
```

### The Data Flow Pipeline

```text
 [ Phone Mic / Mobile PWA ] ──(WSS Auth + SDP/ICE via Built-in or External cloudflared :8443)──> [ Embedded Axum Hub ]
             │                                                                                │
             └────────────(P2P WebRTC UDP / Opus + Optional Cloudflare TURN)──────────────────▼
                                                                                     [ airmic-rtc Engine ]
                                                                                              │
                                                                                     (Lock-Free rtrb Ring)
                                                                                              ▼
 [ MS Teams / Zoom / OBS ] <── [ BlackHole 2ch ] <── [ CoreAudio HAL (128f · os_workgroup) ] <── [ JitterBuf → Opus OSCE → PI-ASRC → Voice DSP ]
             │
             └──(Optional 2-Way Speaker Return via VB-Cable / BlackHole 16ch)───────────────> [ Phone Speaker ]
```

---

## 🏎️ Engineering Blueprint & Latency Optimization

To preserve deterministic real-time communication across unpredictable networks, the engine enforces specialized, lightweight constraints across all layers:

### 1. Four WebRTC Audio Streaming Presets

| Preset | Bitrate | Frame Size (`ptime`) | Channels | In-Band FEC | Browser DSP (`AEC / NS / AGC`) | Jitter Ceiling | Best Use Case |
| :--- | :---: | :---: | :---: | :---: | :---: | :---: | :--- |
| **Studio Voice** *(Default)* | `48 kbps` VBR | `20 ms` | Mono (`1ch`) | On | `On / On / On` | `120 ms` | Recommended default for Teams / Zoom meetings |
| **Ultra-Low (`ultraLowLan`)** | `48 kbps` VBR | `10 ms` | Mono (`1ch`) | On | `On / Off / On` | `80 ms` | Low-jitter home / office Wi-Fi |
| **Travel Resilient** | `24 kbps` CBR | `20 ms` | Mono (`1ch`) | On *(OSCE C7)* | `On / On / On` | `150 ms` | Lossy hotel Wi-Fi, airport hotspots, roaming 5G |
| **Music / Hi-Fi** | `128 kbps` VBR | `20 ms` | Stereo (`2ch`) | Off | `Off / Off / Off` | `180 ms` | Unfiltered raw audio, singing, instruments |

### 2. Adaptive Jitter Buffer, Opus OSCE & Clock-Drift ASRC
* **Codec Selection:** Locked to bundled **Opus (`opusic-sys` + OSCE)** at a unified **48,000 Hz** clock across mobile capture, RTP transport, and virtual bus playback.
* **Sequence-Ordered Adaptive Playout:** Tracks arrival jitter using RFC 3550 EWMA, expands cleanly on bursty Wi-Fi up to the preset ceiling, contracts gradually during silence/VAD gaps, recovers missing frames via lookahead **In-Band FEC**, and caps **PLC** at 5 consecutive frames with smooth attenuation.
* **PI-Controlled Clock-Drift ASRC (`rubato`):** Continuously matches your phone's hardware oscillator against CoreAudio's crystal clock (`±250–1000 ppm`) so long meetings stay slip-free without underruns or growing buffer latency.

### 3. Real-Time Allocation-Free Voice DSP Chain

| Stage | Added Latency | Apple Silicon CPU | Behavior |
| :--- | :---: | :---: | :--- |
| **80 Hz Butterworth High-Pass** *(Default ON)* | **`0 ms`** *(0 samples)* | `< 0.01%` of 1 core | Cuts desk vibration, AC hum, and breath plosives |
| **3:1 Soft-Knee Compressor & Limiter** *(Default ON)* | **`0 ms`** *(0 samples)* | `< 0.05%` of 1 core | Evens speaking levels above `−18 dBFS` with `−1.0 dBFS` ceiling |
| **RNNoise AI Denoiser** *(Optional — Default OFF)* | **`+10 ms`** *(480 samples)* | `~2–5%` of 1 core | Neural noise suppression (`nnnoiseless`); disable browser NS when active |
| **Smooth 5 ms Cosine Mute Ramp** | `0 ms` overhead | Negligible | Clickless muting via UI or global **`⌘⇧M`** hotkey |

### 4. Embedded Server, Network Traversal & Cloudflare Tunnel Hardening
* **Zero-Hop Signaling Channel:** Embedded **Axum 0.8** HTTP + WebSocket hub bridged directly in-process to `airmic-rtc`—listening on **`127.0.0.1:8443`** by default (reached by AirMic's built-in `cloudflared` sidecar via `http://127.0.0.1:8443` or from **OrbStack / Docker** via `http://host.docker.internal:8443`), with an optional **`Bind 0.0.0.0`** toggle and **startup port-conflict detection**.
* **Built-in Managed `cloudflared` Sidecar (3 Modes):**
  * **Built-in Token:** Paste any Cloudflare Zero Trust command (macOS `brew install ... && sudo cloudflared service install ...`, Windows `cloudflared.exe service install ...`, multi-line Debian/Red Hat scripts, Docker `--token`, or a raw token)—AirMic extracts the token automatically, stores it in `.secrets.json` (`0600` on Unix), and passes it strictly via `TUNNEL_TOKEN` env var (never CLI args). Parses remote ingress config to auto-detect your `https://` hostname and warn if ingress still points to `host.docker.internal` or a mismatched port.
  * **Quick Tunnel:** 1-click zero-account **`https://*.trycloudflare.com`** tunnel for instant ad-hoc pairing.
  * **External:** Full support for OrbStack / Docker (`http://host.docker.internal:8443`) or a system `cloudflared` service.
* **Verified Auto-Download, Live Readiness & Strict Firewall Mode:** Downloads official `cloudflared` binaries on demand into AirMic's app-support `bin/` directory with mandatory **SHA-256 verification**, automatically checks GitHub for newer releases (cached 15 minutes) whenever **Pair / Tunnel** is opened, polls `--metrics 127.0.0.1:<port>/ready` for live connection badges, exposes **`Auto / HTTP/2 (TCP 443) / QUIC (UDP 7844)`** transport selection for restrictive hotel/corporate Wi-Fi, and terminates cleanly on exit (using `SIGINT` on Unix and `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE` Job Objects on Windows).
* **Live Console URL & QR Banner:** Surfaces the active Quick Tunnel or Built-in public URL directly below the header with **Copy Link** (copying the full `#key=` magic link) and **Show QR** (auto-supplying the passcode on launch in the mobile PWA).
* **Cloudflare Tunnel Resilience:** Sends **25-second WebSocket Ping keepalives** to beat Cloudflare's 100-second idle timeout, sets `Cache-Control: no-store` / `X-Accel-Buffering: no`, exposes `/healthz`, and extracts `CF-Connecting-IP` / `X-Forwarded-For` for per-client brute-force rate limiting.
* **Hash-Fragment Security & Single-Phone Arbitration:** Authenticates via constant-time `XXXX-XXXX` passcode on the first WebSocket frame (`subtle`), pairs phones via QR **`/#key=XXXX-XXXX`** links (keeping the secret out of server & Cloudflare access logs), and cleanly notifies/replaces an older phone session (`Replaced`).
* **Transport Layer & Seamless ICE Restart:** Uses free STUN (`stun.cloudflare.com:3478` & `stun.l.google.com:19302`) for direct peer-to-peer UDP, with optional **Cloudflare Realtime TURN** (server-side credential minting so API tokens stay on the Mac) or **Custom Coturn**, plus automatic **ICE Restart** during Wi-Fi ↔ 5G handoffs without tearing down CoreAudio.

### 5. Native OS Ingestion, Diagnostics & Loopback Protection
* **macOS Apple Silicon (`CoreAudio HAL`):** Binds directly to virtual buses (`BlackHole 2ch`, `VB-Cable`, `BlackHole 16ch`) while strictly excluding physical speakers/mics and meeting-internal screen-share drivers. Enforces separate buses when **2-Way Return Audio** is active so meeting audio never feeds back into the mic sink.
* **Windows 11 (`x64` & `ARM64` `WASAPI`):** Injects directly into virtual audio cables (`VB-Cable`, `VB-Cable A–D`, `VoiceMeeter`) using a 3-tier negotiation chain (**WASAPI Exclusive Event-Driven** → **`IAudioClient3` Low-Latency Shared** → **Shared Event-Driven**), paired with **driverless WASAPI Loopback** (`Default System Output`) for 2-way speaker return audio with zero extra virtual cables.
* **Live Engine Logs & Rolling File Logs:** Desktop UI provides a clean expandable **Live Engine Logs** drawer (stretching dynamically to fill remaining vertical space) filtered by `All / Info / Warn / Error`, backed by rolling daily logs in `~/Library/Application Support/AirMic/logs` (macOS) or `%APPDATA%\AirMic\logs` (Windows).
* **Built-In Diagnostics & Restricted Loopback Testing:** Includes a local **440 Hz Sink Test** for instant Teams/Zoom mic checks, a live **Acoustic Latency Probe**, and strict `_isTestMode` gating so upstream loopback audio is only active during intentional `Test` runs.
* **Cross-Platform Roadmap:**
  * **Phase 1 (Shipped — `v2.0.0`):** Unified macOS Apple Silicon app + embedded WebRTC server & Vue mobile PWA (`BlackHole 2ch` 1-click setup + optional 2-way return bus).
  * **Phase 2 (Planned):** Driverless macOS **Core Audio Process Taps** (`AudioHardwareCreateProcessTap`) for capturing individual call apps without needing a second virtual audio driver.
  * **Phase 3 (Shipped):** **Windows 11 (`x64` & `ARM64`)** WASAPI Exclusive / `IAudioClient3` sink + driverless WASAPI Loopback capture + automated Windows `.msi` / `-setup.exe` release builds.

### 6. Embedded Full-Dark-Mode Mobile PWA Client
* **Zero App Install:** Served directly from the desktop host over your HTTPS tunnel (~64 KB gzipped Vue 3 + Tailwind CSS v4 bundle) with installable PWA manifest & icons.
* **Studio Phone Console:** KaraoCraft-style uppercase auto-hyphen passcode (`XXXX-XXXX`), Tap-to-Mute / Push-to-Talk giant ring, live 60 fps canvas VU meter, Bluetooth HFP/SCO narrowband mic warning, single-metric **`WebRTC / RTT / Jitter / Buffer`** tiles with `(i)` explainer popovers, Screen Wake Lock, and an OLED burn-in saver overlay.

---

## 📦 Download & Install (macOS Apple Silicon)

1. Download **`AirMic_2.1.1_aarch64.dmg`** from [GitHub Releases](https://github.com/hubert17/AirMic-Sink/releases), open it, and drag **AirMic.app** into your **`/Applications`** folder.

> [!IMPORTANT]
> **macOS Gatekeeper Notice (Required Once Before First Launch)**
>
> Because `AirMic.app` is currently distributed without a paid Apple Developer ID notarization, macOS Gatekeeper may block the app after downloading via a browser with *"AirMic is damaged and can't be opened. You should move it to the Trash."*
>
> Run this command **once** in **Terminal** to clear the quarantine attribute:
> ```bash
> xattr -cr /Applications/AirMic.app
> ```

2. **One-Click Virtual Audio Driver Setup (`BlackHole 2ch`):**
   Launch **AirMic.app**. If **BlackHole 2ch** is missing, click **Install BlackHole 2ch** in the setup banner (or install manually via `brew install --cask blackhole-2ch`), then click **Rescan**.
3. **Wire Your Cloudflare Tunnel (`cloudflared`):**
   * **Built-in Token (Easiest Persistent URL):** Open **Pair / Tunnel** → **Built-in Token**, paste any Cloudflare Zero Trust install/run command or raw token, and click **Start Tunnel** (AirMic auto-downloads & verifies `cloudflared` on first run; point your Cloudflare Zero Trust Public Hostname ingress to **`http://127.0.0.1:8443`**).
   * **Quick Tunnel (Zero Account):** Open **Pair / Tunnel** → **Quick Tunnel** → **Start Quick Tunnel** for an instant temporary `https://*.trycloudflare.com` URL.
   * **External (OrbStack / Docker `cloudflared`):** Point your public hostname ingress to **`http://host.docker.internal:8443`** *(enable `Bind 0.0.0.0` in **Pair / Tunnel** if your container network bridge does not forward loopback)* and paste your public **`https://...`** tunnel URL → **Save & Apply**.
4. **Verify Sink & Configure Teams / Zoom:**
   * Click **440 Hz Sink Test** in `AirMic.app`, open Teams/Zoom → Audio Settings → select **BlackHole 2ch** as **Microphone**, and confirm a clean test tone before turning the test off.
   * *(Optional 2-way return audio)* Select a second virtual bus (e.g., **VB-Cable** or **BlackHole 16ch**) under **Return Audio Capture**, and select that same device as **Speaker** in Teams/Zoom.
5. **Pair Your Phone:**
   Use **Copy Link** or **Show QR** right on the live tunnel banner below the header (or open **Pair / Tunnel**) to scan the QR code on your phone—your passcode auto-fills from the `#key=` fragment—then tap **Start Audio Stream**.

---

## 📦 Download & Install (Windows 11 `x64` & `ARM64`)

1. Download the installer from [GitHub Releases](https://github.com/hubert17/AirMic-Sink/releases):
   * **Windows 11 x64:** `AirMic_*_x64_en-US.msi` or `AirMic_*_x64-setup.exe`
   * **Windows 11 ARM64 (Snapdragon / Copilot+ PC):** `AirMic_*_arm64-setup.exe`
2. **Install Virtual Mic Driver (`VB-Audio Virtual Cable`):**
   Download **VB-Cable** from [`https://vb-audio.com/Cable/`](https://vb-audio.com/Cable/) (or click **Download VB-Cable** in AirMic's setup banner), extract the ZIP, and run **`VBCABLE_Setup_x64.exe`** (or **`VBCABLE_Setup.exe`**) **as Administrator**, then click **Rescan**.
3. **Wire Your Cloudflare Tunnel (`cloudflared`):**
   * **Built-in Token or Quick Tunnel (Recommended):** Open **Pair / Tunnel**, pick **Built-in Token** (paste any Cloudflare install/run command or token, with Zero Trust ingress pointed to **`http://127.0.0.1:8443`**) or **Quick Tunnel** (`*.trycloudflare.com`), and click **Start Tunnel**—AirMic automatically downloads, SHA-256 verifies, and manages `cloudflared.exe` as a hidden sidecar.
   * **External `cloudflared`:** Point native `cloudflared` to **`http://127.0.0.1:8443`** (or Docker Desktop to **`http://host.docker.internal:8443`**), paste your public **`https://...`** URL in **Pair / Tunnel** → **Save & Apply**.
4. **Verify Sink & Configure Teams / Zoom / Discord:**
   * Click **440 Hz Sink Test** in `AirMic`, open Teams/Zoom → Audio Settings → select **`CABLE Output (VB-Audio Virtual Cable)`** as **Microphone**, and confirm a clean test tone before turning the test off.
   * *(Optional driverless 2-way return audio)* Under **Return Audio Capture** in AirMic, select **`Default System Output (WASAPI Loopback)`**—Windows captures speaker audio directly without needing a second virtual cable.
5. **Pair Your Phone:**
   Click **Show QR** or **Copy Link** on the live tunnel banner (or open **Pair / Tunnel**), scan the QR code on your phone, and tap **Start Audio Stream** (`Ctrl+Alt+M` toggles global mute).

### Optional: Cloudflare Realtime TURN Setup (Same-Wi-Fi & Strict Hotel Firewalls)

Direct peer-to-peer UDP via STUN works on most remote networks with zero relay. Enable **Cloudflare Realtime TURN** (**1,000 GB/month free**; ~45,000 hours of 48 kbps voice) if you want automatic fallback for **home Wi-Fi routers without NAT loopback** (same-LAN phone + host) or **strict hotel/corporate firewalls** that use Symmetric NAT or block UDP. Direct P2P is still preferred automatically whenever a direct path succeeds.

1. Open the [Cloudflare Dashboard](https://dash.cloudflare.com/?to=/:account/realtime/turn/overview) and select your account.
2. Go to **Build → Realtime → TURN Server** *(if prompted, activate Realtime billing once — the first 1,000 GB/month is free)*.
3. Click **Create**, name your TURN Server app (e.g., `AirMic`), and confirm.
4. In AirMic's **TURN Traversal Fallback** card, check **Enable TURN Relay Fallback**, select **Cloudflare Realtime TURN**, paste your **TURN Token ID** and **API Token**, and click **Save TURN Config**.

> [!NOTE]
> Cloudflare only displays the **API Token** once at creation. If you lose it later, delete the TURN Server app in **Build → Realtime → TURN Server** and create a new one.

---

## 🛠️ Development & Verification Blueprint

### System Requirements & Prerequisites

| Requirement | Purpose | Installation |
| :--- | :--- | :--- |
| **macOS / Windows 11** | Desktop Host OS | Apple Silicon (`arm64`) macOS 12.0+ or Windows 11 (`x64` / `ARM64`) |
| **Node.js** | Frontend tooling & Tauri CLI | `v22.x`+ (`brew install node` / `winget install OpenJS.NodeJS.LTS`) |
| **Rust & Cargo** | Audio/WebRTC/Axum backend (Edition 2024) | `rustup` stable toolchain |
| **CMake** | Native build for bundled `opusic-sys` OSCE | `brew install cmake` / `winget install Kitware.CMake` |
| **LLVM / Clang** *(Win ARM64)* | Required by `ring` on `aarch64-pc-windows-msvc` | `winget install LLVM.LLVM` *(or VS C++ Clang tools)* |
| **Virtual Audio Bus** | Virtual mic injection (+ optional macOS return bus) | macOS: `brew install --cask blackhole-2ch` · Windows: [VB-Cable](https://vb-audio.com/Cable/) |

### Local Commands

```bash
# 1. Install frontend dependencies
npm install

# 2. Run desktop Tauri window + Vite HMR dev server (proxies /ws, /api, /healthz -> 127.0.0.1:8443)
npm run tauri dev

# 3. Run frontend unit tests & build embedded web client into dist/
npm run test
npm run build

# 4. Lint & test the full Rust workspace (requires dist/ generated by npm run build)
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace

# 5. Build standalone installers
# macOS Apple Silicon (.app / .dmg):
npm run tauri build -- --target aarch64-apple-darwin --bundles app
# Windows 11 ARM64 (-setup.exe — run inside VS 2022 ARM64 Developer Prompt / vcvarsarm64):
npm run tauri build -- --target aarch64-pc-windows-msvc --bundles nsis
# Windows 11 x64 (.msi & -setup.exe):
npm run tauri build -- --target x86_64-pc-windows-msvc
```

---

## 📄 License

MIT © 2026 [hubert17 (Gabs)](LICENSE)
