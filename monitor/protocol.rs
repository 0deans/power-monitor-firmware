#[derive(Clone, Copy)]
pub struct Status {
    matched: usize,
}

impl Status {
    pub const NEW: Self = Self { matched: 0 };

    pub fn started(&self) -> bool {
        self.matched > 0
    }

    pub fn read(&mut self, data: &[u8]) -> Option<bool> {
        const PREFIX: &[u8] = b"HTTP/1.1 204 ";
        for &byte in data {
            let expected = match PREFIX.get(self.matched) {
                Some(&v) => v,
                None => return Some(true),
            };
            if byte != expected && !(self.matched == 7 && byte == b'0') {
                return Some(false);
            }
            self.matched += 1;
            if self.matched == PREFIX.len() {
                return Some(true);
            }
        }
        None
    }
}

pub fn elapsed_ms(start_us: u32, now_us: u32) -> u32 {
    now_us.wrapping_sub(start_us) / 1000
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn accepts_fragmented_success() {
        let mut status = Status::NEW;
        assert_eq!(status.read(b"HTTP/1."), None);
        assert_eq!(status.read(b"1 204 No Content\r\n"), Some(true));
    }
    #[test]
    fn rejects_failed_or_malformed_status() {
        for input in [
            "HTTP/1.1 401 Unauthorized",
            "HTTP/1.1 2040 ",
            "HTTP/1.1 503 ",
            "HTTP/1.2 204 ",
        ] {
            let mut status = Status::NEW;
            assert_eq!(status.read(input.as_bytes()), Some(false));
        }
    }
    #[test]
    fn uptime_wrap_preserves_interval() {
        assert_eq!(elapsed_ms(u32::MAX - 499, 500), 1);
    }
}
