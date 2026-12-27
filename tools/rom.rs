use anyhow::{bail, ensure, Context, Result};
use std::io::{Read, Write};
use std::time::{Duration, Instant};

const SYNC: u8 = 8;
const BLOCK: usize = 1024;

fn packet(op: u8, data: &[u8], checksum: u8) -> Result<Vec<u8>> {
    let size = u16::try_from(data.len())?;
    let mut raw = vec![0, op];
    raw.extend(size.to_le_bytes());
    raw.extend(u32::from(checksum).to_le_bytes());
    raw.extend(data);
    let mut encoded = vec![0xc0];
    for byte in raw {
        match byte {
            0xc0 => encoded.extend([0xdb, 0xdc]),
            0xdb => encoded.extend([0xdb, 0xdd]),
            value => encoded.push(value),
        }
    }
    encoded.push(0xc0);
    Ok(encoded)
}

#[derive(Default)]
struct Response {
    bytes: Vec<u8>,
    escaped: bool,
}

impl Response {
    fn push(&mut self, byte: u8, op: u8) -> Result<Option<u32>> {
        if self.escaped {
            self.escaped = false;
            self.bytes.push(match byte {
                0xdc => 0xc0,
                0xdd => 0xdb,
                _ => bail!("Invalid SLIP escape"),
            });
        } else if byte == 0xc0 {
            if self.bytes.starts_with(&[1, op]) {
                let [_, _, 2, 0, a, b, c, d, status, error] = self.bytes.as_slice() else {
                    bail!("Invalid ROM response for {op:#x}")
                };
                ensure!(
                    (*status, *error) == (0, 0),
                    "ROM rejected {op:#x}: status {status}, error {error}"
                );
                return Ok(Some(u32::from_le_bytes([*a, *b, *c, *d])));
            }
            self.bytes.clear();
        } else if byte == 0xdb {
            self.escaped = true;
        } else {
            self.bytes.push(byte);
        }
        ensure!(self.bytes.len() <= 4096, "Oversized ROM reply");
        Ok(None)
    }
}

fn command(port: &mut (impl Read + Write), op: u8, data: &[u8], checksum: u8) -> Result<u32> {
    let request = packet(op, data, checksum)?;
    let mut reply = Response::default();
    let mut buffer = [0; 4096];
    let started = Instant::now();
    port.write_all(&request)?;
    while started.elapsed() < Duration::from_secs(18) {
        let count = port.read(&mut buffer)?;
        // Only synchronization may be repeated after an ambiguous timeout.
        if count == 0 && op == SYNC {
            port.write_all(&request)?;
        }
        for byte in buffer.iter().take(count) {
            if let Some(value) = reply.push(*byte, op)? {
                return Ok(value);
            }
        }
    }
    bail!("Timeout waiting for ROM command {op:#x}")
}

pub(super) fn identify(port: &mut (impl Read + Write)) -> Result<()> {
    let mut sync = vec![7, 7, 18, 32];
    sync.extend([0x55; 32]);
    command(port, SYNC, &sync, 0)?;
    let signature = command(port, 10, &0x40001000u32.to_le_bytes(), 0)?;
    ensure!(signature == 0xfff0c101, "Not an ESP8266");
    Ok(())
}

fn words(values: [u32; 4]) -> Vec<u8> {
    values.into_iter().flat_map(u32::to_le_bytes).collect()
}

fn erase_bytes(size: u32) -> u32 {
    // At offset zero the ESP8266 ROM over-erases within the first 16 sectors.
    let sectors = size.div_ceil(4096);
    if sectors < 32 {
        sectors.div_ceil(2) * 4096
    } else {
        (sectors - 16) * 4096
    }
}

pub(super) fn upload(port: &mut (impl Read + Write), data: &[u8]) -> Result<()> {
    let size = u32::try_from(data.len())?;
    ensure!((1..=1048576).contains(&size), "Invalid firmware size");
    let count = size.div_ceil(1024);
    println!("Erasing flash and uploading {size} bytes ({count} blocks)...");
    command(port, 2, &words([erase_bytes(size), count, 1024, 0]), 0).context("Starting flash")?;
    for (index, chunk) in data.chunks(BLOCK).enumerate() {
        let mut block = words([1024, u32::try_from(index)?, 0, 0]);
        block.extend(chunk);
        block.resize(16 + BLOCK, 0xff);
        let checksum = block.iter().skip(16).fold(0xef, |sum, byte| sum ^ byte);
        let number = index + 1;
        command(port, 3, &block, checksum)
            .with_context(|| format!("Writing block {number} of {count}"))?;
        if number == 1 || number % 25 == 0 || number == count as usize {
            let percent = (number * 100) / count as usize;
            println!("Uploaded block {number}/{count} ({percent}%)");
        }
    }
    println!("ESP8266 acknowledged {size} bytes");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{self, Cursor};
    #[derive(Default)]
    struct Device {
        input: Cursor<Vec<u8>>,
        sent: Vec<Vec<u8>>,
    }
    impl Read for Device {
        fn read(&mut self, b: &mut [u8]) -> io::Result<usize> {
            let one = b.first_mut().unwrap();
            self.input.read(std::slice::from_mut(one))
        }
    }
    impl Write for Device {
        fn write(&mut self, b: &[u8]) -> io::Result<usize> {
            self.sent.push(b.to_vec());
            Ok(b.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
    fn response(op: u8, error: u8) -> [u8; 12] {
        [192, 1, op, 2, 0, 0, 0, 0, 0, error, error, 192]
    }
    #[test]
    fn writes_two_blocks_and_escapes_payload() {
        let mut dev = Device {
            input: Cursor::new([response(2, 0), response(3, 0), response(3, 0)].concat()),
            ..Device::default()
        };
        let mut bytes = vec![0; 1025];
        bytes[..2].copy_from_slice(&[192, 219]);
        upload(&mut dev, &bytes).unwrap();
        assert_eq!(dev.sent.len(), 3);
        assert!(dev.sent[1].windows(4).any(|v| v == [219, 220, 219, 221]));
        assert_eq!(&dev.sent[2][13..17], &1u32.to_le_bytes());
        assert_eq!(dev.sent[2][5], 0xef ^ 0xff);
    }
    #[test]
    fn stops_after_rejected_block() {
        let mut dev = Device {
            input: Cursor::new([response(2, 0), response(3, 1)].concat()),
            ..Default::default()
        };
        assert!(upload(&mut dev, &[0; 2048]).is_err());
        assert_eq!(dev.sent.len(), 2);
    }
    #[test]
    fn wrong_chip_fails_before_erase() {
        let mut dev = Device {
            input: Cursor::new([response(8, 0), response(10, 0)].concat()),
            ..Default::default()
        };
        assert!(identify(&mut dev).is_err());
        assert_eq!(dev.sent.len(), 2);
    }
}
