#![no_std]
mod protocol;
mod schedule;
mod sdk;
mod session;
mod tls;
use core::{
    ffi::c_void,
    ptr::{addr_of_mut, null_mut, write_volatile},
};
use sdk::{Pbuf, Pcb, Timer};
use session::{Action, Session};

const PARTITIONS: [[u32; 3]; 6] = [
    [1, 0, 4096],
    [2, 4096, 0x6a000],
    [3, 0x81000, 0x6a000],
    [4, 0x3fb000, 4096],
    [5, 0x3fc000, 4096],
    [6, 0x3fd000, 12288],
];

#[no_mangle]
pub extern "C" fn user_pre_init() {
    // SAFETY: SDK map 4 uses a 4 MiB chip with two 512 KiB slots.
    unsafe {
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
    sdk::wifi_station_set_config_current(&mut station) && sdk::wifi_station_connect()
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
        (*addr_of_mut!(SESSION)).failed();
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
            (*addr_of_mut!(SESSION)).failed();
            return 0;
        }
        if RX.incoming.is_null() {
            RX.incoming = p;
        } else if (*RX.incoming).total.checked_add((*p).total).is_some() {
            sdk::pbuf_cat(RX.incoming, p);
        } else {
            sdk::pbuf_free(p);
            (*addr_of_mut!(SESSION)).failed();
        }
    }
    0
}

unsafe fn finish(success: bool) {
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
    (*addr_of_mut!(SESSION)).finish(now, success);
    if success {
        led(true);
    } else {
        sdk::ets_printf(b"Heartbeat failed\r\n\0".as_ptr());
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
        _ => finish(false),
    }
}

unsafe fn poll() {
    let now = sdk::system_get_time();
    let online = sdk::wifi_station_get_connect_status() == 5;
    let unix = sdk::sntp_get_current_timestamp();
    match (*addr_of_mut!(SESSION)).poll(now, online, unix) {
        Action::Wait => {}
        Action::Fail => finish(false),
        Action::TurnOff => led(false),
        Action::Lookup(generation) => begin(generation),
        Action::Join => {
            if !join() {
                sdk::ets_printf(b"WiFi retry failed\r\n\0".as_ptr());
            }
        }
        Action::Connect => {
            PCB = sdk::tcp_new();
            if PCB.is_null() {
                finish(false);
                return;
            }

            sdk::tcp_err(PCB, Some(failed));
            sdk::tcp_recv(PCB, Some(receive));
            if sdk::tcp_connect(PCB, addr_of_mut!(IP), 443, connected) != 0 {
                finish(false);
            }
        }
        Action::StartTls => {
            if !tls::start(unix) {
                finish(false);
            }
        }
        Action::Transfer => {
            for _ in 0..12 {
                match (*addr_of_mut!(RX)).advance(PCB) {
                    tls::Step::Progress => {}
                    tls::Step::Wait => {
                        if EOF && RX.incoming.is_null() {
                            finish(false);
                        }
                        break;
                    }
                    tls::Step::Complete(ok) => {
                        finish(ok);
                        break;
                    }
                }
            }
        }
    }
}

extern "C" fn tick(_: *mut c_void) {
    // SAFETY: a single non-interrupt timer owns the protocol state machine.
    unsafe {
        poll();
    }
}
