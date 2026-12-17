//! TLS 証明書の読込と自己署名生成（設計書 9.2 節）。暗号プロバイダは ring に統一する。

use anyhow::{Context, Result};
use axum_server::tls_rustls::RustlsConfig;
use std::path::{Path, PathBuf};

pub struct CertPaths {
    pub cert: PathBuf,
    pub key: PathBuf,
}

/// 指定が無ければ `<data>/tls/` に自己署名を生成（既にあれば再利用）。
pub fn ensure_cert(data_dir: &Path, cert: &str, key: &str, hosts: &[String]) -> Result<CertPaths> {
    if !cert.is_empty() && !key.is_empty() {
        return Ok(CertPaths { cert: cert.into(), key: key.into() });
    }
    let dir = data_dir.join("tls");
    let (cp, kp) = (dir.join("cert.pem"), dir.join("key.pem"));
    if cp.exists() && kp.exists() {
        return Ok(CertPaths { cert: cp, key: kp });
    }
    std::fs::create_dir_all(&dir).with_context(|| format!("{} を作成できません", dir.display()))?;
    let mut names: Vec<String> = hosts.to_vec();
    for n in ["localhost", "127.0.0.1"] {
        if !names.iter().any(|h| h == n) {
            names.push(n.into());
        }
    }
    let ck = rcgen::generate_simple_self_signed(names).context("自己署名証明書の生成に失敗")?;
    std::fs::write(&cp, ck.cert.pem())?;
    std::fs::write(&kp, ck.signing_key.serialize_pem())?;
    Ok(CertPaths { cert: cp, key: kp })
}

pub async fn load(paths: &CertPaths) -> Result<RustlsConfig> {
    // プロセスの既定プロバイダを ring に固定（aws-lc-rs は依存に含めない）
    #[allow(deprecated)]
    let _ = rustls::crypto::ring::default_provider().install_default();
    RustlsConfig::from_pem_file(&paths.cert, &paths.key).await.context("TLS 証明書の読込に失敗")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn generates_and_reuses() {
        let d = std::env::temp_dir().join(format!("tsw-tls-{}", std::process::id()));
        let p = ensure_cert(&d, "", "", &[]).unwrap();
        assert!(p.cert.exists() && p.key.exists());
        let first = std::fs::read(&p.cert).unwrap();
        let p2 = ensure_cert(&d, "", "", &[]).unwrap();
        assert_eq!(first, std::fs::read(&p2.cert).unwrap());
        load(&p2).await.unwrap();
        let _ = std::fs::remove_dir_all(&d);
    }
}
