#![no_std]
mod led;
mod protocol;
mod schedule;
mod sdk;
mod session;
mod tls;
use core::{
    ffi::c_void,
    ptr::{addr_of_mut, null_mut, write_volatile},
};
use led::{ErrorCode, LedState};
use sdk::{Pbuf, Pcb, Timer};
use session::{Action, Phase, Session};

const PARTITIONS: [[u32; 3]; 6] = [
    [1, 0, 4096],
    [2, 4096, 0x6a000],
    [3, 0x81000, 0x6a000],
    [4, 0x3fb000, 4096],
    [5, 0x3fc000, 4096],
    [6, 0x3fd000, 12288],
];

// Official esp_init_data_default_v08.bin from ESP8266_NONOS_SDK 8e1386548cdca53f24e4758b5fc8494791ee060b.
const PHY_INIT_DATA: [u8; 128] = [
    0x05, 0x08, 0x04, 0x02, 0x05, 0x05, 0x05, 0x02, 0x05, 0x00, 0x04, 0x05, 0x05, 0x04, 0x05, 0x05,
    0x04, 0xFE, 0xFD, 0xFF, 0xF0, 0xF0, 0xF0, 0xE0, 0xE0, 0xE0, 0xE1, 0x0A, 0xFF, 0xFF, 0xF8, 0x00,
    0xF8, 0xF8, 0x4E, 0x4A, 0x46, 0x40, 0x3C, 0x38, 0x00, 0x00, 0x01, 0x01, 0x02, 0x03, 0x04, 0x05,
    0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x02, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0xE1, 0x0A, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01, 0x93, 0x43, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
];

#[no_mangle]
pub extern "C" fn user_pre_init() {
    // SAFETY: SDK map 4 uses a 4 MiB chip with two 512 KiB slots.
    unsafe {
        let mut phy = [0u32; 2];
        let read_phy = sdk::spi_flash_read(0x3fc000, phy.as_mut_ptr(), 8);
        if read_phy == 0 && phy[0] == u32::MAX {
            let mut aligned = [0u32; 32];
            core::ptr::copy_nonoverlapping(
                PHY_INIT_DATA.as_ptr(),
                aligned.as_mut_ptr().cast::<u8>(),
                PHY_INIT_DATA.len(),
            );
            let e = sdk::spi_flash_erase_sector(0x3fc);
            let w = sdk::spi_flash_write(0x3fc000, aligned.as_ptr(), PHY_INIT_DATA.len() as u32);
            sdk::ets_printf(b"PHY_INIT e=%d w=%d\r\n\0".as_ptr(), e, w);
        }
        if !sdk::system_partition_table_regist(PARTITIONS.as_ptr(), 6, 4) {
            sdk::system_restart();
        }
    }
}
#[no_mangle]
pub extern "C" fn user_init() {
    // SAFETY: the SDK invokes the callback once after Wi-Fi initialization.
    unsafe {
        sdk::system_init_done_cb(ready);
    }
}

static mut TIMER: Timer = Timer::NEW;
static mut PCB: Pcb = null_mut();
static mut IP: u32 = 0;
static mut SESSION: Session = Session::NEW;
static mut LED: led::Controller = led::Controller::NEW;
static mut WIFI_JOIN_FAILED: bool = false;
static mut RX: tls::Exchange = tls::Exchange::NEW;
static mut EOF: bool = false;
fn led(on: bool) {
    // SAFETY: GPIO2 is wired active-low on the ESP-12E module.
    unsafe {
        write_volatile(
            if on {
                0x60000308 as *mut u32
            } else {
                0x60000304 as *mut u32
            },
            4,
        );
    }
}

fn error_message(code: ErrorCode) -> *const u8 {
    match code {
        ErrorCode::Wifi => b"Heartbeat failed: Wi-Fi\r\n\0".as_ptr(),
        ErrorCode::Dns => b"Heartbeat failed: DNS\r\n\0".as_ptr(),
        ErrorCode::Tcp => b"Heartbeat failed: TCP\r\n\0".as_ptr(),
        ErrorCode::Tls => b"Heartbeat failed: TLS\r\n\0".as_ptr(),
        ErrorCode::Http => b"Heartbeat failed: HTTP\r\n\0".as_ptr(),
        ErrorCode::Timeout => b"Heartbeat failed: Timeout\r\n\0".as_ptr(),
    }
}

fn led_target(session: &Session, online: bool, wifi_error: bool, unix: u32) -> LedState {
    match session.phase() {
        Phase::Pulse => LedState::Success,
        Phase::Dns | Phase::Resolved | Phase::Connecting | Phase::Handshake | Phase::Streaming => {
            LedState::Sending
        }
        Phase::Failed(code) => LedState::Error(code),
        Phase::Idle if wifi_error => LedState::Error(ErrorCode::Wifi),
        Phase::Idle if !online => LedState::WifiConnecting,
        Phase::Idle if unix < session::MIN_UNIX_TIME => LedState::ClockSync,
        Phase::Idle => match session.last_error() {
            Some(code) => LedState::Error(code),
            None => LedState::Idle,
        },
    }
}

// SAFETY: build-time validation bounds both byte strings to the SDK field sizes.
unsafe fn join() -> bool {
    let mut station: sdk::Station = core::mem::zeroed();
    station.rssi = -127;
    station.auth = 3;
    station.secured_only = true;
    station.all_channels = true;
    core::ptr::copy_nonoverlapping(
        tls::SSID.as_ptr(),
        station.ssid.as_mut_ptr(),
        tls::SSID.len(),
    );
    core::ptr::copy_nonoverlapping(
        tls::PASSWORD.as_ptr(),
        station.password.as_mut_ptr(),
        tls::PASSWORD.len(),
    );
    (*addr_of_mut!(SESSION)).joining(sdk::system_get_time());
    sdk::wifi_station_disconnect();
    let started = sdk::wifi_station_set_config_current(&mut station) && sdk::wifi_station_connect();
    WIFI_JOIN_FAILED = !started;
    started
}

extern "C" fn ready() {
    // SAFETY: all state below is confined to the NONOS cooperative event loop.
    unsafe {
        write_volatile(0x60000838 as *mut u32, 0);
        led(false);
        write_volatile(0x60000310 as *mut u32, 4);
        if !sdk::wifi_set_opmode_current(1) || !sdk::sntp_set_timezone(0) {
            sdk::system_restart();
            return;
        }
        if !join() {
            sdk::ets_printf(b"WiFi setup failed\r\n\0".as_ptr());
        }
        sdk::sntp_setservername(0, b"pool.ntp.org\0".as_ptr());
        sdk::sntp_setservername(1, b"time.cloudflare.com\0".as_ptr());
        sdk::sntp_init();
        sdk::ets_timer_setfn(addr_of_mut!(TIMER), tick, null_mut());
        sdk::ets_timer_arm_new(addr_of_mut!(TIMER), 25, true, true);
        sdk::ets_printf(
            b"Ready heap=%u\r\n\0".as_ptr(),
            sdk::system_get_free_heap_size(),
        );
    }
}

extern "C" fn resolved(_: *const u8, address: *const u32, arg: *mut c_void) {
    // SAFETY: lwIP keeps the address valid for this callback only.
    unsafe {
        if (*addr_of_mut!(SESSION)).resolved(arg as usize, !address.is_null()) {
            IP = address.read_unaligned();
        }
    }
}
extern "C" fn connected(_: *mut c_void, pcb: Pcb, error: i32) -> i32 {
    // SAFETY: the active connection is installed before tcp_connect.
    unsafe {
        if pcb == PCB {
            (*addr_of_mut!(SESSION)).connected(error == 0);
        }
    }
    0
}
extern "C" fn failed(_: *mut c_void, _: i32) {
    // SAFETY: lwIP has freed the PCB before invoking this callback.
    unsafe {
        PCB = null_mut();
        (*addr_of_mut!(SESSION)).failed(ErrorCode::Tcp);
    }
}
extern "C" fn receive(_: *mut c_void, pcb: Pcb, p: *mut Pbuf, error: i32) -> i32 {
    // SAFETY: returning ERR_OK transfers the pbuf chain to this session.
    unsafe {
        if p.is_null() {
            EOF = true;
            return 0;
        }
        if pcb != PCB || error != 0 {
            sdk::pbuf_free(p);
            (*addr_of_mut!(SESSION)).failed(ErrorCode::Tcp);
            return 0;
        }
        if RX.incoming.is_null() {
            RX.incoming = p;
        } else if (*RX.incoming).total.checked_add((*p).total).is_some() {
            sdk::pbuf_cat(RX.incoming, p);
        } else {
            sdk::pbuf_free(p);
            (*addr_of_mut!(SESSION)).failed(ErrorCode::Tcp);
        }
    }
    0
}

unsafe fn finish(outcome: Result<(), ErrorCode>) {
    let success = outcome.is_ok();
    if !PCB.is_null() {
        sdk::tcp_err(PCB, None);
        sdk::tcp_recv(PCB, None);
        if !success || sdk::tcp_close(PCB) != 0 {
            sdk::tcp_abort(PCB);
        }
        PCB = null_mut();
    }
    if !RX.incoming.is_null() {
        sdk::pbuf_free(RX.incoming);
    }
    RX = tls::Exchange::NEW;
    EOF = false;
    let now = sdk::system_get_time();
    (*addr_of_mut!(SESSION)).finish(now, outcome);
    match outcome {
        Ok(()) => sdk::ets_printf(b"Heartbeat OK (204)\r\n\0".as_ptr()),
        Err(code) => sdk::ets_printf(error_message(code)),
    }
}

unsafe fn begin(generation: usize) {
    match sdk::dns_gethostbyname(
        tls::HOST.as_ptr(),
        addr_of_mut!(IP),
        resolved,
        generation as *mut c_void,
    ) {
        0 => {
            (*addr_of_mut!(SESSION)).resolved(generation, true);
        }
        -5 => {}
        _ => finish(Err(ErrorCode::Dns)),
    }
}

unsafe fn poll() {
    let now = sdk::system_get_time();
    let wifi_status = sdk::wifi_station_get_connect_status();
    let online = wifi_status == 5;
    if online {
        WIFI_JOIN_FAILED = false;
    }
    let unix = if online {
        sdk::sntp_get_current_timestamp()
    } else {
        0
    };
    match (*addr_of_mut!(SESSION)).poll(now, online, unix) {
        Action::Wait | Action::TurnOff => {}
        Action::Fail(code) => finish(Err(code)),
        Action::Lookup(generation) => begin(generation),
        Action::Join => {
            if !join() {
                sdk::ets_printf(b"WiFi retry failed\r\n\0".as_ptr());
            }
        }
        Action::Connect => {
            PCB = sdk::tcp_new();
            if PCB.is_null() {
                finish(Err(ErrorCode::Tcp));
                return;
            }

            sdk::tcp_err(PCB, Some(failed));
            sdk::tcp_recv(PCB, Some(receive));
            if sdk::tcp_connect(PCB, addr_of_mut!(IP), 443, connected) != 0 {
                finish(Err(ErrorCode::Tcp));
            }
        }
        Action::StartTls => {
            if !tls::start(unix) {
                finish(Err(ErrorCode::Tls));
            }
        }
        Action::Transfer => {
            for _ in 0..12 {
                match (*addr_of_mut!(RX)).advance(PCB) {
                    tls::Step::Progress => {}
                    tls::Step::Wait => {
                        if EOF && RX.incoming.is_null() {
                            let code = if RX.has_response() {
                                ErrorCode::Http
                            } else {
                                ErrorCode::Timeout
                            };
                            finish(Err(code));
                        }
                        break;
                    }
                    tls::Step::Complete => {
                        finish(Ok(()));
                        break;
                    }
                    tls::Step::Failed(code) => {
                        finish(Err(code));
                        break;
                    }
                }
            }
        }
    }
    let wifi_error = WIFI_JOIN_FAILED || matches!(wifi_status, 2 | 3 | 4);
    let target = led_target(&*addr_of_mut!(SESSION), online, wifi_error, unix);
    led((*addr_of_mut!(LED)).update(sdk::system_get_time(), target));
}

extern "C" fn tick(_: *mut c_void) {
    // SAFETY: a single non-interrupt timer owns the protocol state machine.
    unsafe {
        poll();
    }
}
