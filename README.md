# Squirrel NSH

A Surge-inspired native desktop client for **ShadowQUIC**, built in pure Rust with **[Native Shell (NSH)](https://nsh.dev)** (GTK 4 + Pango on Linux, Win32 + Direct2D/DirectWrite on Windows, zero WebView / zero JS VM).

## Highlights

- **Surge-Style Desktop Layout**:
  - **Left Sidebar**: Active profile card, real-time Upload/Download throughput readout & dual-series canvas sparkline, 3-way Outbound Mode selector (`Direct` / `Proxy` / `Rule`), master engine capsule switch, active listener ports, and categorized navigation (`MAIN`, `CONFIGURATION`, `SYSTEM`) with live session & log badges.
  - **Activity Dashboard**: Engine control hero banner, 4 KPI metric cards (Download, Upload, Active TCP/UDP Sessions, Tokio Runtime & Memory), responsive 60-sample dual-area throughput canvas chart, Inbound Listener traffic breakdown, and Outbound QUIC link quality summary.
  - **Policy Groups**: Interactive card grids for `type: selector` policy groups with instant live route switching (`PUT /api/v1/outbounds/{tag}/selection`), color-coded HTTP latency badges (`POST /api/v1/outbounds/{tag}/probe`), and 0-RTT QUIC / JLS SNI / BBR transport telemetry (`RTT`, `MTU`, `Packet Loss %`).
  - **Clients & Sessions**: Searchable TCP/UDP active connections table (`/api/v1/connections`) with TLS/HTTP/QUIC sniffer host tags and a full Session Inspector panel.
  - **Requests & Trace**: Live WebSocket log viewer (`/api/v1/logs`) correlated by `#req_id`, with level & keyword filtering, Pause/Resume snapshot mode, Span & Structured Fields Inspector, and JSONL export.
  - **Rules & DNS**: Syntax-highlighted Lua routing script viewer, interactive live rule editor for `type: custom` router databases (`/api/v1/databases/{tag}/rules`), GeoIP/GeoSite inventory, and DNS server cards.
  - **Profiles**: Multi-profile manager (`~/.local/share/dev.squirrel.nsh`) with Surge-ready templates (`Mixed + Rules`, `TUN + FakeIP`, `Direct Test`), HTTP/HTTPS subscription download, file import/export, `shadowquic` config validation, and a built-in syntax-highlighted YAML code editor (`nsh_base::editor`).
  - **Tools & Admin**: Dual backend architecture (**Embedded ShadowQUIC Core** in-process or **External REST API Controller**), remote ShadowQUIC/SunnyQUIC server user administration (`UserManager`), Light/Dark/System theme tokens (`theme.json`), and cached router DB cleanup.

## Running & Testing (NixOS / Linux)

```bash
# Run headless NSH UI + embedded ShadowQUIC end-to-end tests
nix develop --command cargo test

# Launch the native GTK 4 desktop application
nix develop --command cargo run
```

## Running & Building (Windows)

Windows builds use `nsh-platform-windows` (Win32, Direct2D, DirectWrite), bundle the official **Wintun 0.14.1** runtime directly inside `squirrel-nsh.exe`, compile LuaJIT from source (`plugin-vendored`), and manage OS TUN routes & DNS automatically via the Win32 IP Helper API:

- **MSVC targets (`x86_64-pc-windows-msvc`, `i686-pc-windows-msvc`, `aarch64-pc-windows-msvc`)**: embeds `wintun.dll` in-memory via `tun-rs/wintun-embed` — no external `wintun.dll` file is required at runtime.
- **GNU targets (`x86_64-pc-windows-gnu`)**: embeds `vendor/wintun-0.14.1/*.dll` inside the executable and extracts/preloads it automatically into `%LOCALAPPDATA%\dev.squirrel.nsh\bin\wintun.dll` before starting a TUN inbound.
- **TUN Mode Privileges**: Creating the Wintun adapter and installing OS routes requires running `squirrel-nsh.exe` as Administrator (SOCKS / Mixed profiles work without elevation).

```powershell
# Run tests
cargo test

# Build a self-contained native Windows release binary (bundles wintun.dll)
cargo build --release

# Launch the native Win32/Direct2D desktop application
cargo run --release
```
