use crate::led::ErrorCode;
use crate::sdk;
use core::ptr::{addr_of_mut, copy_nonoverlapping};

// BearSSL 3.1.2 SDK ABI. The engine is the first field of the client.
#[repr(C, align(8))]
struct Client {
    prefix: [u8; 1348],
    min_version: u16,
    max_version: u16,
    suffix: [u8; 2056],
}
#[repr(C, align(8))]
struct Verifier {
    prefix: [u8; 296],
    days: u32,
    seconds: u32,
    suffix: [u8; 2760],
}
#[derive(Clone, Copy)]
#[repr(C)]
struct Bytes {
    ptr: *const u8,
    len: usize,
}
impl Bytes {
    const fn new(data: &'static [u8]) -> Self {
        Self {
            ptr: data.as_ptr(),
            len: data.len(),
        }
    }
}
#[repr(C)]
union Key {
    rsa: [Bytes; 2],
    ec: Ec,
}
#[derive(Clone, Copy)]
#[repr(C)]
struct Ec {
    curve: i32,
    point: Bytes,
}
#[repr(C)]
pub struct Anchor {
    dn: Bytes,
    flags: u32,
    kind: u8,
    key: Key,
}
// SAFETY: all pointers refer to immutable static certificate data.
unsafe impl Sync for Anchor {}
impl Anchor {
    const fn rsa(dn: &'static [u8], n: &'static [u8], e: &'static [u8]) -> Self {
        Self {
            dn: Bytes::new(dn),
            flags: 1,
            kind: 1,
            key: Key {
                rsa: [Bytes::new(n), Bytes::new(e)],
            },
        }
    }
    const fn ec(dn: &'static [u8], curve: i32, point: &'static [u8]) -> Self {
        Self {
            dn: Bytes::new(dn),
            flags: 1,
            kind: 2,
            key: Key {
                ec: Ec {
                    curve,
                    point: Bytes::new(point),
                },
            },
        }
    }
}
const _: [(); 32] = [(); core::mem::size_of::<Anchor>()];
include!(env!("MONITOR_SETTINGS"));

extern "C" {
    fn br_ssl_client_init_full(
        c: *mut Client,
        x: *mut Verifier,
        roots: *const Anchor,
        count: usize,
    );
    fn br_ssl_engine_set_buffer(c: *mut Client, buf: *mut u8, len: usize, bidi: i32);
    fn br_ssl_engine_inject_entropy(c: *mut Client, src: *const u8, len: usize);
    fn br_ssl_client_reset(c: *mut Client, host: *const u8, resume: i32) -> i32;
    fn br_ssl_engine_current_state(c: *mut Client) -> u32;
    fn br_ssl_engine_sendrec_buf(c: *mut Client, len: *mut usize) -> *const u8;
    fn br_ssl_engine_sendrec_ack(c: *mut Client, len: usize);
    fn br_ssl_engine_recvrec_buf(c: *mut Client, len: *mut usize) -> *mut u8;
    fn br_ssl_engine_recvrec_ack(c: *mut Client, len: usize);
    fn br_ssl_engine_sendapp_buf(c: *mut Client, len: *mut usize) -> *mut u8;
    fn br_ssl_engine_sendapp_ack(c: *mut Client, len: usize);
    fn br_ssl_engine_flush(c: *mut Client, force: i32);
    fn br_ssl_engine_recvapp_buf(c: *mut Client, len: *mut usize) -> *const u8;
    fn br_ssl_engine_recvapp_ack(c: *mut Client, len: usize);
}

const _: [(); 3408] = [(); core::mem::size_of::<Client>()];
const _: [(); 3064] = [(); core::mem::size_of::<Verifier>()];

const CLOSED: u32 = 1;
const SEND_RECORD: u32 = 2;
const RECEIVE_RECORD: u32 = 4;
const SEND_APPLICATION: u32 = 8;
const RECEIVE_APPLICATION: u32 = 16;
const BUFFER_SIZE: usize = 16384 + 325;
static mut CLIENT: core::mem::MaybeUninit<Client> = core::mem::MaybeUninit::uninit();
static mut VERIFIER: core::mem::MaybeUninit<Verifier> = core::mem::MaybeUninit::uninit();
static mut BUFFER: [u8; BUFFER_SIZE] = [0; BUFFER_SIZE];

// SAFETY: the sole SDK timer owns these buffers. No TCP callback calls BearSSL.
pub unsafe fn start(now: u32) -> bool {
    let mut seed = [0u8; 32];
    if sdk::os_get_random(seed.as_mut_ptr(), seed.len()) != 0 {
        return false;
    }
    let c = addr_of_mut!(CLIENT).cast::<Client>();
    let x = addr_of_mut!(VERIFIER).cast::<Verifier>();
    br_ssl_client_init_full(c, x, ROOTS.as_ptr(), ROOTS.len());
    (*c).min_version = 0x0303;
    (*c).max_version = 0x0303;
    (*x).days = 719528 + now / 86400;
    (*x).seconds = now % 86400;
    br_ssl_engine_set_buffer(c, addr_of_mut!(BUFFER).cast(), BUFFER_SIZE, 0);
    br_ssl_engine_inject_entropy(c, seed.as_ptr(), seed.len());
    br_ssl_client_reset(c, HOST.as_ptr(), 0) == 1
}

pub enum Step {
    Progress,
    Wait,
    Complete,
    Failed(ErrorCode),
}

pub struct Exchange {
    pub incoming: *mut sdk::Pbuf,
    pub offset: u16,
    sent: bool,
    status: crate::protocol::Status,
}
impl Exchange {
    pub const NEW: Self = Self {
        incoming: core::ptr::null_mut(),
        offset: 0,
        sent: false,
        status: crate::protocol::Status::NEW,
    };

    pub fn has_response(&self) -> bool {
        self.sent && self.status.started()
    }

    // SAFETY: each engine buffer remains valid until its matching acknowledgement.
    pub unsafe fn advance(&mut self, pcb: sdk::Pcb) -> Step {
        let c = addr_of_mut!(CLIENT).cast::<Client>();
        let state = br_ssl_engine_current_state(c);
        let mut len = 0;
        if state & CLOSED != 0 {
            return Step::Failed(ErrorCode::Tls);
        }
        if state & SEND_RECORD != 0 {
            let record = br_ssl_engine_sendrec_buf(c, &mut len);
            let chunk = len.min(536) as u16;
            match sdk::tcp_write(pcb, record, chunk, 1) {
                -1 => return Step::Wait,
                0 => br_ssl_engine_sendrec_ack(c, chunk as usize),
                _ => return Step::Failed(ErrorCode::Tcp),
            }
            if sdk::tcp_output(pcb) != 0 {
                return Step::Failed(ErrorCode::Tcp);
            }
        } else if state & RECEIVE_APPLICATION != 0 {
            let data = br_ssl_engine_recvapp_buf(c, &mut len);
            let outcome = self.status.read(core::slice::from_raw_parts(data, len));
            br_ssl_engine_recvapp_ack(c, len);
            if let Some(ok) = outcome {
                return if ok && self.sent {
                    Step::Complete
                } else {
                    Step::Failed(ErrorCode::Http)
                };
            }
        } else if !self.sent && state & SEND_APPLICATION != 0 {
            let dest = br_ssl_engine_sendapp_buf(c, &mut len);
            if len < REQUEST.len() {
                return Step::Failed(ErrorCode::Tls);
            }
            copy_nonoverlapping(REQUEST.as_ptr(), dest, REQUEST.len());
            br_ssl_engine_sendapp_ack(c, REQUEST.len());
            br_ssl_engine_flush(c, 0);
            self.sent = true;
        } else if state & RECEIVE_RECORD != 0 && !self.incoming.is_null() {
            let dest = br_ssl_engine_recvrec_buf(c, &mut len);
            let count = sdk::pbuf_copy_partial(self.incoming, dest, len as u16, self.offset);
            if count == 0 {
                return Step::Failed(ErrorCode::Tcp);
            }
            self.offset += count;
            if self.offset == (*self.incoming).total {
                sdk::pbuf_free(self.incoming);
                self.incoming = core::ptr::null_mut();
                // Reopen the receive window only after releasing the whole chain.
                sdk::tcp_recved(pcb, self.offset);
                self.offset = 0;
            }

            br_ssl_engine_recvrec_ack(c, count as usize);
        } else {
            return Step::Wait;
        }
        Step::Progress
    }
}

// BearSSL's ESP8266 port stores tables in flash, which only supports aligned word loads.
unsafe fn program_byte(source: *const u8) -> u8 {
    let position = source as usize;
    if position < 0x40200000 {
        return source.read();
    }
    let word = core::ptr::read_volatile((position & !3) as *const u32);
    (word >> ((position & 3) * 8)) as u8
}

#[no_mangle]
unsafe extern "C" fn memcpy_P(dst: *mut u8, src: *const u8, len: usize) -> *mut u8 {
    // SAFETY: BearSSL passes non-overlapping ranges valid for len bytes.
    for index in 0..len {
        dst.add(index).write(program_byte(src.add(index)));
    }
    dst
}

#[no_mangle]
unsafe extern "C" fn memcmp_P(left: *const u8, right: *const u8, len: usize) -> i32 {
    // SAFETY: both ranges are readable for len bytes by the C ABI contract.
    for index in 0..len {
        let delta =
            i32::from(program_byte(left.add(index))) - i32::from(program_byte(right.add(index)));
        if delta != 0 {
            return delta;
        }
    }
    0
}

#[no_mangle]
extern "C" fn optimistic_yield(_: u32) {
    // SAFETY: feed the SDK watchdog without reentering the cooperative TCP callbacks.
    unsafe {
        sdk::system_soft_wdt_feed();
    }
}
