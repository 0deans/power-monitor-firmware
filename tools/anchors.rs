use anyhow::{bail, ensure, Result};
use std::fmt::Write;
use x509_parser::{pem::Pem, public_key::PublicKey};

pub(super) fn generate(pem: &[u8]) -> Result<String> {
    let mut entries = String::new();
    let mut count = 0;
    for item in Pem::iter_from_buffer(pem) {
        let item = item?;
        let certificate = item.parse_x509()?;
        ensure!(certificate.is_ca(), "Non-CA certificate in trust store");
        let subject = certificate.subject().as_raw();
        match certificate.public_key().parsed()? {
            PublicKey::RSA(key) => {
                let modulus = key.modulus.strip_prefix(&[0]).unwrap_or(key.modulus);
                writeln!(
                    entries,
                    "Anchor::rsa(&{subject:?}, &{modulus:?}, &{:?}),",
                    key.exponent
                )?;
            }
            PublicKey::EC(point) => {
                let curve = certificate
                    .public_key()
                    .algorithm
                    .parameters
                    .as_ref()
                    .ok_or_else(|| anyhow::anyhow!("Missing EC parameters"))?
                    .as_oid()?
                    .to_id_string();
                let id = match curve.as_str() {
                    "1.3.132.0.34" => 24,
                    "1.2.840.10045.3.1.7" => 23,
                    _ => bail!("Unsupported CA curve {curve}"),
                };
                writeln!(
                    entries,
                    "Anchor::ec(&{subject:?}, {id}, &{:?}),",
                    point.data()
                )?;
            }
            _ => bail!("Unsupported CA public key"),
        }
        count += 1;
    }
    ensure!(count > 0, "Empty trust store");
    Ok(format!(
        "pub static ROOTS: [Anchor; {count}] = [{entries}];"
    ))
}

#[cfg(test)]
mod tests {
    #[test]
    fn requires_trust_anchors() {
        assert!(super::generate(b"").is_err());
        let roots = super::generate(include_bytes!("../monitor/roots.pem")).unwrap();
        assert_eq!(roots.matches("Anchor::").count(), 7);
        assert!(roots.contains("Anchor::ec"));
        assert!(roots.contains("Anchor::rsa"));
    }
}
