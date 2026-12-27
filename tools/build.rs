mod anchors;
mod bootstrap;
mod image;
mod port;
mod quality;
mod rom;
mod settings;

use anyhow::{bail, ensure, Context, Result};
use settings::Settings;
use std::{
    env, fs,
    path::{Path, PathBuf},
    process::Command,
};

const SDK: &str = ".tools/ESP8266_NONOS_SDK-8e1386548cdca53f24e4758b5fc8494791ee060b";
const TLS_SDK: &str = ".tools/esp8266-3.1.2";
const GCC: &str = ".tools/gcc/xtensa-lx106-elf";
const OUTPUT: &str = "target/monitor";

fn run(command: &mut Command) -> Result<()> {
    let program = command.get_program().to_string_lossy().into_owned();
    let status = command
        .status()
        .with_context(|| format!("Starting {program}"))?;
    ensure!(status.success(), "{program} failed with {status}");
    Ok(())
}

fn linker_script(output: &Path) -> Result<PathBuf> {
    let template = fs::read_to_string(format!("{SDK}/ld/eagle.app.v6.ld"))?;
    let rom_addrs: String = fs::read_to_string(format!("{SDK}/ld/eagle.rom.addr.v6.ld"))?
        .lines()
        .filter(|line| !line.contains("ExceptionVector"))
        .map(|line| format!("{line}\n"))
        .collect();
    // eboot expects the first application segment at 0x1010 with two CRC metadata words.
    let script = template
        .replace("0x40210000", "0x40201010")
        .replace("0x5C000", "0x69FF0")
        .replace("ENTRY(call_user_start1)", "ENTRY(call_user_start)")
        .replace("*(.UserEnter.text)", "KEEP(*(.UserEnter.text))")
        .replace(
            "*(.DebugExceptionVector.text)",
            "KEEP(*(.DebugExceptionVector.text))",
        )
        .replace(
            "*(.NMIExceptionVector.text)",
            "KEEP(*(.NMIExceptionVector.text))",
        )
        .replace(
            "*(.KernelExceptionVector.text)",
            "KEEP(*(.KernelExceptionVector.text))",
        )
        .replace(
            "*(.UserExceptionVector.text)",
            "KEEP(*(.UserExceptionVector.text))",
        )
        .replace(
            "*(.DoubleExceptionVector.text)",
            "KEEP(*(.DoubleExceptionVector.text))",
        )
        .replace("*(.entry.text)", "KEEP(*(.entry.text))")
        .replace("INCLUDE \"../ld/eagle.rom.addr.v6.ld\"", &rom_addrs)
        .replace(
            "_irom0_text_start = ABSOLUTE(.);",
            r#"_irom0_text_start = ABSOLUTE(.);
        LONG(0) LONG(0)
        *(.irom.text.* .irom0.text.*)
        *monitor.o(.literal .text .literal.* .text.*)
        *libbearssl.a:(.literal .text .literal.* .text.*)
        *libgcc.a:(.literal .text .literal.* .text.*)
        *libc.a:(.literal .text .literal.* .text.*)"#,
        );
    ensure!(
        script.contains("LONG(0) LONG(0)")
            && script.contains("0x40201010")
            && script.contains("KEEP(*(.UserExceptionVector.text))")
            && script.contains("KEEP(*(.NMIExceptionVector.text))")
            && !script.contains("PROVIDE ( _UserExceptionVector"),
        "Unexpected SDK linker layout"
    );
    let path = output.join("monitor.ld");
    fs::write(&path, script)?;
    Ok(path)
}

fn link(output: &Path) -> Result<PathBuf> {
    let elf = output.join("monitor.elf");
    let script = linker_script(output)?;
    run(Command::new(format!("{GCC}/bin/xtensa-lx106-elf-ld.exe"))
        .args([
            "-static",
            "--gc-sections",
            "-u",
            "call_user_start",
            "-u",
            "user_init",
            "-u",
            "user_pre_init",
            "-u",
            "_DebugExceptionVector",
            "-u",
            "_NMIExceptionVector",
            "-u",
            "_KernelExceptionVector",
            "-u",
            "_UserExceptionVector",
            "-u",
            "_DoubleExceptionVector",
        ])
        .args([
            format!("-L{SDK}/lib"),
            format!("-L{TLS_SDK}/tools/sdk/lib"),
            format!("-Map={OUTPUT}/monitor.map"),
        ])
        .arg("-T")
        .arg(script)
        .arg("-o")
        .arg(&elf)
        .arg("--start-group")
        .arg(output.join("monitor.o"))
        .args([
            "-lhal",
            "-lphy",
            "-lpp",
            "-lnet80211",
            "-llwip",
            "-lwpa",
            "-lcrypto",
            "-lmain",
            "-lwps",
            "-lbearssl",
            "-lc",
            "-lgcc",
            "--end-group",
        ]))?;
    Ok(elf)
}

fn monitor(settings: Settings, name: &str) -> Result<Vec<u8>> {
    let bindings = settings.bindings()?;
    let output = Path::new(OUTPUT);
    fs::create_dir_all(output)?;
    let lock = fs::File::create(output.join("build.lock"))?;
    lock.try_lock().context("Another monitor build is active")?;
    let mut config = tempfile::Builder::new().suffix(".rs").tempfile_in(output)?;
    use std::io::Write;
    config.write_all(bindings.as_bytes())?;
    run(Command::new(".tools/esp/bin/rustc.exe")
        .env("MONITOR_SETTINGS", config.path().canonicalize()?)
        .args([
            "--edition",
            "2021",
            "--target",
            "xtensa-esp8266-none-elf",
            "-C",
            "opt-level=s",
            "-Dwarnings",
            "-C",
            "panic=abort",
            "-C",
            "codegen-units=1",
            "-L",
            ".tools",
            "--crate-type=lib",
            "--emit=obj",
            "monitor/device.rs",
            "-o",
        ])
        .arg(output.join("monitor.o")))?;
    config.close()?;
    let elf = link(output)?;
    let boot = Path::new(TLS_SDK).join("bootloaders/eboot/eboot.elf");
    let bytes = image::assemble(&boot, &elf)?;
    image::validate(&bytes)?;
    fs::write(output.join(name), &bytes)?;
    println!("Built {name} ({} bytes)", bytes.len());
    Ok(bytes)
}
fn main() -> Result<()> {
    env::set_current_dir(env!("CARGO_MANIFEST_DIR"))?;
    let mut args = env::args_os().skip(1);
    let arg = args.next().context("Specify a firmware command")?;
    ensure!(args.next().is_none(), "Unexpected extra argument");
    let action = arg.to_str().context("Invalid command")?;
    let bytes = match action {
        "identify" => return port::connect(None),
        "configure" => return settings::configure(),
        "bootstrap" => return bootstrap::bootstrap(),
        "verify" => return quality::verify(),
        "format" => return quality::format(),
        "sample" => monitor(Settings::sample(), "sample.bin")?,
        "monitor" | "flash" => monitor(
            Settings::load(Path::new("monitor/local.json"))?,
            "monitor.bin",
        )?,
        _ => bail!("Unknown firmware command"),
    };
    image::validate(&bytes)?;
    println!("Validated {} bytes", bytes.len());
    if action == "flash" {
        port::connect(Some(&bytes))?;
    }
    Ok(())
}
