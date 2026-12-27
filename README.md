# Power monitor firmware

This project targets the LoLin NodeMCU V3 with an ESP8266 ESP-12E and **4 MiB flash**. It reports to a Cloudflare Worker once per minute. A missed heartbeat can mean power loss, loss of connectivity, or a service failure. The Worker handles Telegram alerts and timestamps.

## Zed workflow

Open this folder in Zed. Run commands from its integrated terminal. Once configured, **`cargo flash`** builds, validates, uploads and restarts the board. The aliases are in `.cargo/config.toml`. Plain `cargo build` builds the host tool only.

For a new Windows x64 installation, use current stable Rust with the MSVC linker, Windows curl and tar. No Python or additional IDE is needed. Skip bootstrap when this version of `.tools` is installed.

~~~sh
rustup component add rustfmt clippy
cargo fetch --locked
cargo bootstrap
cargo verify
~~~

Bootstrap checks SHA-256 digests before unpacking the pinned downloads. If upgrading from an older installation, move the old `.tools` directory aside before running bootstrap. The download cache is in `target/downloads`.

## Configure and upload

Deploy the Worker first. Use its bare hostname (such as `monitor.example.com` or any valid domain), a 2.4 GHz WPA2 network, and the Worker's 64-character lowercase hexadecimal device token. Keep Telegram credentials on the Worker.

~~~sh
cargo configure
cargo monitor
cargo flash
~~~

Configuration saves `monitor/local.json` locally. Keep that file, the entire `target` directory and the board private. Firmware images contain recoverable credentials. After rotating a token, configure and flash again. Reflashing does not securely erase previous credentials.

Use a USB data cable and close serial terminals. The uploader expects one supported CH340/341 on Windows at 115200 baud. See the [CH340 driver](https://www.wch-ic.com/downloads/CH341SER_EXE.html) if needed. Confirm flash capacity and back up any firmware you need before uploading.

| Command | Effect |
| --- | --- |
| `cargo format` | Format the host and device Rust sources |
| `cargo test --locked` | Run host tests without a board or credentials |
| `cargo verify` | Check formatting, run Clippy and tests, cross-compile a sample with warnings denied and validate the image |
| `cargo sample` | Build `target/monitor/sample.bin` with dummy credentials |
| `cargo monitor` | Build `target/monitor/monitor.bin` from local settings without accessing USB |
| `cargo identify` | Reset the board and query the bootloader without writing flash |
| `cargo flash` | Build the configured image, identify the chip, replace the running program and restart |

## LED status and error codes

The onboard blue LED (GPIO2, active-low) reports every connection state and the last failure category. Error codes repeat continuously between retry attempts (`150 ms ON / 200 ms OFF` per blink, followed by a `1800 ms` pause). Every error completes at least one full blink sequence (plus a `400 ms` gap) before the next attempt starts; a successful `HTTP 204` pulse preempts any error immediately.

### Status patterns

| Pattern | State | Timing |
| --- | --- | --- |
| Slow blink | Connecting to Wi-Fi | 500 ms ON / 500 ms OFF |
| Double pulse | Wi-Fi connected, waiting for NTP clock sync | 100 ms ON, 150 ms OFF, 100 ms ON, 1650 ms OFF |
| Rapid blink | Sending heartbeat (DNS, TCP, TLS, HTTP) | 50 ms ON / 50 ms OFF |
| Single solid pulse | Heartbeat accepted (`HTTP 204`) | 300 ms ON, then OFF until next minute |
| Steady OFF | Healthy and idle (waiting for next 60 s interval) | OFF |

### Error blink codes

| Blinks + pause | Error | Likely cause |
| --- | --- | --- |
| **1 blink** | Wi-Fi | Wrong password, 5 GHz/missing SSID, join failed, or Wi-Fi dropped mid-request |
| **2 blinks** | DNS | Could not resolve the Worker hostname |
| **3 blinks** | TCP | Port 443 unreachable, connection refused/reset, or socket write error |
| **4 blinks** | TLS | Handshake failed, untrusted certificate, hostname mismatch, RNG error, or invalid clock |
| **5 blinks** | HTTP | Non-204 response (`401` wrong token, `503` missing Worker secrets, `404`/`405`) or malformed/truncated HTTP response |
| **6 blinks** | Timeout | Request exceeded 20 s or closed before an HTTP response arrived |

The serial console (115200 baud) also prints `Heartbeat OK (204)` or `Heartbeat failed: <category>` on every attempt.

## How it works

The application, SDK bindings, builder and serial uploader are written in Rust. The device uses a pinned Xtensa Rust compiler and native libraries. [Espressif NONOS SDK](https://github.com/espressif/ESP8266_NONOS_SDK/tree/8e1386548cdca53f24e4758b5fc8494791ee060b) provides Wi-Fi, lwIP and SNTP. The build uses only the prebuilt BearSSL library and eboot bootloader from the [ESP8266 3.1.2 release](https://github.com/esp8266/Arduino/releases/tag/3.1.2). Only the Xtensa linker is extracted from the GCC archive.

- `monitor/device.rs` manages GPIO2, Wi-Fi and SDK callbacks. `monitor/sdk.rs` declares the native interfaces.
- `monitor/led.rs` maps runtime states and `ErrorCode` categories to non-blocking LED blink patterns.
- `monitor/session.rs` and `monitor/schedule.rs` handle reconnects, timeouts and retries. Successful attempts target 60 seconds between starts. Failures target 10 seconds with at least one second of delay after an attempt.
- `monitor/tls.rs` waits for a usable clock through the session state machine and uses TLS 1.2 with certificate and hostname checks. `monitor/protocol.rs` checks the HTTP response. An empty authenticated `POST /heartbeat` returning HTTP 204 triggers a 300 ms solid LED pulse.
- `tools/` contains configuration, cross-compilation, image validation and the serial bootloader protocol.

The foreign structure layouts depend on the pinned SDK and BearSSL headers. Recheck field offsets, sizes and callback signatures before upgrading. The selected roots in `monitor/roots.pem` come from the Mozilla bundle distributed with Node.js 26.8.1. Review trust roots when the Worker certificate chain changes, then rebuild and test on hardware.

## Hardware acceptance

Offline checks exercise the shared Rust logic and host tools. They cannot confirm boot, SDK behavior, available RAM during TLS or end-to-end delivery. Before relying on the monitor, perform these checks with a test Worker and group.

1. Confirm repeated HTTP 204 responses and LED pulses about one minute apart. Check that invalid tokens and untrusted certificates never produce a success pulse.
2. Start with the router offline. Restore Wi-Fi, DNS and network time and confirm automatic recovery. Repeat after disconnecting during a request.
3. Power the board from a USB adapter on the monitored circuit without battery backup. Alert group members before testing. Disconnect for longer than the Worker outage threshold, then reconnect. Verify both Telegram events and their timestamps.
4. Run overnight through multiple timer rollovers and check for unexpected resets, gaps and duplicate alerts. Bootloader acknowledgements alone cannot establish operational readiness.
