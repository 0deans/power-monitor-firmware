use crate::run;
use anyhow::{ensure, Context, Result};
use sha2::{Digest, Sha256};
use std::{fs, io, path::Path, process::Command};

fn extract(cache: &Path, stage: &Path, name: &str, url: &str, expected: &str) -> Result<()> {
    let archive = cache.join(name);
    if !archive.try_exists()? {
        let pending = archive.with_extension("part");
        run(Command::new("curl.exe")
            .args(["-fsSL", "--retry", "3", url, "-o"])
            .arg(&pending))?;
        fs::rename(pending, &archive)?;
    }
    let mut hash = Sha256::new();
    io::copy(&mut fs::File::open(&archive)?, &mut hash)?;
    ensure!(
        format!("{:x}", hash.finalize()).eq_ignore_ascii_case(expected),
        "Checksum mismatch for {}",
        archive.display()
    );
    let mut tar = Command::new("tar.exe");
    tar.arg("-xf").arg(archive).arg("-C").arg(stage);
    match name {
        "gcc.zip" => {
            tar.arg("xtensa-lx106-elf/bin/xtensa-lx106-elf-ld.exe");
        }
        "sdk.zip" => {
            tar.args([
                "esp8266-3.1.2/tools/sdk/lib/libbearssl.a",
                "esp8266-3.1.2/bootloaders/eboot/eboot.elf",
            ]);
        }
        "nonos.tar.gz" => {
            let base = crate::SDK
                .strip_prefix(".tools/")
                .context("Invalid SDK location")?;
            for directory in ["lib", "ld", "License"] {
                tar.arg(format!("{base}/{directory}"));
            }
        }
        "rust.zip" | "cb.tar" => {}
        _ => anyhow::bail!("Unexpected SDK archive"),
    }
    run(&mut tar)
}
pub(super) fn bootstrap() -> Result<()> {
    ensure!(
        !Path::new(".tools").try_exists()?,
        ".tools already exists; bootstrap is for clean installations"
    );
    let cache = Path::new("target/downloads");
    fs::create_dir_all(cache)?;
    let temp = tempfile::tempdir_in("target")?;
    let stage = temp.path();
    fs::create_dir(stage.join("gcc"))?;
    extract(cache,stage,"rust.zip","https://github.com/esp-rs/rust-build/releases/download/v1.66.0.0/rust-1.66.0.0-x86_64-pc-windows-msvc.zip","09EE7C2E435CE16667194B978310314F479BAE0FFCA1CE2F0AD8E532347A1734")?;
    extract(cache,&stage.join("gcc"),"gcc.zip","https://github.com/earlephilhower/esp-quick-toolchain/releases/download/3.1.0-gcc10.3/x86_64-w64-mingw32.xtensa-lx106-elf-e5f9fec.220621.zip","1456aa7509a68330517563eaf3f5806988b2076d992c42ecba06fcef5918903c")?;
    extract(
        cache,
        stage,
        "sdk.zip",
        "https://github.com/esp8266/Arduino/releases/download/3.1.2/esp8266-3.1.2.zip",
        "B3F47686D7783C120C2F10BF82788F921C53DB8642CC87012599ABB6E335B182",
    )?;
    extract(
        cache,
        stage,
        "cb.tar",
        "https://static.crates.io/crates/compiler_builtins/compiler_builtins-0.1.82.crate",
        "18cd7635fea7bb481ea543b392789844c1ad581299da70184c7175ce3af76603",
    )?;
    extract(cache,stage,"nonos.tar.gz","https://codeload.github.com/espressif/ESP8266_NONOS_SDK/tar.gz/8e1386548cdca53f24e4758b5fc8494791ee060b","FA6E691724822C0AAF61F25F6A6B4EA568497F32E1A304660E3144248A0B4ACA")?;
    let compiler = stage.join("esp/bin/rustc.exe").canonicalize()?;
    let flags = [
        "--target",
        "xtensa-esp8266-none-elf",
        "--crate-type",
        "rlib",
        "-O",
    ];
    run(Command::new(&compiler)
        .current_dir(stage)
        .args(flags)
        .args([
            "--crate-name",
            "core",
            "--edition",
            "2021",
            "esp/lib/rustlib/src/rust/library/core/src/lib.rs",
        ]))?;
    run(Command::new(&compiler)
        .current_dir(stage)
        .args(flags)
        .args([
            "--crate-name",
            "compiler_builtins",
            "--extern",
            "core=libcore.rlib",
            "--cfg",
            "feature=\"compiler-builtins\"",
            "compiler_builtins-0.1.82/src/lib.rs",
        ]))?;
    fs::rename(stage, ".tools").context("Installing local toolchain")?;
    Ok(())
}
