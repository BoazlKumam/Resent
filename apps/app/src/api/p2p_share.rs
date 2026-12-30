use std::fs::File;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};

use anyhow::Context;
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use serde::{Deserialize, Serialize};
use theseus::data::InstanceLink;
use theseus::install::create_instance;
use theseus::instance::QuickPlayType;
use theseus::prelude::ModLoader;
use theseus::server_address::ServerAddress;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use zip::write::SimpleFileOptions;

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

const SHARE_DIRS: &[&str] = &[
    "mods",
    "resourcepacks",
    "shaderpacks",
    "config",
    "defaultconfigs",
];

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ShareableInstance {
    pub id: String,
    pub name: String,
    pub game_version: String,
    pub loader: String,
    pub loader_version: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SharedPackPayload {
    /// Minecraft game tunnel address (host:port)
    pub g: String,
    /// Optional HTTP(S) pack URL serving /pack.zip
    pub p: Option<String>,
    /// Instance display name
    pub n: String,
    /// Minecraft version
    pub v: String,
    /// Modloader name
    pub l: String,
    /// Modloader version
    pub lv: Option<String>,
}

const DIRECTORY_URL: &str = "http://127.0.0.1:8085";

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct JoinSharedResult {
    pub instance_id: String,
    pub instance_name: String,
    pub game_address: String,
    pub launched: bool,
    pub synced_files: usize,
    pub compatible: bool,
    pub needs_sync: bool,
    pub message: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DirectoryRoom {
    pub id: String,
    pub room_name: String,
    pub host_name: String,
    pub game_version: String,
    pub loader: String,
    pub loader_version: Option<String>,
    pub pack_mode: String,
    pub online: bool,
    pub players: Vec<String>,
    pub player_count: usize,
    pub max_players: usize,
    pub has_pack: bool,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct DirectoryRoomsResponse {
    rooms: Vec<DirectoryRoom>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct DirectoryJoinInfo {
    room_name: String,
    game_version: String,
    loader: String,
    loader_version: Option<String>,
    pack_mode: String,
    game_address: String,
    pack_url: Option<String>,
}

pub fn probe_local_port(port: u16) -> bool {
    let addr = std::net::SocketAddr::from(([127, 0, 0, 1], port));
    std::net::TcpStream::connect_timeout(&addr, std::time::Duration::from_millis(300)).is_ok()
}

pub async fn probe_local_port_async(port: u16) -> bool {
    tokio::time::timeout(
        std::time::Duration::from_millis(300),
        tokio::net::TcpStream::connect(("127.0.0.1", port)),
    )
    .await
    .is_ok_and(|res| res.is_ok())
}

pub fn loader_to_str(loader: ModLoader) -> &'static str {
    match loader {
        ModLoader::Vanilla => "vanilla",
        ModLoader::Forge => "forge",
        ModLoader::Fabric => "fabric",
        ModLoader::Quilt => "quilt",
        ModLoader::NeoForge => "neoforge",
    }
}

pub fn parse_loader(s: &str) -> ModLoader {
    match s.trim().to_ascii_lowercase().as_str() {
        "forge" => ModLoader::Forge,
        "fabric" => ModLoader::Fabric,
        "quilt" => ModLoader::Quilt,
        "neoforge" => ModLoader::NeoForge,
        _ => ModLoader::Vanilla,
    }
}

pub fn encode_share_code(payload: &SharedPackPayload) -> anyhow::Result<String> {
    let json = serde_json::to_vec(payload)?;
    Ok(format!("resent://join/{}", URL_SAFE_NO_PAD.encode(json)))
}

pub fn decode_share_code(raw: &str) -> anyhow::Result<SharedPackPayload> {
    let trimmed = raw.trim();
    let b64 = trimmed.strip_prefix("resent://join/").unwrap_or(trimmed);
    let bytes = URL_SAFE_NO_PAD
        .decode(b64)
        .context("invalid Resent join code")?;
    let payload = serde_json::from_slice::<SharedPackPayload>(&bytes)
        .context("corrupted Resent join code payload")?;
    Ok(payload)
}

fn collect_files_recursive(dir: &Path, out: &mut Vec<PathBuf>) -> anyhow::Result<()> {
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        let file_type = entry.file_type()?;
        if file_type.is_symlink() {
            continue;
        }
        let path = entry.path();
        if file_type.is_dir() {
            collect_files_recursive(&path, out)?;
        } else if file_type.is_file() {
            out.push(path);
        }
    }
    Ok(())
}

/// Packages mods, resourcepacks, shaderpacks, config, and defaultconfigs into a zip,
/// intentionally excluding personal files like options.txt (FOV, keybinds, sensitivity)
/// and saves/.
pub fn package_instance_for_share(
    instance_dir: &Path,
    out_zip: &Path,
) -> anyhow::Result<usize> {
    let file = File::create(out_zip)
        .with_context(|| format!("failed to create {}", out_zip.display()))?;
    let mut zip = zip::ZipWriter::new(file);
    let options = SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated);

    let mut count = 0usize;
    let mut buf = Vec::new();
    let mut files = Vec::new();

    for dir_name in SHARE_DIRS {
        let dir_path = instance_dir.join(dir_name);
        if dir_path.is_dir() {
            collect_files_recursive(&dir_path, &mut files)?;
        }
    }

    for path in files {
        let rel = path
            .strip_prefix(instance_dir)
            .context("failed to compute relative path")?;
        let rel_str = rel.to_string_lossy().replace('\\', "/");

        buf.clear();
        File::open(&path)?.read_to_end(&mut buf)?;
        zip.start_file(&rel_str, options)?;
        zip.write_all(&buf)?;
        count += 1;
    }

    zip.finish()?;
    Ok(count)
}

pub async fn start_pack_http_server(
    zip_path: PathBuf,
) -> anyhow::Result<(u16, tokio::task::JoinHandle<()>)> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();

    let handle = tokio::spawn(async move {
        loop {
            let Ok((mut socket, _)) = listener.accept().await else {
                break;
            };
            let path = zip_path.clone();
            tokio::spawn(async move {
                let mut req_buf = [0u8; 1024];
                let _ = socket.read(&mut req_buf).await;
                if let Ok(data) = tokio::fs::read(&path).await {
                    let header = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/zip\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        data.len()
                    );
                    let _ = socket.write_all(header.as_bytes()).await;
                    let _ = socket.write_all(&data).await;
                } else {
                    let _ = socket
                        .write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n")
                        .await;
                }
            });
        }
    });

    Ok((port, handle))
}

fn extract_http_url(line: &str) -> Option<String> {
    for prefix in ["https://", "http://"] {
        if let Some(idx) = line.find(prefix) {
            let candidate = line[idx..]
                .split_whitespace()
                .next()
                .unwrap_or("")
                .trim_end_matches(['.', ',', ')'])
                .trim();
            if candidate.contains("pinggy") {
                return Some(candidate.to_string());
            }
        }
    }
    None
}

pub async fn start_pinggy_http_tunnel(
    local_port: u16,
) -> anyhow::Result<(Child, Option<String>)> {
    let mut cmd = Command::new("ssh");
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .args([
            "-p",
            "443",
            "-o",
            "StrictHostKeyChecking=no",
            "-o",
            "UserKnownHostsFile=/dev/null",
            "-o",
            "BatchMode=yes",
            "-o",
            "ConnectTimeout=8",
            "-o",
            "ServerAliveInterval=30",
            "-R",
            &format!("0:127.0.0.1:{local_port}"),
            "a.pinggy.io",
        ]);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }

    let mut child = cmd
        .spawn()
        .context("failed to spawn ssh for pack HTTP tunnel")?;

    let found_url: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
    if let Some(stdout) = child.stdout.take() {
        let slot = Arc::clone(&found_url);
        std::thread::spawn(move || {
            use std::io::{BufRead, BufReader};
            let reader = BufReader::new(stdout);
            for line in reader.lines().map_while(std::result::Result::ok) {
                if let Some(url) = extract_http_url(&line) {
                    if let Ok(mut guard) = slot.lock() {
                        *guard = Some(url);
                    }
                    break;
                }
            }
        });
    }

    for _ in 0..20 {
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
        if let Ok(guard) = found_url.lock()
            && guard.is_some()
        {
            break;
        }
    }

    let url = found_url.lock().ok().and_then(|g| g.clone());
    Ok((child, url))
}

pub async fn sync_and_join_shared_host(
    code: String,
    launch_now: bool,
) -> anyhow::Result<JoinSharedResult> {
    let payload = decode_share_code(&code)?;
    let target_name = format!("Shared - {}", payload.n);

    let existing = theseus::instance::list()
        .await?
        .into_iter()
        .find(|m| m.instance.name == target_name);

    let instance_id = if let Some(meta) = existing {
        meta.instance.id
    } else {
        let snap = create_instance(
            target_name.clone(),
            payload.v.clone(),
            parse_loader(&payload.l),
            payload.lv.clone(),
            None,
            None,
            InstanceLink::Unmanaged,
        )
        .await?;
        let job_id = uuid::Uuid::parse_str(&snap.job_id)
            .context("invalid install job ID from create_instance")?;
        loop {
            let job = theseus::install::get_job(job_id).await?;
            match job.status {
                theseus::install::InstallJobStatus::Succeeded => break,
                theseus::install::InstallJobStatus::Failed
                | theseus::install::InstallJobStatus::Interrupted
                | theseus::install::InstallJobStatus::Canceled => {
                    let msg = job
                        .error
                        .map(|e| e.message)
                        .unwrap_or_else(|| format!("instance install {}", job.status.as_str()));
                    anyhow::bail!(msg);
                }
                theseus::install::InstallJobStatus::Queued
                | theseus::install::InstallJobStatus::Running => {
                    tokio::time::sleep(std::time::Duration::from_millis(250)).await;
                }
            }
        }
        snap.instance_id
            .context("created shared instance did not return an ID")?
    };

    let instance_dir = theseus::instance::get_full_path(&instance_id).await?;
    let mut synced_files = 0usize;

    if let Some(pack_url) = payload.p.as_deref() {
        let client = tauri_plugin_http::reqwest::Client::builder()
            .connect_timeout(std::time::Duration::from_secs(10))
            .read_timeout(std::time::Duration::from_secs(60))
            .build()?;
        let resp = client
            .get(pack_url)
            .header("X-Pinggy-No-Screen", "1")
            .send()
            .await
            .with_context(|| format!("failed to download shared pack from {pack_url}"))?
            .error_for_status()
            .context("shared pack server returned an error")?;
        let bytes = resp.bytes().await?;

        let dir_clone = instance_dir.clone();
        synced_files = tokio::task::spawn_blocking(move || -> anyhow::Result<usize> {
            for dir_name in SHARE_DIRS {
                let d = dir_clone.join(dir_name);
                if d.is_dir() {
                    let _ = std::fs::remove_dir_all(&d);
                }
            }

            let cursor = std::io::Cursor::new(bytes);
            let mut archive = zip::ZipArchive::new(cursor)?;
            let mut count = 0usize;

            for i in 0..archive.len() {
                let mut entry = archive.by_index(i)?;
                let Some(rel_path) = entry.enclosed_name().map(|p| p.to_path_buf()) else {
                    continue;
                };
                let rel_str = rel_path.to_string_lossy().replace('\\', "/");
                if !SHARE_DIRS.iter().any(|d| rel_str.starts_with(&format!("{d}/"))) {
                    continue;
                }
                let out_path = dir_clone.join(&rel_path);
                if let Some(parent) = out_path.parent() {
                    std::fs::create_dir_all(parent)?;
                }
                if !entry.is_dir() {
                    let mut out_file = File::create(&out_path)?;
                    std::io::copy(&mut entry, &mut out_file)?;
                    count += 1;
                }
            }
            Ok(count)
        })
        .await??;
    }

    if launch_now {
        theseus::instance::run(
            &instance_id,
            QuickPlayType::Server(ServerAddress::Unresolved(payload.g.clone())),
        )
        .await?;
    }

    Ok(JoinSharedResult {
        instance_id,
        instance_name: target_name.clone(),
        game_address: payload.g,
        launched: launch_now,
        synced_files,
        compatible: true,
        needs_sync: false,
        message: format!("Synced {synced_files} files into \"{target_name}\" and launched."),
    })
}

async fn get_json<T: serde::de::DeserializeOwned>(url: &str) -> anyhow::Result<T> {
    let client = super::tunnels::http_client()?;
    let body = client
        .get(url)
        .send()
        .await?
        .error_for_status()?
        .text()
        .await?;
    Ok(serde_json::from_str(&body)?)
}

async fn post_json(url: &str, payload: &serde_json::Value) -> anyhow::Result<()> {
    let client = super::tunnels::http_client()?;
    let body = serde_json::to_vec(payload)?;
    client
        .post(url)
        .header("Content-Type", "application/json")
        .body(body)
        .send()
        .await?
        .error_for_status()?;
    Ok(())
}

pub async fn list_directory_rooms() -> anyhow::Result<Vec<DirectoryRoom>> {
    let parsed: DirectoryRoomsResponse = get_json(&format!("{DIRECTORY_URL}/rooms")).await?;
    Ok(parsed.rooms)
}

pub async fn register_directory_room(
    room_id: &str,
    room_name: &str,
    host_name: &str,
    game_version: &str,
    loader: &str,
    loader_version: Option<&str>,
    pack_mode: &str,
    game_address: &str,
    pack_url: Option<&str>,
) -> anyhow::Result<()> {
    post_json(
        &format!("{DIRECTORY_URL}/rooms/host"),
        &serde_json::json!({
            "id": room_id,
            "roomName": room_name,
            "hostName": host_name,
            "gameVersion": game_version,
            "loader": loader,
            "loaderVersion": loader_version,
            "packMode": pack_mode,
            "players": [host_name],
            "playerCount": 1,
            "maxPlayers": 8,
            "gameAddress": game_address,
            "packUrl": pack_url,
        }),
    )
    .await
}

pub async fn send_directory_heartbeat(
    room_id: &str,
    online: bool,
    players: &[String],
) -> anyhow::Result<()> {
    post_json(
        &format!("{DIRECTORY_URL}/rooms/heartbeat"),
        &serde_json::json!({
            "id": room_id,
            "online": online,
            "players": players,
            "playerCount": if online { players.len().max(1) } else { 0 },
        }),
    )
    .await
}

pub async fn stop_directory_room(room_id: &str) -> anyhow::Result<()> {
    post_json(
        &format!("{DIRECTORY_URL}/rooms/stop"),
        &serde_json::json!({ "id": room_id }),
    )
    .await
}

pub async fn join_directory_room(
    room_id: String,
    sync_pack: Option<bool>,
) -> anyhow::Result<JoinSharedResult> {
    let info: DirectoryJoinInfo =
        get_json(&format!("{DIRECTORY_URL}/rooms/{room_id}/join-info")).await?;

    let force_sync = sync_pack.unwrap_or(false);
    if info.pack_mode == "required" && !force_sync {
        let instances = theseus::instance::list().await?;
        let matching = instances.into_iter().find(|m| {
            let same_ver = m.applied_content_set.game_version == info.game_version;
            let host_loader = parse_loader(&info.loader);
            let same_loader = host_loader == ModLoader::Vanilla
                || m.applied_content_set.loader == host_loader;
            same_ver && same_loader
        });

        if let Some(inst) = matching {
            theseus::instance::run(
                &inst.instance.id,
                QuickPlayType::Server(ServerAddress::Unresolved(info.game_address.clone())),
            )
            .await?;
            return Ok(JoinSharedResult {
                instance_id: inst.instance.id,
                instance_name: inst.instance.name.clone(),
                game_address: info.game_address,
                launched: true,
                synced_files: 0,
                compatible: true,
                needs_sync: false,
                message: format!(
                    "Matched your \"{}\" ({}) instance and launching!",
                    inst.instance.name, info.game_version
                ),
            });
        }

        return Ok(JoinSharedResult {
            instance_id: String::new(),
            instance_name: info.room_name,
            game_address: String::new(),
            launched: false,
            synced_files: 0,
            compatible: false,
            needs_sync: info.pack_url.is_some(),
            message: format!(
                "Requires Minecraft {} ({}). Click Sync Pack to download the host's setup.",
                info.game_version, info.loader
            ),
        });
    }

    let payload = SharedPackPayload {
        g: info.game_address,
        p: info.pack_url,
        n: info.room_name,
        v: info.game_version,
        l: info.loader,
        lv: info.loader_version,
    };
    let code = encode_share_code(&payload)?;
    sync_and_join_shared_host(code, true).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn share_code_round_trip() {
        let payload = SharedPackPayload {
            g: "tcp.pinggy.io:12345".to_string(),
            p: Some("https://example.a.pinggy.link".to_string()),
            n: "Test Pack".to_string(),
            v: "1.21.4".to_string(),
            l: "fabric".to_string(),
            lv: Some("0.16.10".to_string()),
        };
        let code = encode_share_code(&payload).expect("encode");
        assert!(code.starts_with("resent://join/"));
        let decoded = decode_share_code(&code).expect("decode");
        assert_eq!(decoded.g, payload.g);
        assert_eq!(decoded.p, payload.p);
        assert_eq!(decoded.n, payload.n);
        assert_eq!(decoded.v, payload.v);
        assert_eq!(decoded.l, payload.l);
        assert_eq!(decoded.lv, payload.lv);
    }

    #[test]
    fn package_instance_excludes_options_and_saves() {
        let base = std::env::temp_dir().join(format!(
            "resent-p2p-test-{}",
            uuid::Uuid::new_v4()
        ));
        std::fs::create_dir_all(base.join("mods")).unwrap();
        std::fs::create_dir_all(base.join("config")).unwrap();
        std::fs::create_dir_all(base.join("saves/world")).unwrap();
        std::fs::write(base.join("mods/example.jar"), b"mod-bytes").unwrap();
        std::fs::write(base.join("config/mod.toml"), b"key=1").unwrap();
        std::fs::write(base.join("options.txt"), b"fov:90").unwrap();
        std::fs::write(base.join("saves/world/level.dat"), b"save-bytes").unwrap();

        let zip_path = base.join("out.zip");
        let count = package_instance_for_share(&base, &zip_path).expect("package");
        assert_eq!(count, 2);

        let archive = zip::ZipArchive::new(File::open(&zip_path).unwrap()).unwrap();
        let names: Vec<String> = (0..archive.len())
            .map(|i| archive.name_for_index(i).unwrap().unwrap().to_string())
            .collect();
        assert!(names.contains(&"mods/example.jar".to_string()));
        assert!(names.contains(&"config/mod.toml".to_string()));
        assert!(!names.iter().any(|n| n.contains("options.txt")));
        assert!(!names.iter().any(|n| n.starts_with("saves/")));

        let _ = std::fs::remove_dir_all(&base);
    }
}
