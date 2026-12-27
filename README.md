# Power monitor firmware

Rust firmware for the LoLin NodeMCU V3 (ESP8266 ESP-12E, **4 MiB flash**) that sends an authenticated `POST /heartbeat` to the Cloudflare Worker every 60 seconds over TLS 1.2. A missed heartbeat indicates power loss, Wi-Fi/internet loss, or a service failure; the Worker handles Telegram alerts.

## Architecture

The application, SDK bindings, builder, image validator, and serial uploader are written in Rust (`#![no_std]` on device). External native components are pinned and verified by SHA-256 in [tools/bootstrap.rs](tools/bootstrap.rs):

- [Espressif NONOS SDK](https://github.com/espressif/ESP8266_NONOS_SDK/tree/8e1386548cdca53f24e4758b5fc8494791ee060b) — Wi-Fi, lwIP, SNTP
- [ESP8266 3.1.2 release](https://github.com/esp8266/Arduino/releases/tag/3.1.2) — prebuilt `libbearssl.a` and `eboot.elf`
- GCC toolchain archive — `xtensa-lx106-elf-ld.exe` linker only

| Path | Responsibility |
| --- | --- |
| `monitor/device.rs` | GPIO2 control, Wi-Fi/SNTP setup, SDK callbacks, blank `PHY_DATA` init |
| `monitor/sdk.rs` | FFI declarations for NONOS SDK and SPI flash APIs |
| `monitor/led.rs` | Non-blocking LED status patterns and counted error blink codes |
| `monitor/session.rs` | Connection state machine, generation-guarded DNS, timeouts |
| `monitor/schedule.rs` | Retry cadence (60 s on success, 10 s on failure, ≥ 1 s after attempt) |
| `monitor/tls.rs` | BearSSL TLS 1.2 client (16 KiB mono buffer, cert + hostname checks) |
| `monitor/protocol.rs` | Fragment-safe HTTP `204` status parser and wrap-safe `elapsed_ms` |
| `monitor/roots.pem` | 7 trust roots (DigiCert G2/G3, ISRG X1/X2, GTS R1/R3/R4) |
| `tools/build.rs` | Linker script generation, Xtensa cross-compile, `monitor.bin` build |
| `tools/image.rs` | eboot image assembly, segment checksums, CRC-32 validation |
| `tools/settings.rs` | Interactive `cargo configure`, input validation, Rust binding generation |
| `tools/anchors.rs` | Converts `monitor/roots.pem` into BearSSL trust anchor structs |
| `tools/port.rs` / `tools/rom.rs` | Windows CH340/341 serial reset and ESP8266 ROM SLIP uploader |
| `tools/bootstrap.rs` | Pinned download, SHA-256 verification, core/compiler_builtins build |
| `tools/quality.rs` | Formatting, Clippy, tests, and sample image validation |

## Setup (Windows x64)

Requires current stable Rust (MSVC linker), `curl.exe`, and `tar.exe`. Skip `cargo bootstrap` if `.tools/` is already installed.

```powershell
rustup component add rustfmt clippy
cargo fetch --locked
cargo bootstrap
cargo verify
```

Downloads are cached in `target/downloads`. When upgrading the pinned toolchain, move the existing `.tools/` directory aside before running `cargo bootstrap`.

## Configure and flash

Deploy the Worker first. Use a USB data cable and close any serial monitor. Install the [CH340 driver](https://www.wch-ic.com/downloads/CH341SER_EXE.html) if Windows does not expose the COM port.

```powershell
cargo configure
cargo monitor
cargo flash
```

`cargo configure` saves `monitor/local.json` (git-ignored) and validates each input:

| Prompt | Rule |
| --- | --- |
| `Worker hostname (without https://)` | Valid lowercase ASCII domain (≤ 253 bytes, ≥ 2 labels, TLD ≥ 2 chars with a letter; no scheme, path, port, or IP). Example: `monitor.example.com` |
| `2.4 GHz Wi-Fi name` | 1–32 UTF-8 bytes (ESP8266 does not support 5 GHz) |
| `Wi-Fi password` *(hidden)* | 8–63 UTF-8 bytes |
| `Shared device token` *(hidden)* | Exact same 64 lowercase hex `DEVICE_TOKEN` set on the Worker |

Telegram credentials stay on the Worker only. Keep `monitor/local.json`, `target/`, and the flashed board private because compiled firmware images contain recoverable credentials. After rotating `DEVICE_TOKEN`, re-run `cargo configure` and `cargo flash` (reflashing does not securely wipe old sectors).

### Uploader notes

- Expects exactly one CH340/341 USB serial adapter (`VID 1A86`, `PID 7523`/`5523`).
- Some CH340 adapters reject `SetCommState`, so `tools/port.rs` preserves the driver's existing baud rate; the ESP8266 ROM bootloader auto-bauds automatically.
- `cargo flash` prints block progress (`Uploaded block X/Y (Z%)`). Depending on the driver's fixed baud rate, uploading ~324 KB takes roughly **1–3 minutes** — do not unplug until `Board restarted` appears.
- The `"use 9600bps baud rate"` silkscreen on NodeMCU V3 boards applies only to the factory Lua firmware, not this uploader or application.

## Commands

Aliases are defined in [.cargo/config.toml](.cargo/config.toml) (also runnable from Zed's terminal). Plain `cargo build` builds the host tool only.

| Command | Effect |
| --- | --- |
| `cargo bootstrap` | Download, verify, and build the pinned `.tools/` toolchain |
| `cargo configure` | Prompt privately for Worker host, Wi-Fi, and device token → `monitor/local.json` |
| `cargo format` | Format host and device Rust sources |
| `cargo test --locked` | Run host unit tests (no board or credentials required) |
| `cargo verify` | Check format, Clippy (`-Dwarnings`), tests, sample cross-compile, and image validation |
| `cargo sample` | Build `target/monitor/sample.bin` with dummy credentials |
| `cargo monitor` | Build `target/monitor/monitor.bin` from `monitor/local.json` |
| `cargo identify` | Reset board and verify ESP8266 ROM signature without writing flash |
| `cargo flash` | Build, validate, upload `monitor.bin`, and restart the board |

## LED status and error codes

The onboard blue LED (GPIO2, active-low) reports live state and the most recent failure category. Error codes repeat continuously between retries (`150 ms ON / 200 ms OFF` per blink, `1800 ms` pause). Each error completes at least one full blink cycle plus a `400 ms` gap before the next attempt starts; a successful `HTTP 204` preempts any error immediately.

### Status patterns

| Pattern | State | Timing |
| --- | --- | --- |
| Slow blink | Connecting to Wi-Fi | 500 ms ON / 500 ms OFF |
| Double pulse | Wi-Fi connected, waiting for SNTP clock sync | 100 ms ON, 150 ms OFF, 100 ms ON, 1650 ms OFF |
| Rapid blink | Sending heartbeat (DNS, TCP, TLS, HTTP) | 50 ms ON / 50 ms OFF |
| Single solid pulse | Heartbeat accepted (`HTTP 204`) | 300 ms ON, then OFF until next minute |
| Steady OFF | Healthy and idle | OFF |

### Error blink codes

| Blinks + pause | Error | Likely cause |
| --- | --- | --- |
| **1 blink** | Wi-Fi | Wrong password, 5 GHz/missing SSID, join failed, or dropped mid-request |
| **2 blinks** | DNS | Could not resolve the Worker hostname |
| **3 blinks** | TCP | Port 443 unreachable, connection refused/reset, or socket write error |
| **4 blinks** | TLS | Handshake failed, untrusted CA, hostname mismatch, RNG error, or invalid clock |
| **5 blinks** | HTTP | Non-204 status (`401` bad token, `503` missing Worker secrets, `404`/`405`) or malformed response |
| **6 blinks** | Timeout | Exceeded 20 s or closed before an HTTP response arrived |

## Serial diagnostics

The firmware keeps the ESP8266 ROM default UART rate (**`74880` baud**). Key messages:

- `Ready heap=<bytes>` — SDK initialized (`~25 KiB` free heap with full 16 KiB BearSSL buffer)
- `PHY_INIT e=<n> w=<n>` — printed once if sector `0x3fc000` was blank and initialized
- `WiFi setup failed` / `WiFi retry failed` — `wifi_station_set_config_current` or `wifi_station_connect` failed
- `Heartbeat OK (204)` — authenticated request succeeded
- `Heartbeat failed: <Wi-Fi|DNS|TCP|TLS|HTTP|Timeout>` — matches the LED error code

## Implementation invariants

- **Exception vectors**: `tools/build.rs` keeps all 5 Xtensa vectors (`Debug`, `NMI`, `Kernel`, `User`, `Double`) using `KEEP(...)`, `-u _*ExceptionVector`, and stripping the conflicting `PROVIDE ( _*ExceptionVector = ... )` lines from `eagle.rom.addr.v6.ld`. Without this, `--gc-sections` leaves `LONG(0)` vectors and the CPU hangs silently right after boot.
- **Blank `PHY_DATA` sector**: if flash sector `0x3fc000` is `0xFFFFFFFF`, `user_pre_init()` writes the official 128-byte `esp_init_data_default_v08.bin` from the pinned SDK commit so fresh/erased 4 MiB boards boot cleanly.
- **SNTP gating**: `sntp_get_current_timestamp()` is called only while connected to Wi-Fi to avoid pre-connection SDK log spam.
- **ABI & trust roots**: BearSSL and SDK struct offsets depend on the pinned versions; re-verify before upgrading. Re-check `monitor/roots.pem` if the Worker's TLS issuer changes.

## Verification and acceptance

Verified on hardware: boot, `PHY_DATA` initialization, Wi-Fi join, SNTP sync, TLS 1.2 handshake (~25 KiB free heap), and `HTTP 204` heartbeats to the Worker endpoint.

Before relying on the monitor unattended:

1. Test router-off recovery (start offline, restore Wi-Fi/DNS/NTP, confirm automatic recovery; repeat by disconnecting mid-request).
2. Power the board from a wall USB adapter **without battery backup** on the monitored circuit. Warn the group, unplug for over 3 minutes, then reconnect and verify both outage and recovery Telegram alerts and timestamps.
3. Run overnight across multiple 71.5-minute microsecond timer rollovers and check for resets, gaps, or duplicate alerts.
