use std::borrow::Cow;
use std::collections::HashMap;
#[cfg(any(test, not(any(target_os = "android", target_os = "ios"))))]
use std::collections::HashSet;
use std::io::{Read, Write};
use std::path::PathBuf;
#[cfg(not(any(target_os = "android", target_os = "ios")))]
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, UNIX_EPOCH};

use portable_pty::{native_pty_system, CommandBuilder, MasterPty, PtySize};
use russh::keys::{decode_secret_key, ssh_key, PrivateKey, PrivateKeyWithHashAlg, PublicKeyOrCertificate};
use russh::{cipher, client, kex, mac, ChannelMsg, ChannelWriteHalf, Disconnect, Preferred};
use russh_sftp::client::SftpSession;
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter, Manager, State};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

static KNOWN_HOSTS: OnceLock<Mutex<HashMap<String, String>>> = OnceLock::new();
static PENDING_HOST_KEYS: OnceLock<Mutex<HashMap<String, String>>> = OnceLock::new();

fn pending_host_keys_map() -> &'static Mutex<HashMap<String, String>> {
    PENDING_HOST_KEYS.get_or_init(|| Mutex::new(HashMap::new()))
}

fn extract_host_key_info(pk: &PublicKeyOrCertificate) -> (String, String) {
    match pk {
        PublicKeyOrCertificate::PublicKey { key, .. } => {
            let algo = match key.algorithm() {
                ssh_key::Algorithm::Ed25519 => "ED25519".to_string(),
                ssh_key::Algorithm::Rsa { .. } => "RSA".to_string(),
                ssh_key::Algorithm::Ecdsa { .. } => "ECDSA".to_string(),
                ssh_key::Algorithm::Dsa => "DSA".to_string(),
                other => other.as_str().to_uppercase(),
            };
            let fp = key.fingerprint(ssh_key::HashAlg::Sha256).to_string();
            (algo, fp)
        }
        PublicKeyOrCertificate::Certificate(cert) => {
            let pub_key = ssh_key::PublicKey::from(cert.public_key().clone());
            let fp = pub_key.fingerprint(ssh_key::HashAlg::Sha256).to_string();
            ("CERT".to_string(), fp)
        }
    }
}

fn user_home_dir() -> Option<PathBuf> {
    std::env::var("HOME")
        .or_else(|_| std::env::var("USERPROFILE"))
        .ok()
        .map(PathBuf::from)
        .filter(|p| p.exists())
}

fn known_hosts_path() -> Option<PathBuf> {
    user_home_dir()
        .or_else(|| Some(std::env::temp_dir()))
        .map(|p| p.join(".opentermius_known_hosts.json"))
}

fn known_hosts_map() -> &'static Mutex<HashMap<String, String>> {
    KNOWN_HOSTS.get_or_init(|| {
        let map = known_hosts_path()
            .and_then(|p| std::fs::read_to_string(p).ok())
            .and_then(|s| serde_json::from_str::<HashMap<String, String>>(&s).ok())
            .unwrap_or_default();
        Mutex::new(map)
    })
}

fn persist_known_hosts(map: &HashMap<String, String>) {
    if let Some(path) = known_hosts_path() {
        if let Ok(json) = serde_json::to_string_pretty(map) {
            let _ = std::fs::write(path, json);
        }
    }
}

enum HostKeyCheck {
    Trusted,
    Unknown,
    Mismatch,
}

fn check_known_host(host_port: &str, key_repr: &str) -> HostKeyCheck {
    let Ok(map) = known_hosts_map().lock() else {
        return HostKeyCheck::Trusted;
    };

    match map.get(host_port) {
        Some(existing) if existing == key_repr => HostKeyCheck::Trusted,
        Some(_) => HostKeyCheck::Mismatch,
        None => HostKeyCheck::Unknown,
    }
}

fn normalize_host_port(raw_host: &str, default_port: u16) -> (String, u16) {
    let trimmed = raw_host.trim();
    if let Some(rest) = trimmed.strip_prefix('[') {
        if let Some((ipv6, port_part)) = rest.split_once(']') {
            if let Some(p_str) = port_part.strip_prefix(':') {
                if let Ok(p) = p_str.trim().parse::<u16>() {
                    return (ipv6.to_string(), p);
                }
            }
            return (ipv6.to_string(), default_port);
        }
    }
    if trimmed.matches(':').count() == 1 {
        if let Some((h, p_str)) = trimmed.rsplit_once(':') {
            if let Ok(p) = p_str.trim().parse::<u16>() {
                return (h.trim().to_string(), p);
            }
        }
    }
    (trimmed.to_string(), default_port)
}

fn drain_utf8_chunk(pending: &mut Vec<u8>, incoming: &[u8]) -> String {
    pending.extend_from_slice(incoming);
    let mut out = String::new();
    loop {
        match std::str::from_utf8(pending) {
            Ok(valid) => {
                out.push_str(valid);
                pending.clear();
                break;
            }
            Err(e) => {
                let valid_len = e.valid_up_to();
                if valid_len > 0 {
                    if let Ok(valid) = std::str::from_utf8(&pending[..valid_len]) {
                        out.push_str(valid);
                    }
                }
                match e.error_len() {
                    Some(invalid_len) => {
                        out.push('\u{FFFD}');
                        pending.drain(..valid_len + invalid_len);
                    }
                    None => {
                        pending.drain(..valid_len);
                        break;
                    }
                }
            }
        }
    }
    out
}

struct SshClientHandler {
    host_port: String,
    key_status: Arc<Mutex<Option<(String, String, String)>>>,
}

impl client::Handler for SshClientHandler {
    type Error = russh::Error;

    async fn check_server_key(
        &mut self,
        server_public_key: &PublicKeyOrCertificate,
    ) -> Result<bool, Self::Error> {
        let key_repr = format!("{:?}", server_public_key);
        match check_known_host(&self.host_port, &key_repr) {
            HostKeyCheck::Trusted => Ok(true),
            HostKeyCheck::Unknown => {
                let (algo, fp) = extract_host_key_info(server_public_key);
                if let Ok(mut pending) = pending_host_keys_map().lock() {
                    pending.insert(self.host_port.clone(), key_repr);
                }
                if let Ok(mut st) = self.key_status.lock() {
                    *st = Some(("HOST_KEY_UNKNOWN".to_string(), algo, fp));
                }
                Ok(false)
            }
            HostKeyCheck::Mismatch => {
                let (algo, fp) = extract_host_key_info(server_public_key);
                if let Ok(mut pending) = pending_host_keys_map().lock() {
                    pending.insert(self.host_port.clone(), key_repr);
                }
                if let Ok(mut st) = self.key_status.lock() {
                    *st = Some(("HOST_KEY_MISMATCH".to_string(), algo, fp));
                }
                Ok(false)
            }
        }
    }
}

#[tauri::command]
async fn ssh_trust_host_key(
    sftp_pool: State<'_, SftpPoolState>,
    host: String,
    port: Option<u16>,
) -> Result<(), String> {
    let (clean_host, actual_port) = normalize_host_port(&host, port.unwrap_or(22));
    let key = format!("{}:{}", clean_host, actual_port);
    let pending_repr = pending_host_keys_map()
        .lock()
        .ok()
        .and_then(|mut p| p.remove(&key));

    if let Ok(mut map) = known_hosts_map().lock() {
        if let Some(repr) = pending_repr {
            map.insert(key.clone(), repr);
        } else {
            map.remove(&key);
        }
        persist_known_hosts(&map);
    }
    let prefix = format!("{}:", key);
    let mut sessions = sftp_pool.sessions.lock().await;
    sessions.retain(|k, _| !k.starts_with(&prefix));
    Ok(())
}

enum SessionHandle {
    LocalPty {
        writer: Arc<Mutex<Box<dyn Write + Send>>>,
        master: Arc<Mutex<Box<dyn MasterPty + Send>>>,
        child: Arc<Mutex<Box<dyn portable_pty::Child + Send + Sync>>>,
    },
    RemoteSsh {
        write_half: Arc<tokio::sync::Mutex<ChannelWriteHalf<client::Msg>>>,
        session: Arc<tokio::sync::Mutex<client::Handle<SshClientHandler>>>,
    },
    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    SerialPort {
        writer: Arc<Mutex<Box<dyn serialport::SerialPort>>>,
        stop: Arc<AtomicBool>,
        reader_thread: Arc<Mutex<Option<std::thread::JoinHandle<()>>>>,
    },
}

#[derive(Default)]
pub struct TerminalState {
    sessions: Arc<tokio::sync::Mutex<HashMap<String, SessionHandle>>>,
}

#[derive(Deserialize)]
pub struct TerminalOpenConfig {
    pub session_id: String,
    pub connection_type: Option<String>,
    pub host: Option<String>,
    pub port: Option<u16>,
    pub username: Option<String>,
    pub password: Option<String>,
    pub private_key: Option<String>,
    pub passphrase: Option<String>,
    pub serial_port: Option<String>,
    pub baud_rate: Option<u32>,
    pub data_bits: Option<u8>,
    pub parity: Option<String>,
    pub stop_bits: Option<u8>,
    pub flow_control: Option<String>,
    pub cols: Option<u16>,
    pub rows: Option<u16>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SerialPortInfo {
    pub port_name: String,
    pub description: String,
    pub port_type: String,
}

#[cfg(any(test, not(any(target_os = "android", target_os = "ios"))))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ParsedParity {
    None,
    Odd,
    Even,
}

#[cfg(any(test, not(any(target_os = "android", target_os = "ios"))))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ParsedFlowControl {
    None,
    Software,
    Hardware,
}

#[cfg(any(test, not(any(target_os = "android", target_os = "ios"))))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ValidatedSerialParams {
    baud_rate: u32,
    data_bits: u8,
    parity: ParsedParity,
    stop_bits: u8,
    flow_control: ParsedFlowControl,
}

#[cfg(any(test, not(any(target_os = "android", target_os = "ios"))))]
fn parse_serial_params(
    baud_rate: Option<u32>,
    data_bits: Option<u8>,
    parity: Option<&str>,
    stop_bits: Option<u8>,
    flow_control: Option<&str>,
) -> Result<ValidatedSerialParams, String> {
    let baud = baud_rate.unwrap_or(9600);
    if baud == 0 {
        return Err("Baud rate must be greater than 0".to_string());
    }
    let db = data_bits.unwrap_or(8);
    if !matches!(db, 5 | 6 | 7 | 8) {
        return Err(format!("Unsupported serial data bits: {} (expected 5, 6, 7, or 8)", db));
    }
    let par = match parity.unwrap_or("none").trim().to_ascii_lowercase().as_str() {
        "" | "none" => ParsedParity::None,
        "odd" => ParsedParity::Odd,
        "even" => ParsedParity::Even,
        other => return Err(format!("Unsupported serial parity: {}", other)),
    };
    let sb = stop_bits.unwrap_or(1);
    if !matches!(sb, 1 | 2) {
        return Err(format!("Unsupported serial stop bits: {} (expected 1 or 2)", sb));
    }
    let fc = match flow_control.unwrap_or("none").trim().to_ascii_lowercase().as_str() {
        "" | "none" => ParsedFlowControl::None,
        "software" | "xon/xoff" | "xonxoff" => ParsedFlowControl::Software,
        "hardware" | "rts/cts" | "rtscts" => ParsedFlowControl::Hardware,
        other => return Err(format!("Unsupported serial flow control: {}", other)),
    };

    Ok(ValidatedSerialParams {
        baud_rate: baud,
        data_bits: db,
        parity: par,
        stop_bits: sb,
        flow_control: fc,
    })
}

#[cfg(any(test, not(any(target_os = "android", target_os = "ios"))))]
fn normalize_serial_port_list(ports: Vec<SerialPortInfo>, filter_macos_tty: bool) -> Vec<SerialPortInfo> {
    let mut result = if filter_macos_tty {
        let cu_names: HashSet<String> = ports
            .iter()
            .filter_map(|p| p.port_name.strip_prefix("/dev/cu.").map(str::to_string))
            .collect();
        ports
            .into_iter()
            .filter(|p| {
                if let Some(tty_suffix) = p.port_name.strip_prefix("/dev/tty.") {
                    !cu_names.contains(tty_suffix)
                } else {
                    true
                }
            })
            .collect::<Vec<_>>()
    } else {
        ports
    };

    result.sort_by(|a, b| {
        (a.port_type != "usb")
            .cmp(&(b.port_type != "usb"))
            .then_with(|| a.port_name.to_lowercase().cmp(&b.port_name.to_lowercase()))
    });
    result
}

#[tauri::command]
async fn serial_list_ports() -> Result<Vec<SerialPortInfo>, String> {
    #[cfg(any(target_os = "android", target_os = "ios"))]
    {
        Ok(Vec::new())
    }

    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    {
        tokio::task::spawn_blocking(|| {
            let ports = serialport::available_ports()
                .map_err(|e| format!("Failed to enumerate serial ports: {}", e))?;

            let mapped = ports
                .into_iter()
                .map(|p| {
                    let (port_type, description) = match p.port_type {
                        serialport::SerialPortType::UsbPort(usb) => {
                            let mut parts = Vec::new();
                            if let Some(prod) = usb.product.filter(|s| !s.trim().is_empty()) {
                                parts.push(prod.trim().to_string());
                            }
                            if let Some(mfg) = usb.manufacturer.filter(|s| !s.trim().is_empty()) {
                                if !parts.iter().any(|existing| existing.eq_ignore_ascii_case(mfg.trim())) {
                                    parts.push(mfg.trim().to_string());
                                }
                            }
                            parts.push(format!("{:04x}:{:04x}", usb.vid, usb.pid));
                            ("usb".to_string(), parts.join(" · "))
                        }
                        serialport::SerialPortType::BluetoothPort => {
                            ("bluetooth".to_string(), "Bluetooth Serial".to_string())
                        }
                        serialport::SerialPortType::PciPort => {
                            ("pci".to_string(), "PCI Serial".to_string())
                        }
                        serialport::SerialPortType::Unknown => {
                            ("unknown".to_string(), "Serial Port".to_string())
                        }
                    };
                    SerialPortInfo {
                        port_name: p.port_name,
                        description,
                        port_type,
                    }
                })
                .collect();

            Ok(normalize_serial_port_list(mapped, cfg!(target_os = "macos")))
        })
        .await
        .map_err(|e| e.to_string())?
    }
}

fn legacy_ssh_preferred() -> Preferred {
    Preferred {
        kex: Cow::Borrowed(&[
            kex::MLKEM768X25519_SHA256,
            kex::CURVE25519,
            kex::CURVE25519_PRE_RFC_8731,
            kex::ECDH_SHA2_NISTP256,
            kex::ECDH_SHA2_NISTP384,
            kex::ECDH_SHA2_NISTP521,
            kex::DH_GEX_SHA256,
            kex::DH_G18_SHA512,
            kex::DH_G17_SHA512,
            kex::DH_G16_SHA512,
            kex::DH_G15_SHA512,
            kex::DH_G14_SHA256,
            kex::DH_G14_SHA1,
            kex::DH_GEX_SHA1,
            kex::DH_G1_SHA1,
            kex::EXTENSION_SUPPORT_AS_CLIENT,
        ]),
        host_key_certificates: Cow::Borrowed(&[]),
        key: Cow::Borrowed(&[
            ssh_key::Algorithm::Ed25519,
            ssh_key::Algorithm::Ecdsa {
                curve: ssh_key::EcdsaCurve::NistP256,
            },
            ssh_key::Algorithm::Ecdsa {
                curve: ssh_key::EcdsaCurve::NistP384,
            },
            ssh_key::Algorithm::Ecdsa {
                curve: ssh_key::EcdsaCurve::NistP521,
            },
            ssh_key::Algorithm::Rsa {
                hash: Some(ssh_key::HashAlg::Sha512),
            },
            ssh_key::Algorithm::Rsa {
                hash: Some(ssh_key::HashAlg::Sha256),
            },
            ssh_key::Algorithm::Rsa { hash: None },
            ssh_key::Algorithm::Dsa,
        ]),
        cipher: Cow::Borrowed(&[
            cipher::CHACHA20_POLY1305,
            cipher::AES_256_GCM,
            cipher::AES_128_GCM,
            cipher::AES_256_CTR,
            cipher::AES_192_CTR,
            cipher::AES_128_CTR,
            cipher::AES_256_CBC,
            cipher::AES_192_CBC,
            cipher::AES_128_CBC,
            cipher::TRIPLE_DES_CBC,
        ]),
        mac: Cow::Borrowed(&[
            mac::HMAC_SHA512_ETM,
            mac::HMAC_SHA256_ETM,
            mac::HMAC_SHA512,
            mac::HMAC_SHA256,
            mac::HMAC_SHA1_ETM,
            mac::HMAC_SHA1,
        ]),
        compression: Preferred::DEFAULT.compression,
    }
}

fn build_ssh_client_config(legacy: bool) -> Arc<client::Config> {
    if legacy {
        Arc::new(client::Config {
            inactivity_timeout: None,
            keepalive_interval: Some(Duration::from_secs(15)),
            keepalive_max: 8,
            preferred: legacy_ssh_preferred(),
            gex: client::GexParams::new(2048, 2048, 8192).unwrap_or_default(),
            ..Default::default()
        })
    } else {
        Arc::new(client::Config {
            inactivity_timeout: None,
            keepalive_interval: Some(Duration::from_secs(15)),
            keepalive_max: 8,
            ..Default::default()
        })
    }
}

fn should_retry_with_legacy(err: &russh::Error) -> bool {
    matches!(
        err,
        russh::Error::NoCommonAlgo { .. }
            | russh::Error::Kex
            | russh::Error::KexInit
            | russh::Error::Disconnect
            | russh::Error::HUP
            | russh::Error::Inconsistent
    )
}

enum ConnectAttemptError {
    HostKey(String),
    RetryableHandshake(String),
    Fatal(String),
}

async fn connect_ssh_once<H, F>(
    clean_host: &str,
    actual_port: u16,
    config: Arc<client::Config>,
    mut make_handler: F,
) -> Result<client::Handle<H>, ConnectAttemptError>
where
    H: client::Handler<Error = russh::Error> + 'static,
    F: FnMut(&Arc<Mutex<Option<(String, String, String)>>>) -> H,
{
    let addr = (clean_host, actual_port);

    for attempt in 0..3 {
        let key_status = Arc::new(Mutex::new(None));
        let handler = make_handler(&key_status);
        let res = tokio::time::timeout(
            Duration::from_secs(15),
            client::connect(config.clone(), addr, handler),
        )
        .await;

        match res {
            Ok(Ok(s)) => return Ok(s),
            Ok(Err(e)) => {
                if let Ok(guard) = key_status.lock() {
                    if let Some((kind, algo, fp)) = guard.as_ref() {
                        return Err(ConnectAttemptError::HostKey(format!(
                            "{}|{}|{}|{}|{}",
                            kind, clean_host, actual_port, algo, fp
                        )));
                    }
                }
                if matches!(e, russh::Error::Version) {
                    return Err(ConnectAttemptError::Fatal(
                        "SSHv1 is not supported by OpenTermius. Enable SSH-2.0 on the target device (e.g. 'ip ssh version 2' on Cisco IOS).".to_string(),
                    ));
                }
                let err_str = e.to_string();
                let is_route_or_arp = err_str.contains("os error 65")
                    || err_str.to_lowercase().contains("no route to host")
                    || err_str.to_lowercase().contains("hostunreachable");
                if is_route_or_arp && attempt < 2 {
                    tokio::time::sleep(Duration::from_millis(450)).await;
                    continue;
                }
                #[cfg(target_os = "macos")]
                if is_route_or_arp {
                    return Err(ConnectAttemptError::Fatal(format!(
                        "SSH connection failed to {}:{}: {} (On macOS: check System Settings → Privacy & Security → Local Network → toggle OpenTermius OFF then ON)",
                        clean_host, actual_port, err_str
                    )));
                }
                let msg = format!(
                    "SSH connection failed to {}:{}: {}",
                    clean_host, actual_port, err_str
                );
                if should_retry_with_legacy(&e) {
                    return Err(ConnectAttemptError::RetryableHandshake(msg));
                }
                return Err(ConnectAttemptError::Fatal(msg));
            }
            Err(_) => {
                return Err(ConnectAttemptError::Fatal(format!(
                    "Connection timed out to {}:{}",
                    clean_host, actual_port
                )));
            }
        }
    }

    Err(ConnectAttemptError::Fatal(format!(
        "SSH connection failed to {}:{}",
        clean_host, actual_port
    )))
}

async fn connect_ssh_with_fallback<H, F>(
    clean_host: &str,
    actual_port: u16,
    mut make_handler: F,
) -> Result<(client::Handle<H>, bool), String>
where
    H: client::Handler<Error = russh::Error> + 'static,
    F: FnMut(&Arc<Mutex<Option<(String, String, String)>>>) -> H,
{
    match connect_ssh_once(
        clean_host,
        actual_port,
        build_ssh_client_config(false),
        &mut make_handler,
    )
    .await
    {
        Ok(session) => Ok((session, false)),
        Err(ConnectAttemptError::HostKey(msg)) | Err(ConnectAttemptError::Fatal(msg)) => Err(msg),
        Err(ConnectAttemptError::RetryableHandshake(modern_err)) => {
            log::warn!(
                "Modern SSH handshake failed for {}:{} ({}); retrying with SSH-2.0 Legacy algorithms",
                clean_host,
                actual_port,
                modern_err
            );
            connect_ssh_once(
                clean_host,
                actual_port,
                build_ssh_client_config(true),
                &mut make_handler,
            )
            .await
            .map(|session| (session, true))
            .map_err(|err| match err {
                ConnectAttemptError::HostKey(msg)
                | ConnectAttemptError::RetryableHandshake(msg)
                | ConnectAttemptError::Fatal(msg) => msg,
            })
        }
    }
}

async fn establish_ssh_session(
    host: &str,
    port: u16,
    username: &str,
    password: Option<&str>,
    private_key: Option<&str>,
    passphrase: Option<&str>,
) -> Result<(client::Handle<SshClientHandler>, bool), String> {
    let (clean_host, actual_port) = normalize_host_port(host, port);
    let host_port = format!("{}:{}", clean_host, actual_port);

    let (mut session, used_legacy) =
        connect_ssh_with_fallback(&clean_host, actual_port, |key_status| SshClientHandler {
            host_port: host_port.clone(),
            key_status: key_status.clone(),
        })
        .await?;

    let user = if username.trim().is_empty() {
        "root"
    } else {
        username.trim()
    };

    if let Some(key_pem) = private_key.filter(|k| !k.trim().is_empty()) {
        let pass = passphrase.filter(|p| !p.is_empty());
        let key_pair = decode_secret_key(key_pem.trim(), pass)
            .map_err(|e| format!("Invalid SSH private key: {}", e))?;
        let best_hash = session
            .best_supported_rsa_hash()
            .await
            .map_err(|e| format!("Failed to negotiate RSA hash: {}", e))?
            .flatten();
        let auth_res = session
            .authenticate_publickey(
                user,
                PrivateKeyWithHashAlg::new(Arc::new(key_pair), best_hash),
            )
            .await
            .map_err(|e| format!("Public key authentication error: {}", e))?;

        if !auth_res.success() {
            return Err("SSH public key authentication rejected by server".to_string());
        }
    } else {
        let pw = password.unwrap_or("");
        let auth_res = session
            .authenticate_password(user, pw)
            .await
            .map_err(|e| format!("Password authentication error: {}", e))?;

        if !auth_res.success() {
            // Fallback to SSH keyboard-interactive (required by macOS Remote Login, PAM, RHEL, SUSE, etc.)
            let mut kbd_ok = false;
            if let Ok(mut resp) = session.authenticate_keyboard_interactive_start(user, None).await {
                for _ in 0..3 {
                    match resp {
                        client::KeyboardInteractiveAuthResponse::Success => {
                            kbd_ok = true;
                            break;
                        }
                        client::KeyboardInteractiveAuthResponse::InfoRequest { prompts, .. } => {
                            let answers = vec![pw.to_string(); prompts.len()];
                            match session.authenticate_keyboard_interactive_respond(answers).await {
                                Ok(next) => resp = next,
                                Err(_) => break,
                            }
                        }
                        client::KeyboardInteractiveAuthResponse::Failure { .. } => break,
                    }
                }
            }
            if !kbd_ok {
                return Err("SSH password authentication rejected (invalid username or password)".to_string());
            }
        }
    }

    Ok((session, used_legacy))
}

#[cfg(target_os = "macos")]
async fn open_macos_ssh_pty_fallback(
    app: AppHandle,
    state: State<'_, TerminalState>,
    config: TerminalOpenConfig,
    rows: u16,
    cols: u16,
) -> Result<(), String> {
    use std::os::unix::fs::PermissionsExt;

    let (clean_host, actual_port) = normalize_host_port(
        config.host.as_deref().unwrap_or(""),
        config.port.unwrap_or(22),
    );
    let user = config
        .username
        .as_deref()
        .map(str::trim)
        .filter(|u| !u.is_empty())
        .unwrap_or("root");

    let pty_system = native_pty_system();
    let pair = pty_system
        .openpty(PtySize {
            rows,
            cols,
            pixel_width: 0,
            pixel_height: 0,
        })
        .map_err(|e| e.to_string())?;

    let mut cmd = CommandBuilder::new("/usr/bin/ssh");
    cmd.env("TERM", "xterm-256color");
    cmd.arg("-p");
    cmd.arg(actual_port.to_string());
    cmd.arg("-o");
    cmd.arg("StrictHostKeyChecking=accept-new");

    let mut temp_key_path: Option<std::path::PathBuf> = None;
    if let Some(key_pem) = config.private_key.as_deref().filter(|k| !k.trim().is_empty()) {
        let key_file = std::env::temp_dir().join(format!("opentermius_key_{}", config.session_id));
        if std::fs::write(&key_file, format!("{}\n", key_pem.trim())).is_ok() {
            let _ = std::fs::set_permissions(&key_file, std::fs::Permissions::from_mode(0o600));
            cmd.arg("-i");
            cmd.arg(key_file.to_string_lossy().to_string());
            cmd.arg("-o");
            cmd.arg("IdentitiesOnly=yes");
            temp_key_path = Some(key_file);
        }
    }
    cmd.arg(format!("{}@{}", user, clean_host));

    let child = pair.slave.spawn_command(cmd).map_err(|e| e.to_string())?;
    drop(pair.slave);

    let reader = pair.master.try_clone_reader().map_err(|e| e.to_string())?;
    let writer = Arc::new(Mutex::new(
        pair.master.take_writer().map_err(|e| e.to_string())?,
    ));

    let session_id_clone = config.session_id.clone();
    let app_clone = app.clone();
    let sessions_arc = state.sessions.clone();

    {
        let mut sessions = state.sessions.lock().await;
        sessions.insert(
            config.session_id,
            SessionHandle::LocalPty {
                writer,
                master: Arc::new(Mutex::new(pair.master)),
                child: Arc::new(Mutex::new(child)),
            },
        );
    }

    std::thread::spawn(move || {
        let mut buf = [0u8; 4096];
        let mut utf8_pending = Vec::new();
        let mut r = reader;
        let event_name = format!("terminal-data:{}", session_id_clone);
        loop {
            match r.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => {
                    let chunk = drain_utf8_chunk(&mut utf8_pending, &buf[..n]);
                    if !chunk.is_empty() && app_clone.emit(&event_name, chunk).is_err() {
                        break;
                    }
                }
                Err(_) => break,
            }
        }
        if let Some(p) = temp_key_path {
            let _ = std::fs::remove_file(p);
        }
        tauri::async_runtime::block_on(async {
            sessions_arc.lock().await.remove(&session_id_clone);
        });
        let exit_event = format!("terminal-exit:{}", session_id_clone);
        let _ = app_clone.emit(&exit_event, ());
    });

    Ok(())
}

#[tauri::command]
async fn terminal_open(
    app: AppHandle,
    state: State<'_, TerminalState>,
    config: TerminalOpenConfig,
) -> Result<(), String> {
    let is_serial = config.connection_type.as_deref() == Some("serial")
        || config
            .serial_port
            .as_deref()
            .map(|s| !s.trim().is_empty())
            .unwrap_or(false);

    if is_serial {
        #[cfg(any(target_os = "android", target_os = "ios"))]
        {
            return Err("Serial console is supported on desktop (macOS, Windows, Linux).".to_string());
        }

        #[cfg(not(any(target_os = "android", target_os = "ios")))]
        {
            let port_name = config
                .serial_port
                .as_deref()
                .or(config.host.as_deref())
                .unwrap_or("")
                .trim()
                .to_string();
            if port_name.is_empty() {
                return Err("Serial port path is required (e.g. /dev/cu.usbserial-0001 or COM3)".to_string());
            }

            let params = parse_serial_params(
                config.baud_rate,
                config.data_bits,
                config.parity.as_deref(),
                config.stop_bits,
                config.flow_control.as_deref(),
            )?;

            let data_bits = match params.data_bits {
                5 => serialport::DataBits::Five,
                6 => serialport::DataBits::Six,
                7 => serialport::DataBits::Seven,
                _ => serialport::DataBits::Eight,
            };
            let (parity, parity_char) = match params.parity {
                ParsedParity::None => (serialport::Parity::None, 'N'),
                ParsedParity::Odd => (serialport::Parity::Odd, 'O'),
                ParsedParity::Even => (serialport::Parity::Even, 'E'),
            };
            let stop_bits = match params.stop_bits {
                2 => serialport::StopBits::Two,
                _ => serialport::StopBits::One,
            };
            let flow_control = match params.flow_control {
                ParsedFlowControl::None => serialport::FlowControl::None,
                ParsedFlowControl::Software => serialport::FlowControl::Software,
                ParsedFlowControl::Hardware => serialport::FlowControl::Hardware,
            };

            let open_port_name = port_name.clone();
            let baud = params.baud_rate;
            let port = tokio::task::spawn_blocking(move || {
                serialport::new(&open_port_name, baud)
                    .data_bits(data_bits)
                    .parity(parity)
                    .stop_bits(stop_bits)
                    .flow_control(flow_control)
                    .timeout(Duration::from_millis(100))
                    .open()
                    .map_err(|e| format!("Failed to open serial port '{}': {}", open_port_name, e))
            })
            .await
            .map_err(|e| e.to_string())??;

            let mut reader = port
                .try_clone()
                .map_err(|e| format!("Failed to clone serial port handle '{}': {}", port_name, e))?;
            let writer = Arc::new(Mutex::new(port));
            let stop = Arc::new(AtomicBool::new(false));
            let stop_clone = stop.clone();
            let session_id_clone = config.session_id.clone();
            let app_clone = app.clone();
            let sessions_arc = state.sessions.clone();

            let join_handle = std::thread::spawn(move || {
                let mut buf = [0u8; 4096];
                let mut utf8_pending = Vec::new();
                let event_name = format!("terminal-data:{}", session_id_clone);

                while !stop_clone.load(Ordering::Relaxed) {
                    match reader.read(&mut buf) {
                        Ok(0) => break,
                        Ok(n) => {
                            let chunk = drain_utf8_chunk(&mut utf8_pending, &buf[..n]);
                            if !chunk.is_empty() && app_clone.emit(&event_name, chunk).is_err() {
                                break;
                            }
                        }
                        Err(ref e)
                            if e.kind() == std::io::ErrorKind::TimedOut
                                || e.kind() == std::io::ErrorKind::Interrupted =>
                        {
                            continue;
                        }
                        Err(_) => break,
                    }
                }

                if !stop_clone.load(Ordering::Relaxed) {
                    tauri::async_runtime::block_on(async {
                        sessions_arc.lock().await.remove(&session_id_clone);
                    });
                    let exit_event = format!("terminal-exit:{}", session_id_clone);
                    let _ = app_clone.emit(&exit_event, ());
                }
            });

            {
                let mut sessions = state.sessions.lock().await;
                sessions.insert(
                    config.session_id.clone(),
                    SessionHandle::SerialPort {
                        writer,
                        stop,
                        reader_thread: Arc::new(Mutex::new(Some(join_handle))),
                    },
                );
            }

            let _ = app.emit(
                &format!("terminal-data:{}", config.session_id),
                format!(
                    "\x1b[1;32m● Serial port {} opened ({} {}{}{}). Press Enter if no prompt appears.\x1b[0m\r\n",
                    port_name, params.baud_rate, params.data_bits, parity_char, params.stop_bits
                ),
            );
            return Ok(());
        }
    }

    let rows = config.rows.unwrap_or(24).max(1);
    let cols = config.cols.unwrap_or(80).max(1);
    let host_target = config.host.as_deref().unwrap_or("").trim().to_string();

    if !host_target.is_empty() {
        let port = config.port.unwrap_or(22);
        let username = config.username.as_deref().unwrap_or("root");
        match establish_ssh_session(
            &host_target,
            port,
            username,
            config.password.as_deref(),
            config.private_key.as_deref(),
            config.passphrase.as_deref(),
        )
        .await
        {
            Ok((session, used_legacy)) => {
                let channel = session
                    .channel_open_session()
                    .await
                    .map_err(|e| format!("Failed to open SSH channel: {}", e))?;

                if let Err(e) = channel
                    .request_pty(true, "xterm-256color", cols as u32, rows as u32, 0, 0, &[])
                    .await
                {
                    log::warn!("PTY request with xterm-256color failed ({}), retrying with xterm", e);
                    channel
                        .request_pty(true, "xterm", cols as u32, rows as u32, 0, 0, &[])
                        .await
                        .map_err(|e2| format!("Failed to request PTY: {}", e2))?;
                }

                channel
                    .request_shell(true)
                    .await
                    .map_err(|e| format!("Failed to start remote shell: {}", e))?;

                if used_legacy {
                    let _ = app.emit(
                        &format!("terminal-data:{}", config.session_id),
                        "\x1b[1;33m⚠ Connected via SSH-2.0 Legacy mode (SHA-1 / CBC / 3DES / DSA).\x1b[0m\r\n",
                    );
                }

                let (mut read_half, write_half) = channel.split();
                let session_id_clone = config.session_id.clone();
                let app_clone = app.clone();
                let sessions_arc = state.sessions.clone();

                tauri::async_runtime::spawn(async move {
                    let event_name = format!("terminal-data:{}", session_id_clone);
                    let mut utf8_pending = Vec::new();
                    while let Some(msg) = read_half.wait().await {
                        match msg {
                            ChannelMsg::Data { ref data } => {
                                let chunk = drain_utf8_chunk(&mut utf8_pending, data);
                                if !chunk.is_empty() && app_clone.emit(&event_name, chunk).is_err() {
                                    break;
                                }
                            }
                            ChannelMsg::ExtendedData { ref data, .. } => {
                                let chunk = drain_utf8_chunk(&mut utf8_pending, data);
                                if !chunk.is_empty() && app_clone.emit(&event_name, chunk).is_err() {
                                    break;
                                }
                            }
                            ChannelMsg::Eof | ChannelMsg::Close => break,
                            _ => {}
                        }
                    }
                    sessions_arc.lock().await.remove(&session_id_clone);
                    let exit_event = format!("terminal-exit:{}", session_id_clone);
                    let _ = app_clone.emit(&exit_event, ());
                });

                let mut sessions = state.sessions.lock().await;
                sessions.insert(
                    config.session_id,
                    SessionHandle::RemoteSsh {
                        write_half: Arc::new(tokio::sync::Mutex::new(write_half)),
                        session: Arc::new(tokio::sync::Mutex::new(session)),
                    },
                );
                return Ok(());
            }
            Err(err) => {
                #[cfg(target_os = "macos")]
                if err.contains("os error 65") || err.to_lowercase().contains("no route to host") {
                    return open_macos_ssh_pty_fallback(app, state, config, rows, cols).await;
                }
                return Err(err);
            }
        }
    }

    // Local Shell via native PTY
    let pty_system = native_pty_system();
    let size = PtySize {
        rows,
        cols,
        pixel_width: 0,
        pixel_height: 0,
    };

    let pair = pty_system.openpty(size).map_err(|e| e.to_string())?;

    #[cfg(target_os = "windows")]
    let shell = std::env::var("COMSPEC")
        .ok()
        .filter(|s| std::path::Path::new(s).exists())
        .unwrap_or_else(|| "powershell.exe".to_string());

    #[cfg(not(target_os = "windows"))]
    let shell = {
        #[cfg(target_os = "android")]
        let default_shell = "/system/bin/sh";
        #[cfg(not(target_os = "android"))]
        let default_shell = "/bin/zsh";

        std::env::var("SHELL")
            .ok()
            .filter(|s| std::path::Path::new(s).exists())
            .unwrap_or_else(|| {
                if std::path::Path::new(default_shell).exists() {
                    default_shell.to_string()
                } else {
                    "/bin/sh".to_string()
                }
            })
    };

    let mut cmd = CommandBuilder::new(shell);
    cmd.env("TERM", "xterm-256color");

    let child = pair.slave.spawn_command(cmd).map_err(|e| e.to_string())?;
    drop(pair.slave);

    let reader = pair.master.try_clone_reader().map_err(|e| e.to_string())?;
    let writer = Arc::new(Mutex::new(
        pair.master.take_writer().map_err(|e| e.to_string())?,
    ));

    let session_id_clone = config.session_id.clone();
    let app_clone = app.clone();
    let sessions_arc = state.sessions.clone();

    {
        let mut sessions = state.sessions.lock().await;
        sessions.insert(
            config.session_id,
            SessionHandle::LocalPty {
                writer,
                master: Arc::new(Mutex::new(pair.master)),
                child: Arc::new(Mutex::new(child)),
            },
        );
    }

    std::thread::spawn(move || {
        let mut buf = [0u8; 4096];
        let mut utf8_pending = Vec::new();
        let mut r = reader;
        let event_name = format!("terminal-data:{}", session_id_clone);
        loop {
            match r.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => {
                    let chunk = drain_utf8_chunk(&mut utf8_pending, &buf[..n]);
                    if !chunk.is_empty() && app_clone.emit(&event_name, chunk).is_err() {
                        break;
                    }
                }
                Err(_) => break,
            }
        }
        tauri::async_runtime::block_on(async {
            sessions_arc.lock().await.remove(&session_id_clone);
        });
        let exit_event = format!("terminal-exit:{}", session_id_clone);
        let _ = app_clone.emit(&exit_event, ());
    });

    Ok(())
}

#[tauri::command]
async fn terminal_write(
    state: State<'_, TerminalState>,
    session_id: String,
    data: String,
) -> Result<(), String> {
    enum WriteTarget {
        LocalPty(Arc<Mutex<Box<dyn Write + Send>>>),
        RemoteSsh(Arc<tokio::sync::Mutex<ChannelWriteHalf<client::Msg>>>),
        #[cfg(not(any(target_os = "android", target_os = "ios")))]
        Serial(Arc<Mutex<Box<dyn serialport::SerialPort>>>),
    }

    let target = {
        let sessions = state.sessions.lock().await;
        match sessions.get(&session_id) {
            Some(SessionHandle::LocalPty { writer, .. }) => Ok(WriteTarget::LocalPty(writer.clone())),
            Some(SessionHandle::RemoteSsh { write_half, .. }) => {
                Ok(WriteTarget::RemoteSsh(write_half.clone()))
            }
            #[cfg(not(any(target_os = "android", target_os = "ios")))]
            Some(SessionHandle::SerialPort { writer, .. }) => Ok(WriteTarget::Serial(writer.clone())),
            None => Err("Session not found".to_string()),
        }
    }?;

    match target {
        WriteTarget::LocalPty(writer) => {
            tokio::task::spawn_blocking(move || {
                let mut w = writer.lock().map_err(|_| "Terminal writer lock poisoned".to_string())?;
                w.write_all(data.as_bytes()).map_err(|e| e.to_string())?;
                w.flush().map_err(|e| e.to_string())
            })
            .await
            .map_err(|e| e.to_string())??;
        }
        WriteTarget::RemoteSsh(write_half) => {
            let wh = write_half.lock().await;
            wh.data(data.as_bytes()).await.map_err(|e| e.to_string())?;
        }
        #[cfg(not(any(target_os = "android", target_os = "ios")))]
        WriteTarget::Serial(writer) => {
            tokio::task::spawn_blocking(move || {
                let mut w = writer.lock().map_err(|_| "Serial writer lock poisoned".to_string())?;
                w.write_all(data.as_bytes()).map_err(|e| e.to_string())?;
                w.flush().map_err(|e| e.to_string())
            })
            .await
            .map_err(|e| e.to_string())??;
        }
    }
    Ok(())
}

#[tauri::command]
async fn terminal_resize(
    state: State<'_, TerminalState>,
    session_id: String,
    cols: u16,
    rows: u16,
) -> Result<(), String> {
    let target = {
        let sessions = state.sessions.lock().await;
        match sessions.get(&session_id) {
            Some(SessionHandle::LocalPty { master, .. }) => Ok((Some(master.clone()), None)),
            Some(SessionHandle::RemoteSsh { write_half, .. }) => Ok((None, Some(write_half.clone()))),
            #[cfg(not(any(target_os = "android", target_os = "ios")))]
            Some(SessionHandle::SerialPort { .. }) => return Ok(()),
            None => Err("Session not found".to_string()),
        }
    }?;

    if let Some(master) = target.0 {
        let m = master.lock().map_err(|_| "Terminal master lock poisoned".to_string())?;
        m.resize(PtySize {
            rows,
            cols,
            pixel_width: 0,
            pixel_height: 0,
        })
        .map_err(|e| e.to_string())?;
        return Ok(());
    }

    if let Some(write_half) = target.1 {
        let wh = write_half.lock().await;
        wh.window_change(cols as u32, rows as u32, 0, 0)
            .await
            .map_err(|e| e.to_string())?;
    }
    Ok(())
}

#[tauri::command]
async fn terminal_close(state: State<'_, TerminalState>, session_id: String) -> Result<(), String> {
    let removed = {
        let mut sessions = state.sessions.lock().await;
        sessions.remove(&session_id)
    };
    if let Some(handle) = removed {
        match handle {
            SessionHandle::LocalPty { child, .. } => {
                let _ = tokio::task::spawn_blocking(move || {
                    if let Ok(mut c) = child.lock() {
                        let _ = c.kill();
                        let _ = c.wait();
                    }
                })
                .await;
            }
            SessionHandle::RemoteSsh {
                write_half,
                session,
            } => {
                let wh = write_half.lock().await;
                let _ = wh.close().await;
                drop(wh);
                let s = session.lock().await;
                let _ = s
                    .disconnect(Disconnect::ByApplication, "Closed by user", "en")
                    .await;
            }
            #[cfg(not(any(target_os = "android", target_os = "ios")))]
            SessionHandle::SerialPort {
                writer,
                stop,
                reader_thread,
            } => {
                stop.store(true, Ordering::Relaxed);
                let _ = tokio::task::spawn_blocking(move || {
                    drop(writer);
                    if let Ok(mut guard) = reader_thread.lock() {
                        if let Some(handle) = guard.take() {
                            let _ = handle.join();
                        }
                    }
                })
                .await;
            }
        }
    }
    Ok(())
}

// ============================================================================
// Native Remote SFTP Commands (via russh + russh-sftp)
// ============================================================================

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SftpConnectionConfig {
    pub address: String,
    pub port: Option<u16>,
    pub username: String,
    pub password: Option<String>,
    pub private_key: Option<String>,
    pub passphrase: Option<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoteSftpItem {
    pub name: String,
    pub path: String,
    pub size: u64,
    pub is_dir: bool,
    pub mod_time: String,
    pub permissions: String,
}

#[derive(Serialize)]
pub struct RemoteSftpListResult {
    pub path: String,
    pub items: Vec<RemoteSftpItem>,
}

struct PooledSftp {
    _ssh: client::Handle<SshClientHandler>,
    sftp: Arc<SftpSession>,
}

#[derive(Default)]
pub struct SftpPoolState {
    sessions: Arc<tokio::sync::Mutex<HashMap<String, PooledSftp>>>,
}

fn sftp_pool_key(cfg: &SftpConnectionConfig) -> String {
    let (clean_host, actual_port) = normalize_host_port(&cfg.address, cfg.port.unwrap_or(22));
    let user = if cfg.username.trim().is_empty() {
        "root"
    } else {
        cfg.username.trim()
    };
    format!("{}:{}:{}", clean_host, actual_port, user)
}

async fn open_sftp_session(
    cfg: &SftpConnectionConfig,
) -> Result<(client::Handle<SshClientHandler>, SftpSession), String> {
    let (session, _) = establish_ssh_session(
        cfg.address.trim(),
        cfg.port.unwrap_or(22),
        cfg.username.trim(),
        cfg.password.as_deref(),
        cfg.private_key.as_deref(),
        cfg.passphrase.as_deref(),
    )
    .await?;

    let channel = session
        .channel_open_session()
        .await
        .map_err(|e| format!("Failed to open SSH channel for SFTP: {}", e))?;

    channel
        .request_subsystem(true, "sftp")
        .await
        .map_err(|e| format!("Failed to start SFTP subsystem: {}", e))?;

    let sftp = SftpSession::new(channel.into_stream())
        .await
        .map_err(|e| format!("Failed to initialize SFTP session: {}", e))?;

    Ok((session, sftp))
}

async fn get_pooled_sftp(
    pool: &SftpPoolState,
    cfg: &SftpConnectionConfig,
    force_new: bool,
) -> Result<Arc<SftpSession>, String> {
    let key = sftp_pool_key(cfg);
    if !force_new {
        let sessions = pool.sessions.lock().await;
        if let Some(existing) = sessions.get(&key) {
            return Ok(existing.sftp.clone());
        }
    }
    let (ssh, sftp) = open_sftp_session(cfg).await?;
    let arc_sftp = Arc::new(sftp);
    let mut sessions = pool.sessions.lock().await;
    sessions.insert(
        key,
        PooledSftp {
            _ssh: ssh,
            sftp: arc_sftp.clone(),
        },
    );
    Ok(arc_sftp)
}

async fn evict_pooled_sftp(pool: &SftpPoolState, cfg: &SftpConnectionConfig) {
    let key = sftp_pool_key(cfg);
    pool.sessions.lock().await.remove(&key);
}

#[tauri::command]
async fn sftp_list(
    pool: State<'_, SftpPoolState>,
    config: SftpConnectionConfig,
    path: String,
) -> Result<RemoteSftpListResult, String> {
    let mut sftp = get_pooled_sftp(&pool, &config, false).await?;
    let target = if path.trim().is_empty() {
        "."
    } else {
        path.trim()
    };

    let mut canonical = sftp
        .canonicalize(target)
        .await
        .unwrap_or_else(|_| target.to_string());

    let read_dir = match sftp.read_dir(&canonical).await {
        Ok(rd) => rd,
        Err(_) => {
            sftp = get_pooled_sftp(&pool, &config, true).await?;
            canonical = sftp
                .canonicalize(target)
                .await
                .unwrap_or_else(|_| target.to_string());
            sftp.read_dir(&canonical)
                .await
                .map_err(|e| format!("Failed to read remote directory '{}': {}", canonical, e))?
        }
    };

    let mut items = Vec::new();
    for entry in read_dir {
        let name = entry.file_name();
        if name == "." || name == ".." {
            continue;
        }
        let meta = entry.metadata();
        let is_dir = meta.is_dir();
        let size = if is_dir { 0 } else { meta.len() };
        let mod_time = meta.mtime.unwrap_or(0).to_string();
        let permissions = format!(
            "{}{}",
            if is_dir { "d" } else { "-" },
            meta.permissions()
        );

        let full_path = if canonical == "/" {
            format!("/{}", name)
        } else {
            format!("{}/{}", canonical.trim_end_matches('/'), name)
        };

        items.push(RemoteSftpItem {
            name,
            path: full_path,
            size,
            is_dir,
            mod_time,
            permissions,
        });
    }

    items.sort_by(|a, b| {
        b.is_dir
            .cmp(&a.is_dir)
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });

    Ok(RemoteSftpListResult {
        path: canonical,
        items,
    })
}

#[tauri::command]
async fn sftp_mkdir(
    pool: State<'_, SftpPoolState>,
    config: SftpConnectionConfig,
    path: String,
) -> Result<(), String> {
    let sftp = get_pooled_sftp(&pool, &config, false).await?;
    if sftp.create_dir(&path).await.is_err() {
        let sftp = get_pooled_sftp(&pool, &config, true).await?;
        sftp.create_dir(&path)
            .await
            .map_err(|e| format!("Failed to create remote directory '{}': {}", path, e))?;
    }
    Ok(())
}

#[tauri::command]
async fn sftp_delete(
    pool: State<'_, SftpPoolState>,
    config: SftpConnectionConfig,
    path: String,
) -> Result<(), String> {
    let mut sftp = get_pooled_sftp(&pool, &config, false).await?;
    let meta = match sftp.metadata(&path).await {
        Ok(m) => Ok(m),
        Err(_) => {
            sftp = get_pooled_sftp(&pool, &config, true).await?;
            sftp.metadata(&path).await
        }
    };
    let is_dir = meta.map(|m| m.is_dir()).unwrap_or(false);

    if is_dir {
        sftp.remove_dir(&path)
            .await
            .map_err(|e| format!("Failed to remove remote directory '{}': {}", path, e))?;
    } else {
        sftp.remove_file(&path)
            .await
            .map_err(|e| format!("Failed to delete remote file '{}': {}", path, e))?;
    }
    Ok(())
}

const MAX_TRANSFER_BYTES: u64 = 100 * 1024 * 1024; // 100 MB safety cap

#[tauri::command]
async fn sftp_read_bytes(
    pool: State<'_, SftpPoolState>,
    config: SftpConnectionConfig,
    path: String,
) -> Result<Vec<u8>, String> {
    let mut sftp = get_pooled_sftp(&pool, &config, false).await?;
    let meta = match sftp.metadata(&path).await {
        Ok(m) => m,
        Err(_) => {
            sftp = get_pooled_sftp(&pool, &config, true).await?;
            sftp.metadata(&path)
                .await
                .map_err(|e| format!("Failed to stat '{}': {}", path, e))?
        }
    };
    if meta.len() > MAX_TRANSFER_BYTES {
        return Err(format!(
            "File '{}' exceeds 100 MB in-memory transfer limit",
            path
        ));
    }
    sftp.read(&path)
        .await
        .map_err(|e| format!("Failed to download '{}': {}", path, e))
}

#[tauri::command]
async fn sftp_write_bytes(
    pool: State<'_, SftpPoolState>,
    config: SftpConnectionConfig,
    path: String,
    data: Vec<u8>,
) -> Result<(), String> {
    let mut sftp = get_pooled_sftp(&pool, &config, false).await?;
    let mut file = match sftp.create(&path).await {
        Ok(f) => f,
        Err(_) => {
            sftp = get_pooled_sftp(&pool, &config, true).await?;
            sftp.create(&path)
                .await
                .map_err(|e| format!("Failed to create remote file '{}': {}", path, e))?
        }
    };
    if let Err(e) = file.write_all(&data).await {
        evict_pooled_sftp(&pool, &config).await;
        return Err(format!("Failed to write remote file '{}': {}", path, e));
    }
    file.flush()
        .await
        .map_err(|e| format!("Failed to flush remote file '{}': {}", path, e))?;
    let _ = file.shutdown().await;
    Ok(())
}

#[tauri::command]
async fn sftp_rename(
    pool: State<'_, SftpPoolState>,
    config: SftpConnectionConfig,
    old_path: String,
    new_path: String,
) -> Result<(), String> {
    let sftp = get_pooled_sftp(&pool, &config, false).await?;
    if sftp.rename(&old_path, &new_path).await.is_err() {
        let sftp = get_pooled_sftp(&pool, &config, true).await?;
        sftp.rename(&old_path, &new_path)
            .await
            .map_err(|e| format!("Failed to rename '{}': {}", old_path, e))?;
    }
    Ok(())
}

// ============================================================================
// SSH Keypair Generation & Native Port Forwarding (Local -L & Dynamic SOCKS5)
// ============================================================================

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GeneratedKeyPair {
    pub public_key: String,
    pub private_key: String,
}

#[tauri::command]
async fn ssh_generate_keypair(
    key_type: String,
    passphrase: Option<String>,
) -> Result<GeneratedKeyPair, String> {
    tokio::task::spawn_blocking(move || {
        let mut rng = rand::rng();
        let priv_key = if key_type.to_uppercase().starts_with("RSA") {
            let rsa = ssh_key::private::RsaKeypair::random(&mut rng, 4096)
                .map_err(|e| format!("Failed to generate RSA-4096 key: {}", e))?;
            PrivateKey::from(rsa)
        } else {
            PrivateKey::random(&mut rng, ssh_key::Algorithm::Ed25519)
                .map_err(|e| format!("Failed to generate Ed25519 key: {}", e))?
        };

        let pub_openssh = priv_key
            .public_key()
            .to_openssh()
            .map_err(|e| format!("Failed to encode public key: {}", e))?;

        let final_key = if let Some(pass) = passphrase.filter(|p| !p.is_empty()) {
            priv_key
                .encrypt(&mut rng, pass)
                .map_err(|e| format!("Failed to encrypt private key: {}", e))?
        } else {
            priv_key
        };

        let priv_pem = final_key
            .to_openssh(ssh_key::LineEnding::LF)
            .map_err(|e| format!("Failed to encode private key: {}", e))?
            .to_string();

        Ok(GeneratedKeyPair {
            public_key: format!("{} opentermius", pub_openssh),
            private_key: priv_pem,
        })
    })
    .await
    .map_err(|e| e.to_string())?
}

#[derive(Default)]
pub struct TunnelState {
    tunnels: Arc<tokio::sync::Mutex<HashMap<String, tauri::async_runtime::JoinHandle<()>>>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TunnelStartConfig {
    pub tunnel_id: String,
    pub tunnel_type: String,
    pub local_port: u16,
    pub remote_host: Option<String>,
    pub remote_port: Option<u16>,
    pub address: String,
    pub port: Option<u16>,
    pub username: String,
    pub password: Option<String>,
    pub private_key: Option<String>,
    pub passphrase: Option<String>,
}

async fn handle_socks5_client(
    mut stream: tokio::net::TcpStream,
    ssh: Arc<tokio::sync::Mutex<client::Handle<SshClientHandler>>>,
    peer_port: u32,
) -> Result<(), String> {
    let mut head = [0u8; 2];
    stream.read_exact(&mut head).await.map_err(|e| e.to_string())?;
    if head[0] != 0x05 {
        return Err("Unsupported SOCKS version".to_string());
    }
    let nmethods = head[1] as usize;
    let mut methods = vec![0u8; nmethods];
    stream.read_exact(&mut methods).await.map_err(|e| e.to_string())?;
    if !methods.contains(&0x00) {
        let _ = stream.write_all(&[0x05, 0xFF]).await;
        return Err("No supported SOCKS5 auth method".to_string());
    }
    stream.write_all(&[0x05, 0x00]).await.map_err(|e| e.to_string())?;

    let mut req = [0u8; 4];
    stream.read_exact(&mut req).await.map_err(|e| e.to_string())?;
    if req[0] != 0x05 || req[1] != 0x01 {
        let _ = stream.write_all(&[0x05, 0x07, 0x00, 0x01, 0, 0, 0, 0, 0, 0]).await;
        return Err("Only SOCKS5 CONNECT is supported".to_string());
    }

    let target_host = match req[3] {
        0x01 => {
            let mut ip = [0u8; 4];
            stream.read_exact(&mut ip).await.map_err(|e| e.to_string())?;
            std::net::Ipv4Addr::from(ip).to_string()
        }
        0x03 => {
            let mut len = [0u8; 1];
            stream.read_exact(&mut len).await.map_err(|e| e.to_string())?;
            let mut domain = vec![0u8; len[0] as usize];
            stream.read_exact(&mut domain).await.map_err(|e| e.to_string())?;
            String::from_utf8_lossy(&domain).to_string()
        }
        0x04 => {
            let mut ip = [0u8; 16];
            stream.read_exact(&mut ip).await.map_err(|e| e.to_string())?;
            std::net::Ipv6Addr::from(ip).to_string()
        }
        _ => {
            let _ = stream.write_all(&[0x05, 0x08, 0x00, 0x01, 0, 0, 0, 0, 0, 0]).await;
            return Err("Unsupported address type".to_string());
        }
    };

    let mut port_buf = [0u8; 2];
    stream.read_exact(&mut port_buf).await.map_err(|e| e.to_string())?;
    let target_port = u16::from_be_bytes(port_buf) as u32;

    let channel = {
        let s = ssh.lock().await;
        s.channel_open_direct_tcpip(target_host, target_port, "127.0.0.1", peer_port)
            .await
    };
    let channel = match channel {
        Ok(ch) => ch,
        Err(e) => {
            let _ = stream.write_all(&[0x05, 0x05, 0x00, 0x01, 0, 0, 0, 0, 0, 0]).await;
            return Err(e.to_string());
        }
    };

    stream
        .write_all(&[0x05, 0x00, 0x00, 0x01, 0, 0, 0, 0, 0, 0])
        .await
        .map_err(|e| e.to_string())?;
    let mut ch_stream = channel.into_stream();
    let _ = tokio::io::copy_bidirectional(&mut stream, &mut ch_stream).await;
    Ok(())
}

#[tauri::command]
async fn tunnel_start(
    app: AppHandle,
    state: State<'_, TunnelState>,
    config: TunnelStartConfig,
) -> Result<(), String> {
    if let Some(prev) = state.tunnels.lock().await.remove(&config.tunnel_id) {
        prev.abort();
    }

    let listener = TcpListener::bind(("127.0.0.1", config.local_port))
        .await
        .map_err(|e| format!("Failed to bind local port {}: {}", config.local_port, e))?;

    let (session, _) = establish_ssh_session(
        config.address.trim(),
        config.port.unwrap_or(22),
        config.username.trim(),
        config.password.as_deref(),
        config.private_key.as_deref(),
        config.passphrase.as_deref(),
    )
    .await?;

    let ssh = Arc::new(tokio::sync::Mutex::new(session));
    let tunnel_id = config.tunnel_id.clone();
    let tunnel_type = config.tunnel_type.clone();
    let remote_host = config
        .remote_host
        .clone()
        .unwrap_or_else(|| "127.0.0.1".to_string());
    let remote_port = config.remote_port.unwrap_or(5432) as u32;
    let tunnels_arc = state.tunnels.clone();

    let handle = tauri::async_runtime::spawn(async move {
        loop {
            let Ok((mut tcp_stream, peer_addr)) = listener.accept().await else {
                break;
            };
            let ssh_clone = ssh.clone();
            let t_type = tunnel_type.clone();
            let r_host = remote_host.clone();
            let peer_port = peer_addr.port() as u32;

            tauri::async_runtime::spawn(async move {
                if t_type == "dynamic" {
                    let _ = handle_socks5_client(tcp_stream, ssh_clone, peer_port).await;
                } else {
                    let ch = {
                        let s = ssh_clone.lock().await;
                        s.channel_open_direct_tcpip(r_host, remote_port, "127.0.0.1", peer_port)
                            .await
                    };
                    if let Ok(channel) = ch {
                        let mut ch_stream = channel.into_stream();
                        let _ = tokio::io::copy_bidirectional(&mut tcp_stream, &mut ch_stream).await;
                    }
                }
            });
        }
        tunnels_arc.lock().await.remove(&tunnel_id);
        let _ = app.emit(&format!("tunnel-closed:{}", tunnel_id), ());
    });

    state.tunnels.lock().await.insert(config.tunnel_id, handle);
    Ok(())
}

#[tauri::command]
async fn tunnel_stop(state: State<'_, TunnelState>, tunnel_id: String) -> Result<(), String> {
    if let Some(handle) = state.tunnels.lock().await.remove(&tunnel_id) {
        handle.abort();
    }
    Ok(())
}

// ============================================================================
// Local Filesystem Commands
// ============================================================================

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LocalFsItem {
    pub name: String,
    pub path: String,
    pub size: u64,
    pub is_dir: bool,
    pub mod_time: String,
    pub mode: String,
}

#[derive(Serialize)]
pub struct LocalFsListResult {
    pub path: String,
    pub items: Vec<LocalFsItem>,
}

#[tauri::command]
async fn local_fs_list(path: String) -> Result<LocalFsListResult, String> {
    tokio::task::spawn_blocking(move || {
        let target = if path.trim().is_empty() {
            #[cfg(target_os = "android")]
            let fallback = PathBuf::from("/sdcard");
            #[cfg(not(target_os = "android"))]
            let fallback = PathBuf::from("/");

            user_home_dir().unwrap_or_else(|| {
                if fallback.exists() {
                    fallback
                } else {
                    PathBuf::from("/")
                }
            })
        } else {
            PathBuf::from(path.trim())
        };

        let canonical = std::fs::canonicalize(&target).unwrap_or(target);
        let read_dir = std::fs::read_dir(&canonical).map_err(|e| e.to_string())?;

        let mut items = Vec::new();
        for entry in read_dir.flatten() {
            let name = entry.file_name().to_string_lossy().to_string();
            let entry_path = entry.path();
            let meta = match entry.metadata() {
                Ok(m) => m,
                Err(_) => continue,
            };
            let is_dir = meta.is_dir();
            let size = if is_dir { 0 } else { meta.len() };
            let mod_secs = meta
                .modified()
                .ok()
                .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                .map(|d| d.as_secs())
                .unwrap_or(0);
            #[cfg(unix)]
            let mode = {
                use std::os::unix::fs::PermissionsExt;
                format!("{:o}", meta.permissions().mode() & 0o777)
            };
            #[cfg(not(unix))]
            let mode = String::from("644");

            items.push(LocalFsItem {
                name,
                path: entry_path.to_string_lossy().to_string(),
                size,
                is_dir,
                mod_time: mod_secs.to_string(),
                mode,
            });
        }

        items.sort_by(|a, b| {
            b.is_dir
                .cmp(&a.is_dir)
                .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
        });

        Ok(LocalFsListResult {
            path: canonical.to_string_lossy().to_string(),
            items,
        })
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn local_fs_mkdir(path: String) -> Result<(), String> {
    tokio::task::spawn_blocking(move || std::fs::create_dir_all(path).map_err(|e| e.to_string()))
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn local_fs_delete(path: String) -> Result<(), String> {
    tokio::task::spawn_blocking(move || {
        let p = PathBuf::from(&path);
        if p.is_dir() {
            std::fs::remove_dir_all(p).map_err(|e| e.to_string())
        } else {
            std::fs::remove_file(p).map_err(|e| e.to_string())
        }
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn local_fs_read_bytes(path: String) -> Result<Vec<u8>, String> {
    tokio::task::spawn_blocking(move || {
        let meta = std::fs::metadata(&path).map_err(|e| e.to_string())?;
        if meta.len() > MAX_TRANSFER_BYTES {
            return Err(format!(
                "File '{}' exceeds 100 MB in-memory transfer limit",
                path
            ));
        }
        std::fs::read(path).map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn local_fs_write_bytes(path: String, data: Vec<u8>) -> Result<(), String> {
    tokio::task::spawn_blocking(move || std::fs::write(path, data).map_err(|e| e.to_string()))
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn local_fs_rename(old_path: String, new_path: String) -> Result<(), String> {
    tokio::task::spawn_blocking(move || std::fs::rename(old_path, new_path).map_err(|e| e.to_string()))
        .await
        .map_err(|e| e.to_string())?
}

// ============================================================================
// Native Atomic App Store & Windows Store Detection
// ============================================================================

#[derive(Default)]
pub struct AppStoreState {
    lock: Mutex<()>,
}

#[cfg(any(test, target_os = "windows"))]
fn is_windows_store_exe_path(path: &str) -> bool {
    path.to_ascii_lowercase().contains("\\windowsapps\\")
}

#[tauri::command]
fn is_store_package() -> bool {
    #[cfg(target_os = "windows")]
    {
        return std::env::current_exe()
            .ok()
            .map(|p| is_windows_store_exe_path(&p.to_string_lossy()))
            .unwrap_or(false);
    }
    #[cfg(not(target_os = "windows"))]
    {
        false
    }
}

fn app_state_file_path(app: &AppHandle) -> Result<PathBuf, String> {
    #[cfg(any(target_os = "android", target_os = "ios"))]
    {
        let dir = app
            .path()
            .app_data_dir()
            .map_err(|e| format!("Failed to resolve app data dir: {}", e))?;
        return Ok(dir.join("app_state.json"));
    }

    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    {
        if let Some(home) = user_home_dir() {
            return Ok(home.join(".opentermius").join("app_state.json"));
        }
        let dir = app
            .path()
            .app_data_dir()
            .map_err(|e| format!("Failed to resolve app data dir: {}", e))?;
        Ok(dir.join("app_state.json"))
    }
}

fn read_store_from_path(path: &std::path::Path) -> HashMap<String, String> {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|raw| serde_json::from_str::<HashMap<String, String>>(&raw).ok())
        .unwrap_or_default()
}

fn write_store_atomic(path: &std::path::Path, map: &HashMap<String, String>) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("Failed to create app store directory: {}", e))?;
    }

    let json = serde_json::to_string_pretty(map)
        .map_err(|e| format!("Failed to serialize app store: {}", e))?;

    let tmp_name = path
        .file_name()
        .map(|n| format!("{}.tmp", n.to_string_lossy()))
        .unwrap_or_else(|| "app_state.json.tmp".to_string());
    let tmp_path = path.with_file_name(tmp_name);

    std::fs::write(&tmp_path, &json)
        .map_err(|e| format!("Failed to write temporary app store: {}", e))?;

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&tmp_path, std::fs::Permissions::from_mode(0o600));
    }

    if let Err(_rename_err) = std::fs::rename(&tmp_path, path) {
        std::fs::write(path, &json)
            .map_err(|e| format!("Failed to write app store: {}", e))?;
        let _ = std::fs::remove_file(&tmp_path);
    }

    Ok(())
}

#[tauri::command]
fn app_storage_load(
    app: AppHandle,
    store: State<'_, AppStoreState>,
) -> Result<HashMap<String, String>, String> {
    let path = app_state_file_path(&app)?;
    let _guard = store
        .lock
        .lock()
        .map_err(|_| "App store lock poisoned".to_string())?;
    Ok(read_store_from_path(&path))
}

#[tauri::command]
fn app_storage_set(
    app: AppHandle,
    store: State<'_, AppStoreState>,
    entries: HashMap<String, String>,
) -> Result<(), String> {
    if entries.is_empty() {
        return Ok(());
    }
    let path = app_state_file_path(&app)?;
    let _guard = store
        .lock
        .lock()
        .map_err(|_| "App store lock poisoned".to_string())?;
    let mut map = read_store_from_path(&path);
    map.extend(entries);
    write_store_atomic(&path, &map)
}

#[tauri::command]
fn app_storage_remove(
    app: AppHandle,
    store: State<'_, AppStoreState>,
    keys: Vec<String>,
) -> Result<(), String> {
    if keys.is_empty() {
        return Ok(());
    }
    let path = app_state_file_path(&app)?;
    let _guard = store
        .lock
        .lock()
        .map_err(|_| "App store lock poisoned".to_string())?;
    let mut map = read_store_from_path(&path);
    for key in keys {
        map.remove(&key);
    }
    write_store_atomic(&path, &map)
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    #[allow(unused_mut)]
    let mut builder = tauri::Builder::default()
        .manage(TerminalState::default())
        .manage(SftpPoolState::default())
        .manage(TunnelState::default())
        .manage(AppStoreState::default())
        .plugin(
            tauri_plugin_log::Builder::default()
                .level(log::LevelFilter::Info)
                .build(),
        );

    #[cfg(desktop)]
    {
        builder = builder
            .plugin(tauri_plugin_updater::Builder::new().build())
            .plugin(tauri_plugin_process::init());
    }

    builder
        .invoke_handler(tauri::generate_handler![
            terminal_open,
            terminal_write,
            terminal_resize,
            terminal_close,
            serial_list_ports,
            ssh_trust_host_key,
            ssh_generate_keypair,
            tunnel_start,
            tunnel_stop,
            sftp_list,
            sftp_mkdir,
            sftp_delete,
            sftp_rename,
            sftp_read_bytes,
            sftp_write_bytes,
            local_fs_list,
            local_fs_mkdir,
            local_fs_delete,
            local_fs_rename,
            local_fs_read_bytes,
            local_fs_write_bytes,
            app_storage_load,
            app_storage_set,
            app_storage_remove,
            is_store_package
        ])
        .run(tauri::generate_context!())
        .expect("error while building tauri application");
}

#[cfg(test)]
mod tests {
    use super::*;
    use russh::server;

    struct AcceptAllTestHandler;

    impl client::Handler for AcceptAllTestHandler {
        type Error = russh::Error;

        async fn check_server_key(
            &mut self,
            _server_public_key: &PublicKeyOrCertificate,
        ) -> Result<bool, Self::Error> {
            Ok(true)
        }
    }

    struct DummyServerHandler;

    impl server::Handler for DummyServerHandler {
        type Error = russh::Error;
    }

    async fn spawn_test_ssh_server(config: Arc<server::Config>) -> (u16, tokio::task::JoinHandle<()>) {
        let listener = TcpListener::bind(("127.0.0.1", 0))
            .await
            .expect("bind ephemeral port");
        let port = listener.local_addr().expect("local addr").port();
        let handle = tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                let cfg = config.clone();
                tokio::spawn(async move {
                    let _ = server::run_stream(cfg, stream, DummyServerHandler).await;
                });
            }
        });
        (port, handle)
    }

    #[tokio::test]
    async fn legacy_cisco_ssh_fallback_connects_when_modern_fails() {
        let mut rng = rand::rng();
        let rsa = ssh_key::private::RsaKeypair::random(&mut rng, 1024)
            .expect("generate 1024-bit RSA host key");
        let host_key = PrivateKey::from(rsa);

        let legacy_only = Preferred {
            kex: Cow::Borrowed(&[kex::DH_G1_SHA1]),
            host_key_certificates: Cow::Borrowed(&[]),
            key: Cow::Borrowed(&[ssh_key::Algorithm::Rsa { hash: None }]),
            cipher: Cow::Borrowed(&[cipher::TRIPLE_DES_CBC]),
            mac: Cow::Borrowed(&[mac::HMAC_SHA1]),
            compression: Cow::Borrowed(&[russh::compression::NONE]),
        };

        let server_cfg = Arc::new(server::Config {
            keys: vec![host_key],
            preferred: legacy_only,
            ..Default::default()
        });

        let (port, server_task) = spawn_test_ssh_server(server_cfg).await;

        let modern_err = client::connect(
            build_ssh_client_config(false),
            ("127.0.0.1", port),
            AcceptAllTestHandler,
        )
        .await
        .err()
        .expect("modern client should reject legacy-only Cisco server");
        assert!(
            matches!(modern_err, russh::Error::NoCommonAlgo { .. }),
            "expected NoCommonAlgo, got {:?}",
            modern_err
        );

        let (session, used_legacy) =
            connect_ssh_with_fallback("127.0.0.1", port, |_| AcceptAllTestHandler)
                .await
                .expect("legacy fallback should connect to legacy-only server");
        assert!(used_legacy, "expected used_legacy == true");

        let _ = session
            .disconnect(Disconnect::ByApplication, "test done", "en")
            .await;
        server_task.abort();
    }

    #[tokio::test]
    async fn modern_ssh_connects_without_legacy_fallback() {
        let mut rng = rand::rng();
        let host_key = PrivateKey::random(&mut rng, ssh_key::Algorithm::Ed25519)
            .expect("generate Ed25519 host key");

        let server_cfg = Arc::new(server::Config {
            keys: vec![host_key],
            ..Default::default()
        });

        let (port, server_task) = spawn_test_ssh_server(server_cfg).await;

        let (session, used_legacy) =
            connect_ssh_with_fallback("127.0.0.1", port, |_| AcceptAllTestHandler)
                .await
                .expect("modern SSH server should connect");
        assert!(!used_legacy, "expected used_legacy == false");

        let _ = session
            .disconnect(Disconnect::ByApplication, "test done", "en")
            .await;
        server_task.abort();
    }

    #[test]
    fn parse_serial_params_defaults_and_validation() {
        let defaults = parse_serial_params(None, None, None, None, None).expect("default params");
        assert_eq!(
            defaults,
            ValidatedSerialParams {
                baud_rate: 9600,
                data_bits: 8,
                parity: ParsedParity::None,
                stop_bits: 1,
                flow_control: ParsedFlowControl::None,
            }
        );

        let custom = parse_serial_params(
            Some(115200),
            Some(7),
            Some("EVEN"),
            Some(2),
            Some("hardware"),
        )
        .expect("custom params");
        assert_eq!(
            custom,
            ValidatedSerialParams {
                baud_rate: 115200,
                data_bits: 7,
                parity: ParsedParity::Even,
                stop_bits: 2,
                flow_control: ParsedFlowControl::Hardware,
            }
        );

        assert!(parse_serial_params(Some(0), None, None, None, None).is_err());
        assert!(parse_serial_params(None, Some(9), None, None, None).is_err());
        assert!(parse_serial_params(None, None, Some("mark"), None, None).is_err());
        assert!(parse_serial_params(None, None, None, Some(3), None).is_err());
        assert!(parse_serial_params(None, None, None, None, Some("dtr")).is_err());
    }

    #[test]
    fn normalize_serial_port_list_prefers_usb_and_filters_macos_tty() {
        let input = vec![
            SerialPortInfo {
                port_name: "/dev/cu.Bluetooth-Incoming-Port".to_string(),
                description: "Bluetooth Serial".to_string(),
                port_type: "bluetooth".to_string(),
            },
            SerialPortInfo {
                port_name: "/dev/tty.usbserial-1410".to_string(),
                description: "FT232R USB UART".to_string(),
                port_type: "usb".to_string(),
            },
            SerialPortInfo {
                port_name: "/dev/cu.usbserial-1410".to_string(),
                description: "FT232R USB UART".to_string(),
                port_type: "usb".to_string(),
            },
        ];

        let filtered = normalize_serial_port_list(input, true);
        assert_eq!(filtered.len(), 2);
        assert_eq!(filtered[0].port_name, "/dev/cu.usbserial-1410");
        assert_eq!(filtered[1].port_name, "/dev/cu.Bluetooth-Incoming-Port");
    }

    #[test]
    fn app_store_atomic_roundtrip_and_remove() {
        let nanos = std::time::SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("system time")
            .as_nanos();
        let test_dir = std::env::temp_dir().join(format!("opentermius_store_test_{}_{}", std::process::id(), nanos));
        let store_path = test_dir.join("app_state.json");

        assert!(read_store_from_path(&store_path).is_empty());

        let mut data = HashMap::new();
        data.insert("opentermius_mode".to_string(), "standalone".to_string());
        data.insert("opentermius_local_vaults".to_string(), "[{\"id\":\"v1\"}]".to_string());
        write_store_atomic(&store_path, &data).expect("initial write");

        let mut reloaded = read_store_from_path(&store_path);
        assert_eq!(reloaded.get("opentermius_mode").map(String::as_str), Some("standalone"));
        assert_eq!(reloaded.get("opentermius_local_vaults").map(String::as_str), Some("[{\"id\":\"v1\"}]"));

        reloaded.insert("opentermius_last_email".to_string(), "admin@example.com".to_string());
        reloaded.remove("opentermius_mode");
        write_store_atomic(&store_path, &reloaded).expect("merge and remove write");

        let final_map = read_store_from_path(&store_path);
        assert!(!final_map.contains_key("opentermius_mode"));
        assert_eq!(final_map.get("opentermius_last_email").map(String::as_str), Some("admin@example.com"));
        assert_eq!(final_map.get("opentermius_local_vaults").map(String::as_str), Some("[{\"id\":\"v1\"}]"));

        let _ = std::fs::remove_dir_all(&test_dir);
    }

    #[test]
    fn windows_store_exe_path_detection() {
        assert!(is_windows_store_exe_path(
            r"C:\Program Files\WindowsApps\OpenFoundation.OpenTermius_0.8.0.0_x64__abc\app.exe"
        ));
        assert!(!is_windows_store_exe_path(
            r"C:\Users\alice\AppData\Local\opentermius\app.exe"
        ));
    }
}
