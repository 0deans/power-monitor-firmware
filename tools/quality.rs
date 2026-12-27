use crate::run;
use anyhow::Result;
use std::process::Command;
pub(super) fn format() -> Result<()> {
    run(Command::new("cargo").arg("fmt"))?;
    run(Command::new("rustfmt").args(["--edition", "2021", "monitor/device.rs"]))
}
pub(super) fn verify() -> Result<()> {
    run(Command::new("cargo").args(["fmt", "--check"]))?;
    run(Command::new("rustfmt").args(["--edition", "2021", "--check", "monitor/device.rs"]))?;
    run(Command::new("cargo").args(["clippy", "--locked", "--all-targets", "--", "-Dwarnings"]))?;
    run(Command::new("cargo").args(["test", "--locked"]))?;
    crate::monitor(crate::Settings::sample(), "sample.bin")?;
    println!("Monitor sample image validated");
    Ok(())
}
