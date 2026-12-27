use core::ffi::c_void;

pub type Pcb = *mut c_void;
pub type TimerCallback = extern "C" fn(*mut c_void);

#[repr(C)]
pub struct Station {
    pub ssid: [u8; 32],
    pub password: [u8; 64],
    pub channel: u8,
    pub bssid_set: u8,
    pub bssid: [u8; 6],
    pub rssi: i8,
    pub auth: u32,
    pub secured_only: bool,
    pub all_channels: bool,
}

#[repr(C)]
pub struct Pbuf {
    next: *mut Pbuf,
    payload: *mut u8,
    pub total: u16,
}

#[repr(C)]
pub struct Timer([u32; 5]);
impl Timer {
    pub const NEW: Self = Self([0; 5]);
}

const _: [(); 20] = [(); core::mem::size_of::<Timer>()];
const _: [(); 116] = [(); core::mem::size_of::<Station>()];

extern "C" {
    pub fn system_partition_table_regist(table: *const [u32; 3], count: u32, map: u32) -> bool;
    pub fn system_init_done_cb(cb: extern "C" fn());
    pub fn system_get_time() -> u32;
    pub fn system_get_free_heap_size() -> u32;
    pub fn spi_flash_read(src_addr: u32, des_addr: *mut u32, size: u32) -> i32;
    pub fn spi_flash_erase_sector(sec: u32) -> i32;
    pub fn spi_flash_write(des_addr: u32, src_addr: *const u32, size: u32) -> i32;
    pub fn system_restart();
    pub fn system_soft_wdt_feed();
    pub fn wifi_set_opmode_current(mode: u8) -> bool;
    pub fn wifi_station_set_config_current(config: *mut Station) -> bool;
    pub fn wifi_station_connect() -> bool;
    pub fn wifi_station_disconnect() -> bool;
    pub fn wifi_station_get_connect_status() -> u8;
    pub fn ets_timer_setfn(timer: *mut Timer, callback: TimerCallback, arg: *mut c_void);
    pub fn ets_timer_arm_new(timer: *mut Timer, interval: u32, repeat: bool, ms: bool);
    pub fn sntp_set_timezone(zone: i8) -> bool;
    pub fn sntp_setservername(index: u8, name: *const u8);
    pub fn sntp_get_current_timestamp() -> u32;
    pub fn sntp_init();
    pub fn os_get_random(data: *mut u8, len: usize) -> i32;
    pub fn ets_printf(message: *const u8, ...);
    pub fn dns_gethostbyname(
        host: *const u8,
        ip: *mut u32,
        cb: extern "C" fn(*const u8, *const u32, *mut c_void),
        arg: *mut c_void,
    ) -> i32;
    pub fn tcp_new() -> Pcb;
    pub fn tcp_connect(
        pcb: Pcb,
        ip: *const u32,
        port: u16,
        cb: extern "C" fn(*mut c_void, Pcb, i32) -> i32,
    ) -> i32;
    pub fn tcp_recv(pcb: Pcb, cb: Option<extern "C" fn(*mut c_void, Pcb, *mut Pbuf, i32) -> i32>);
    pub fn tcp_err(pcb: Pcb, cb: Option<extern "C" fn(*mut c_void, i32)>);
    pub fn tcp_write(pcb: Pcb, src: *const u8, len: u16, flags: u8) -> i32;
    pub fn tcp_recved(pcb: Pcb, len: u16);
    pub fn tcp_output(pcb: Pcb) -> i32;
    pub fn tcp_abort(pcb: Pcb);
    pub fn tcp_close(pcb: Pcb) -> i32;
    pub fn pbuf_free(p: *mut Pbuf) -> u8;
    pub fn pbuf_copy_partial(p: *mut Pbuf, dst: *mut u8, len: u16, offset: u16) -> u16;
    pub fn pbuf_cat(head: *mut Pbuf, tail: *mut Pbuf);
}
