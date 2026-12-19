//! # Módulo de Atualização Automática (`updater.rs`)
//!
//! Gerencia a verificação de versões, download e substituição a quente
//! do executável no Windows a partir das Releases do GitHub (`leandrop2103/rustnet-monitor`).
//!
//! ## Técnica de Substituição Quente no Windows:
//! No Windows, um executável em execução não pode ser sobrescrito diretamente.
//! 1. O download é gravado em arquivo temporário `RustNetMonitor.exe.new`.
//! 2. Renomeamos o executável atual para `RustNetMonitor.exe.old`.
//! 3. Movemos `RustNetMonitor.exe.new` para `RustNetMonitor.exe`.
//! 4. Disparamos o novo executável com a flag `--cleanup-old`.
//! 5. O novo processo remove `RustNetMonitor.exe.old` do disco.

use std::fs::{self, File};
use std::io::{BufWriter, Read, Write};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use tracing::{info, warn};

pub const GITHUB_REPO: &str = "leandrop2103/rustnet-monitor";
pub const GITHUB_API_LATEST: &str =
    "https://api.github.com/repos/leandrop2103/rustnet-monitor/releases/latest";
pub const GITHUB_DIRECT_DOWNLOAD: &str =
    "https://github.com/leandrop2103/rustnet-monitor/releases/latest/download/RustNetMonitor.exe";
const ALLOWED_DOWNLOAD_PREFIX: &str =
    "https://github.com/leandrop2103/rustnet-monitor/releases/";

/// Implementação compacta e sem dependências de SHA-256 (FIPS 180-4) para verificação de integridade.
struct Sha256 {
    state: [u32; 8],
    buf: [u8; 64],
    buf_len: usize,
    total_len: u64,
}

impl Sha256 {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
        0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
        0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
        0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
        0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
        0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
        0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
    ];

    fn new() -> Self {
        Self {
            state: [
                0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a,
                0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19,
            ],
            buf: [0u8; 64],
            buf_len: 0,
            total_len: 0,
        }
    }

    fn compress(state: &mut [u32; 8], block: &[u8; 64]) {
        let mut w = [0u32; 64];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([block[i * 4], block[i * 4 + 1], block[i * 4 + 2], block[i * 4 + 3]]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16].wrapping_add(s0).wrapping_add(w[i - 7]).wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h] = *state;
        for (&k_i, &w_i) in Self::K.iter().zip(w.iter()) {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let temp1 = h.wrapping_add(s1).wrapping_add(ch).wrapping_add(k_i).wrapping_add(w_i);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let temp2 = s0.wrapping_add(maj);

            h = g;
            g = f;
            f = e;
            e = d.wrapping_add(temp1);
            d = c;
            c = b;
            b = a;
            a = temp1.wrapping_add(temp2);
        }
        state[0] = state[0].wrapping_add(a);
        state[1] = state[1].wrapping_add(b);
        state[2] = state[2].wrapping_add(c);
        state[3] = state[3].wrapping_add(d);
        state[4] = state[4].wrapping_add(e);
        state[5] = state[5].wrapping_add(f);
        state[6] = state[6].wrapping_add(g);
        state[7] = state[7].wrapping_add(h);
    }

    fn update(&mut self, mut data: &[u8]) {
        self.total_len += data.len() as u64;
        while !data.is_empty() {
            let copy = (64 - self.buf_len).min(data.len());
            self.buf[self.buf_len..self.buf_len + copy].copy_from_slice(&data[..copy]);
            self.buf_len += copy;
            data = &data[copy..];
            if self.buf_len == 64 {
                Self::compress(&mut self.state, &self.buf);
                self.buf_len = 0;
            }
        }
    }

    fn finalize_hex(mut self) -> String {
        let bit_len = self.total_len.wrapping_mul(8);
        self.buf[self.buf_len] = 0x80;
        self.buf_len += 1;
        if self.buf_len > 56 {
            self.buf[self.buf_len..64].fill(0);
            Self::compress(&mut self.state, &self.buf);
            self.buf_len = 0;
        }
        self.buf[self.buf_len..56].fill(0);
        self.buf[56..64].copy_from_slice(&bit_len.to_be_bytes());
        Self::compress(&mut self.state, &self.buf);

        let mut hex = String::with_capacity(64);
        for word in self.state {
            for byte in word.to_be_bytes() {
                use std::fmt::Write;
                let _ = write!(&mut hex, "{:02x}", byte);
            }
        }
        hex
    }
}

/// Informações sobre uma versão remota disponível
#[derive(Debug, Clone)]
pub struct RemoteVersionInfo {
    pub version: String,
    pub download_url: String,
    pub release_notes: String,
    pub expected_sha256: Option<String>,
}

/// Status do processo de atualização
#[derive(Debug, Clone, PartialEq)]
pub enum UpdateStatus {
    /// Ocioso / Pronto para checar
    Idle,
    /// Verificando se há atualizações
    Checking,
    /// Nenhuma atualização encontrada
    UpToDate,
    /// Baixando o novo executável (Progresso de 0.0 a 1.0)
    Downloading(f32),
    /// Atualização concluída com sucesso (Aguardando reinicialização)
    Success(String),
    /// Falha no processo de atualização (Mensagem de erro)
    Error(String),
}

/// Compara duas versões em formato SemVer ("0.1.1" vs "0.1.0").
pub fn parse_version(v: &str) -> Option<(u32, u32, u32)> {
    let clean = v.trim().trim_start_matches(['v', 'V']);
    let mut parts = clean.split('.');
    let major = parts.next()?.parse().ok()?;
    let minor = parts.next().unwrap_or("0").parse().ok()?;
    let patch = parts.next().unwrap_or("0").parse().ok()?;
    Some((major, minor, patch))
}

pub fn is_newer_version(remote: &str, current: &str) -> bool {
    if let (Some(r), Some(c)) = (parse_version(remote), parse_version(current)) {
        r > c
    } else {
        remote.trim() != current.trim()
    }
}

/// Remove arquivos temporários de versões anteriores (`.exe.old` e `.exe.new` órfãos).
pub fn clean_old_update_files() {
    if let Ok(current_exe) = std::env::current_exe() {
        let old_exe = current_exe.with_extension("exe.old");
        if old_exe.exists() {
            for _ in 0..15 {
                if fs::remove_file(&old_exe).is_ok() {
                    info!(
                        "Arquivo de backup anterior removido com sucesso: {:?}",
                        old_exe
                    );
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(200));
            }
        }
        let orphan_new = current_exe.with_extension("exe.new");
        if orphan_new.exists() {
            let _ = fs::remove_file(&orphan_new);
        }
    }
}

/// Dispara verificação assíncrona de atualizações no GitHub em thread dedicada.
pub fn spawn_update_check(
    available_update: Arc<Mutex<Option<RemoteVersionInfo>>>,
    update_status: Arc<Mutex<UpdateStatus>>,
) {
    std::thread::spawn(move || {
        if let Ok(mut st) = update_status.lock() {
            *st = UpdateStatus::Checking;
        }
        if let Some(info) = check_for_updates() {
            if let Ok(mut u) = available_update.lock() {
                *u = Some(info);
            }
            if let Ok(mut st) = update_status.lock() {
                *st = UpdateStatus::Idle;
            }
        } else if let Ok(mut st) = update_status.lock() {
            *st = UpdateStatus::UpToDate;
        }
    });
}

/// Verifica se existe uma nova versão disponível no GitHub Releases.
pub fn check_for_updates() -> Option<RemoteVersionInfo> {
    let current_version = env!("CARGO_PKG_VERSION");
    info!(
        "Verificando atualizações no GitHub (versão instalada: v{})...",
        current_version
    );

    let gh_resp = ureq::get(GITHUB_API_LATEST)
        .set("User-Agent", &format!("RustNetMonitor/{}", current_version))
        .set("Accept", "application/vnd.github.v3+json")
        .timeout(std::time::Duration::from_secs(8))
        .call();

    match gh_resp {
        Ok(resp) if resp.status() == 200 => {
            if let Ok(json_str) = resp.into_string()
                && let Ok(json) = serde_json::from_str::<serde_json::Value>(&json_str)
            {
                let tag_name = json.get("tag_name").and_then(|v| v.as_str()).unwrap_or("");
                let clean_tag = tag_name.trim().trim_start_matches(['v', 'V']);
                let body = json
                    .get("body")
                    .and_then(|v| v.as_str())
                    .unwrap_or("Melhorias e correções de estabilidade.");

                // Encontra a URL do executável e o digest SHA-256 nos assets
                let mut dl_url = GITHUB_DIRECT_DOWNLOAD.to_string();
                let mut expected_sha256: Option<String> = None;
                if let Some(assets) = json.get("assets").and_then(|a| a.as_array()) {
                    for asset in assets {
                        let is_match =
                            asset
                                .get("name")
                                .and_then(|n| n.as_str())
                                .is_some_and(|name| {
                                    name.eq_ignore_ascii_case("RustNetMonitor.exe")
                                        || name.eq_ignore_ascii_case("rustnet-monitor.exe")
                                });
                        if is_match
                            && let Some(url) =
                                asset.get("browser_download_url").and_then(|u| u.as_str())
                        {
                            if url.starts_with(ALLOWED_DOWNLOAD_PREFIX) {
                                dl_url = url.to_string();
                            }
                            if let Some(digest) = asset.get("digest").and_then(|d| d.as_str())
                                && let Some(hex) = digest.strip_prefix("sha256:")
                                && hex.len() == 64
                                && hex.bytes().all(|b| b.is_ascii_hexdigit())
                            {
                                expected_sha256 = Some(hex.to_ascii_lowercase());
                            }
                            break;
                        }
                    }
                }

                if is_newer_version(clean_tag, current_version) {
                    info!(
                        "Nova versão encontrada no GitHub: v{} (atual: v{})",
                        clean_tag, current_version
                    );
                    return Some(RemoteVersionInfo {
                        version: clean_tag.to_string(),
                        download_url: dl_url,
                        release_notes: body.to_string(),
                        expected_sha256,
                    });
                } else {
                    info!(
                        "RustNet Monitor já está na versão mais recente (v{}).",
                        current_version
                    );
                }
            }
        }
        Ok(resp) => {
            warn!(
                "Resposta inesperada do GitHub Releases: status {}",
                resp.status()
            );
        }
        Err(e) => {
            warn!("Não foi possível consultar o GitHub Releases: {}", e);
        }
    }

    None
}

/// Executa o download da nova versão e realiza a substituição do executável no Windows.
/// Ao concluir, sinaliza `request_exit` para encerramento gracioso via `Drop`.
pub fn perform_auto_update<F>(
    custom_url: Option<String>,
    expected_sha256: Option<String>,
    request_exit: Arc<AtomicBool>,
    progress_callback: F,
) -> Result<(), String>
where
    F: Fn(UpdateStatus) + Send + 'static,
{
    progress_callback(UpdateStatus::Downloading(0.0));

    let download_url = custom_url.unwrap_or_else(|| GITHUB_DIRECT_DOWNLOAD.to_string());
    if !download_url.starts_with(ALLOWED_DOWNLOAD_PREFIX) {
        return Err(
            "URL de atualização bloqueada: origem fora do repositório oficial.".to_string(),
        );
    }

    info!(
        "Iniciando download da atualização a partir de '{}'...",
        download_url
    );

    let agent = ureq::builder()
        .redirects(5)
        .timeout(std::time::Duration::from_secs(90))
        .build();

    let response = agent
        .get(&download_url)
        .set("User-Agent", "RustNetMonitor/Updater")
        .call()
        .map_err(|e| format!("Falha ao conectar no endereço de atualização: {}", e))?;

    if !response.get_url().starts_with("https://") {
        return Err("Download bloqueado: redirecionamento para conexão insegura (HTTP).".to_string());
    }

    let content_length = response
        .header("Content-Length")
        .and_then(|l| l.parse::<usize>().ok())
        .unwrap_or(0);

    info!("Tamanho reportado da atualização: {} bytes", content_length);

    // 2. Determina caminhos dos executáveis
    let current_exe = std::env::current_exe()
        .map_err(|e| format!("Falha ao determinar caminho do executável atual: {}", e))?;
    let old_exe = current_exe.with_extension("exe.old");
    let new_exe = current_exe.with_extension("exe.new");

    // 3. Gravação em streaming direto para arquivo temporário no disco + cálculo SHA-256
    {
        let file = File::create(&new_exe)
            .map_err(|e| format!("Falha ao criar arquivo temporário {:?}: {}", new_exe, e))?;
        let mut writer = BufWriter::new(file);
        let mut reader = response.into_reader();
        let mut buffer = [0u8; 16384];
        let mut total_read = 0usize;
        let mut header_check = [0u8; 2];
        let mut hasher = Sha256::new();

        loop {
            match reader.read(&mut buffer) {
                Ok(0) => break,
                Ok(n) => {
                    // Captura com segurança os 2 primeiros bytes do arquivo mesmo se o primeiro read retornar 1 byte
                    if total_read < 2 {
                        let copy_len = (2 - total_read).min(n);
                        header_check[total_read..total_read + copy_len]
                            .copy_from_slice(&buffer[..copy_len]);
                    }

                    hasher.update(&buffer[..n]);
                    writer
                        .write_all(&buffer[..n])
                        .map_err(|e| format!("Erro ao gravar dados do download no disco: {}", e))?;
                    total_read += n;

                    if content_length > 0 {
                        let progress = (total_read as f32) / (content_length as f32);
                        progress_callback(UpdateStatus::Downloading(progress.min(1.0)));
                    }
                }
                Err(e) => {
                    let _ = fs::remove_file(&new_exe);
                    return Err(format!("Erro durante o download do fluxo de dados: {}", e));
                }
            }
        }

        writer
            .flush()
            .map_err(|e| format!("Falha ao descarregar buffers do executável baixado: {}", e))?;

        // Validação de sanidade do executável PE Windows (deve começar com "MZ" - 0x4D, 0x5A)
        if total_read < 1024 || header_check != [0x4D, 0x5A] {
            let _ = fs::remove_file(&new_exe);
            return Err(
                "Arquivo baixado não é um executável Windows válido (cabeçalho MZ ausente)."
                    .to_string(),
            );
        }

        // Validação criptográfica SHA-256 quando fornecida pela API do GitHub Releases
        if let Some(expected_hex) = expected_sha256.as_deref() {
            let actual_hex = hasher.finalize_hex();
            if !actual_hex.eq_ignore_ascii_case(expected_hex) {
                let _ = fs::remove_file(&new_exe);
                return Err(format!(
                    "Falha de integridade: hash SHA-256 inválido (esperado {}, obtido {}).",
                    expected_hex, actual_hex
                ));
            }
            info!("Integridade SHA-256 verificada com sucesso: {}", actual_hex);
        } else {
            warn!("Release do GitHub sem campo digest SHA-256; validação apenas via TLS + cabeçalho PE.");
        }

        info!("Download concluído com sucesso: {} bytes.", total_read);
    }

    // 4. Substituição do executável no Windows
    if old_exe.exists() {
        let _ = fs::remove_file(&old_exe);
    }

    // Renomeia atual -> old
    fs::rename(&current_exe, &old_exe)
        .map_err(|e| format!("Falha ao mover executável atual para backup: {}", e))?;

    // Renomeia new -> atual
    if let Err(e) = fs::rename(&new_exe, &current_exe) {
        // Tenta reverter o backup em caso de erro
        let _ = fs::rename(&old_exe, &current_exe);
        return Err(format!("Falha ao posicionar novo executável: {}", e));
    }

    info!("Executável substituído com sucesso por {:?}", current_exe);

    // 5. Reinicia o aplicativo atualizado em novo processo com instrução de limpeza
    Command::new(&current_exe)
        .arg("--cleanup-old")
        .spawn()
        .map_err(|e| format!("Falha ao iniciar processo atualizado: {}", e))?;

    progress_callback(UpdateStatus::Success(
        "Atualização concluída com sucesso! Reiniciando...".to_string(),
    ));

    // Solicita encerramento gracioso da GUI para executar `Drop` (flush SQLite, config.toml e logs)
    request_exit.store(true, Ordering::Release);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_version_parsing() {
        assert_eq!(parse_version("0.1.0"), Some((0, 1, 0)));
        assert_eq!(parse_version("v0.1.1"), Some((0, 1, 1)));
        assert_eq!(parse_version("V1.2.3"), Some((1, 2, 3)));
        assert_eq!(parse_version("2.0"), Some((2, 0, 0)));
    }

    #[test]
    fn test_is_newer_version() {
        assert!(is_newer_version("0.1.1", "0.1.0"));
        assert!(is_newer_version("1.0.0", "0.9.9"));
        assert!(is_newer_version("v0.2.0", "0.1.9"));
        assert!(!is_newer_version("0.1.0", "0.1.0"));
        assert!(!is_newer_version("0.1.0", "0.1.1"));
        assert!(!is_newer_version("0.0.9", "0.1.0"));
    }

    #[test]
    fn test_sha256_nist_vectors() {
        let h_empty = Sha256::new();
        assert_eq!(
            h_empty.finalize_hex(),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );

        let mut h_abc = Sha256::new();
        h_abc.update(b"abc");
        assert_eq!(
            h_abc.finalize_hex(),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[test]
    fn test_rejects_untrusted_update_url() {
        let exit = Arc::new(AtomicBool::new(false));
        let res = perform_auto_update(
            Some("https://evil.example.com/RustNetMonitor.exe".to_string()),
            None,
            exit,
            |_| {},
        );
        assert!(res.is_err());
    }
}
