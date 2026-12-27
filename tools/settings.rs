use anyhow::{ensure, Context, Result};
use serde::Deserialize;
use std::{fmt::Write, fs, path::Path};

#[derive(Deserialize, serde::Serialize)]
pub(super) struct Settings {
    ssid: String,
    password: String,
    host: String,
    token: String,
}

impl Settings {
    pub(super) fn sample() -> Self {
        Self {
            ssid: "test".into(),
            password: "test-only".into(),
            host: "sample.example.workers.dev".into(),
            token: "0".repeat(64),
        }
    }

    pub(super) fn load(path: &Path) -> Result<Self> {
        let json =
            fs::read_to_string(path).context("Run cargo configure to configure the monitor")?;
        serde_json::from_str(json.trim_start_matches('\u{feff}'))
            .map_err(|error| anyhow::anyhow!("Invalid monitor settings at line {}", error.line()))
    }

    fn validate(&self) -> Result<()> {
        ensure!(
            (1..=32).contains(&self.ssid.len()) && !self.ssid.contains('\0'),
            "Invalid Wi-Fi name"
        );
        ensure!(
            (8..=63).contains(&self.password.len()) && !self.password.contains('\0'),
            "Invalid Wi-Fi password"
        );
        ensure!(
            self.token.len() == 64
                && self
                    .token
                    .bytes()
                    .all(|b| b.is_ascii_digit() || matches!(b, b'a'..=b'f')),
            "Invalid device token"
        );
        ensure!(valid_hostname(&self.host), "Invalid Worker hostname");
        Ok(())
    }

    fn request(&self) -> String {
        format!(
            concat!(
                "POST /heartbeat HTTP/1.1\r\n",
                "Host: {}\r\n",
                "Authorization: Bearer {}\r\n",
                "Content-Length: 0\r\n",
                "Connection: close\r\n\r\n"
            ),
            self.host, self.token
        )
    }

    pub(super) fn bindings(&self) -> Result<String> {
        self.validate()?;
        let mut result = String::new();
        let host = format!("{}\0", self.host);
        let request = self.request();
        for (name, value) in [
            ("SSID", &self.ssid),
            ("PASSWORD", &self.password),
            ("HOST", &host),
            ("REQUEST", &request),
        ] {
            writeln!(
                result,
                "pub static {name}: &[u8] = &{:?};",
                value.as_bytes()
            )?;
        }
        result.push_str(&crate::anchors::generate(include_bytes!(
            "../monitor/roots.pem"
        ))?);
        Ok(result)
    }
}
fn valid_hostname(host: &str) -> bool {
    if host.is_empty() || host.len() > 253 {
        return false;
    }
    let mut labels = host.split('.');
    let mut count = 0;
    let mut last = "";
    for label in &mut labels {
        if !valid_label(label) {
            return false;
        }
        count += 1;
        last = label;
    }
    count >= 2 && last.len() >= 2 && last.bytes().any(|b| b.is_ascii_alphabetic())
}
fn valid_label(label: &str) -> bool {
    (1..=63).contains(&label.len())
        && !label.starts_with('-')
        && !label.ends_with('-')
        && label
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

pub(super) fn configure() -> Result<()> {
    fn prompt(label: &str) -> Result<String> {
        use std::io::{self, Write};
        print!("{label}: ");
        io::stdout().flush()?;
        let mut value = String::new();
        ensure!(io::stdin().read_line(&mut value)? > 0, "Input closed");
        Ok(value.trim_end_matches(['\r', '\n']).to_owned())
    }
    let settings = Settings {
        host: prompt("Worker hostname (without https://)")?
            .trim()
            .to_ascii_lowercase(),
        ssid: prompt("2.4 GHz Wi-Fi name")?,
        password: rpassword::prompt_password("Wi-Fi password: ")?,
        token: rpassword::prompt_password("Shared device token (64 lowercase hex digits): ")?,
    };
    settings.validate()?;
    let mut file = tempfile::Builder::new()
        .prefix(".credentials-")
        .tempfile_in("monitor")?;
    serde_json::to_writer_pretty(file.as_file_mut(), &settings)?;
    file.as_file().sync_all()?;
    file.persist("monitor/local.json")
        .context("Saving monitor configuration")?;
    println!("Settings saved. Run cargo monitor to build or cargo flash to upload.");
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn heartbeat_matches_worker_contract() {
        let request = Settings::sample().request();
        let (headers, body) = request.split_once("\r\n\r\n").unwrap();
        assert!(body.is_empty());
        assert_eq!(
            headers.split("\r\n").collect::<Vec<_>>(),
            [
                "POST /heartbeat HTTP/1.1",
                "Host: sample.example.workers.dev",
                &format!("Authorization: Bearer {}", "0".repeat(64)),
                "Content-Length: 0",
                "Connection: close",
            ]
        );
    }

    #[test]
    fn accepts_custom_and_workers_dev_domains() {
        for host in [
            "monitor.0example.test",
            "sample.example.workers.dev",
            "a.xn--p1ai",
        ] {
            let mut config = Settings::sample();
            config.host = host.into();
            assert!(config.bindings().is_ok(), "Expected {host} to be accepted");
        }
    }

    #[test]
    fn rejects_paths_and_invalid_secrets() {
        let long_host = format!(
            "{}.{}.{}.{}.me",
            "a".repeat(63),
            "a".repeat(63),
            "a".repeat(63),
            "a".repeat(60)
        );
        for invalid_host in [
            "sample.example.workers.dev/heartbeat",
            "https://monitor.0example.test",
            "monitor.0example.test:443",
            "monitor.0example.test.",
            "localhost",
            "127.0.0.1",
            "-monitor.0example.test",
            "monitor-.0example.test",
            "a.b",
            long_host.as_str(),
        ] {
            let mut config = Settings::sample();
            config.host = invalid_host.into();
            assert!(
                config.bindings().is_err(),
                "Expected {invalid_host} to be rejected"
            );
        }
        let mut config = Settings::sample();
        config.token = "short".into();
        assert!(config.bindings().is_err());
    }

    #[test]
    fn encodes_utf8_and_quotes_as_bytes() {
        let mut config = Settings::sample();
        config.ssid = "Я\"".into();
        assert!(config.bindings().unwrap().contains("[208, 175, 34]"));
        config.ssid = "Я".repeat(17);
        assert!(config.bindings().is_err());
    }
}
