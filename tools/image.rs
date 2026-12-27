use anyhow::{ensure, Context, Result};
use object::{Object, ObjectSection};
use std::{fs, path::Path};

fn pack(path: &Path, sections: &[&str]) -> Result<Vec<u8>> {
    let bytes = fs::read(path).with_context(|| format!("Reading {}", path.display()))?;
    let elf = object::File::parse(bytes.as_slice())?;
    ensure!(
        elf.architecture() == object::Architecture::Xtensa && elf.is_little_endian(),
        "Expected Xtensa ELF"
    );
    for section in elf.sections() {
        if let object::SectionFlags::Elf { sh_flags } = section.flags() {
            if sh_flags & u64::from(object::elf::SHF_ALLOC) != 0 && !section.data()?.is_empty() {
                let name = section.name()?;
                ensure!(sections.contains(&name), "Unpacked loadable section {name}");
            }
        }
    }
    let mut image = vec![0xe9, u8::try_from(sections.len())?, 2, 0x40];
    image.extend(u32::try_from(elf.entry())?.to_le_bytes());
    let mut checksum = 0xef;
    for name in sections {
        let section = elf
            .section_by_name(name)
            .with_context(|| format!("Missing {name}"))?;
        let data = section.data()?;
        image.extend(u32::try_from(section.address())?.to_le_bytes());
        let padded = data.len().next_multiple_of(4);
        image.extend(u32::try_from(padded)?.to_le_bytes());
        image.extend(data);
        image.resize(image.len() + padded - data.len(), 0);
        for byte in data {
            checksum ^= byte;
        }
    }
    image.resize(image.len() + 15 - image.len() % 16, 0);
    image.push(checksum);
    Ok(image)
}

fn crc(data: &[u8]) -> u32 {
    let mut value = u32::MAX;
    for byte in data {
        value ^= u32::from(*byte) << 24;
        for _ in 0..8 {
            let high = value & 0x80000000 != 0;
            value <<= 1;
            if high {
                value ^= 0x04c11db7;
            }
        }
    }
    value
}

pub(super) fn assemble(boot: &Path, app: &Path) -> Result<Vec<u8>> {
    let mut image = pack(boot, &[".text", ".rodata"])?;
    ensure!(image.len() <= 4096, "Bootloader exceeds one flash sector");
    image.resize(4096, 0xaa);
    image.extend(pack(app, &[".irom0.text", ".text", ".data", ".rodata"])?);
    ensure!(
        image.get(4104..4108) == Some(0x40201010u32.to_le_bytes().as_slice()),
        "Unexpected flash mapping"
    );
    // eboot computes its CRC with both metadata words cleared after segment checksums.
    ensure!(
        image.get(4112..4120) == Some(&[0; 8]),
        "Missing reserved eboot words"
    );
    let size = u32::try_from(image.len())?;
    let checksum = crc(&image);
    image
        .get_mut(4112..4116)
        .context("No length word")?
        .copy_from_slice(&size.to_le_bytes());
    image
        .get_mut(4116..4120)
        .context("No CRC word")?
        .copy_from_slice(&checksum.to_le_bytes());
    Ok(image)
}

fn word(bytes: &[u8], offset: usize) -> Result<u32> {
    let data = bytes
        .get(offset..offset + 4)
        .context("Missing image word")?;
    Ok(u32::from_le_bytes(data.try_into()?))
}

fn validate_segments(bytes: &[u8], start: usize) -> Result<usize> {
    let header = bytes.get(start..start + 8).context("Truncated image")?;
    let [0xe9, count, ..] = header else {
        anyhow::bail!("Bad firmware header")
    };
    ensure!(*count > 0, "Empty firmware");
    let mut sum = 0xef;
    let mut offset = start + 8;
    for _ in 0..*count {
        let size = usize::try_from(word(bytes, offset + 4)?)?;
        ensure!(size.is_multiple_of(4), "Unaligned flash segment");
        offset += 8;
        let end = offset.checked_add(size).context("Segment overflow")?;
        for b in bytes.get(offset..end).context("Truncated payload")? {
            sum ^= b;
        }
        offset = end;
    }
    let end = (offset / 16 + 1) * 16;
    ensure!(bytes.get(end - 1) == Some(&sum), "Invalid segment checksum");
    Ok(end)
}

pub(super) fn validate(bytes: &[u8]) -> Result<()> {
    ensure!(bytes.len() <= 1048576, "Oversized image");
    let end = validate_segments(bytes, 0)?;
    ensure!(
        end <= 4096 && usize::try_from(word(bytes, 4112)?)? == bytes.len(),
        "Bad eboot layout"
    );
    let mut original = bytes.to_vec();
    original
        .get_mut(4112..4120)
        .context("Missing eboot metadata")?
        .fill(0);
    ensure!(
        validate_segments(&original, 4096)? == bytes.len(),
        "Invalid application size"
    );
    ensure!(crc(&original) == word(bytes, 4116)?, "Image CRC mismatch");
    Ok(())
}
#[cfg(test)]
mod tests {
    #[test]
    fn rejects_corrupt_and_truncated_segments() {
        let mut bytes = vec![0u8; 32];
        bytes[0] = 0xe9;
        bytes[1] = 1;
        bytes[12] = 4;
        bytes[31] = 0xef;
        assert_eq!(super::validate_segments(&bytes, 0).unwrap(), bytes.len());
        assert!(super::validate(&bytes).is_err());
        assert!(super::validate_segments(&bytes[..16], 0).is_err());
        bytes[12] = 3;
        assert!(super::validate_segments(&bytes, 0).is_err());
        bytes[12] = 4;
        bytes[16] = 1;
        assert!(super::validate_segments(&bytes, 0).is_err());
    }

    #[test]
    fn matches_crc32_mpeg2_check_value() {
        assert_eq!(super::crc(b"123456789"), 0x0376e6e7);
    }
}
