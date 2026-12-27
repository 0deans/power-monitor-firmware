use crate::rom;
use anyhow::{Context, Result};
use serialport::SerialPortType;
use std::{
    fs::{File, OpenOptions},
    io::{self, Read},
    os::windows::{fs::OpenOptionsExt, io::AsRawHandle},
    thread::sleep,
    time::Duration,
};
use windows_sys::Win32::Devices::Communication::{
    EscapeCommFunction, SetCommTimeouts, CLRDTR, CLRRTS, COMMTIMEOUTS, SETDTR, SETRTS,
};

fn open() -> Result<(String, File)> {
    let devices:Vec<_>=serialport::available_ports()?.into_iter().filter(|p|{
        matches!(&p.port_type,SerialPortType::UsbPort(info) if info.vid==0x1a86 && matches!(info.pid,0x7523|0x5523))
    }).collect();
    let [device] = devices.as_slice() else {
        anyhow::bail!("Expected exactly one CH340/341, found {}", devices.len())
    };
    let name = &device.port_name;
    // This adapter rejects SetCommState. Preserve the driver's working 115200 baud configuration.
    let port = OpenOptions::new()
        .read(true)
        .write(true)
        .share_mode(0)
        .open(format!(r"\\.\{name}"))
        .with_context(|| format!("Opening {name}"))?;
    let timeouts = COMMTIMEOUTS {
        ReadIntervalTimeout: 30,
        ReadTotalTimeoutConstant: 300,
        WriteTotalTimeoutConstant: 1500,
        ..Default::default()
    };
    // SAFETY: the file owns the serial handle and timeouts lives through this synchronous call.
    if unsafe { SetCommTimeouts(port.as_raw_handle(), &timeouts) } == 0 {
        return Err(io::Error::last_os_error().into());
    }
    Ok((name.clone(), port))
}

enum Mode {
    Bootloader,
    Application,
}
fn reset(port: &File, mode: Mode) -> Result<()> {
    let line = |op| -> io::Result<()> {
        // SAFETY: the borrowed file keeps the handle open throughout the driver call.
        if unsafe { EscapeCommFunction(port.as_raw_handle(), op) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    };
    line(CLRDTR)?;
    line(SETRTS)?;
    sleep(Duration::from_millis(120));
    if matches!(mode, Mode::Bootloader) {
        line(SETDTR)?;
    }
    line(CLRRTS)?;
    sleep(Duration::from_millis(80));
    line(CLRDTR)?;
    Ok(())
}

pub(super) fn connect(image: Option<&[u8]>) -> Result<()> {
    let (name, mut port) = open()?;
    println!("Connecting to {name}");
    let result = (|| -> Result<()> {
        reset(&port, Mode::Bootloader)?;
        let _discarded = port.read(&mut [0; 4096])?;
        rom::identify(&mut port)?;
        println!("ESP8266 verified on {name}");
        if let Some(bytes) = image {
            rom::upload(&mut port, bytes)?;
        }
        Ok(())
    })();
    let restart = reset(&port, Mode::Application);
    if let Err(error) = restart {
        if let Err(original) = result {
            return Err(original.context(format!("Restart also failed: {error}")));
        }
        return Err(error.context("Restart failed"));
    }
    println!("Board restarted");
    result
}
