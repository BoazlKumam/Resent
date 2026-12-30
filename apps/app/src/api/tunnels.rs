use crate::api::Result;
use anyhow::Context;
use chrono::Utc;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::LazyLock;
use std::time::Duration;
use tauri::plugin::TauriPlugin;
use tauri::{AppHandle, Manager, Runtime};
use tauri_plugin_http::reqwest;
use tokio::sync::Mutex;

const MANAGED_PACKS_URL: &str = "http://localhost:8080/managed-packs.json";
const DEFAULT_LOCAL_SERVER_ADDR: &str = "localhost:25565";
const DEFAULT_BORE_RELAY: &str = "bore.pub";

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x08000000;

pub fn init<R: Runtime>() -> TauriPlugin<R> {
    tauri::plugin::Builder::<R>::new("tunnels")
        .invoke_handler(tauri::generate_handler![
            get_managed_packs,
            sync_managed_pack,
            remove_managed_pack,
            start_tunnel,
            stop_tunnel,
            get_tunnel_status,
            list_shareable_instances,
            start_shared_host,
            join_shared_host,
            list_directory_rooms,
            host_directory_room,
            join_directory_room,
            get_hosting_mode,
            set_hosting_mode,
        ])
        .build()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ManagedPack {
    pub id: String,
    pub name: String,
    pub version: String,
    pub minecraft_version: String,
    pub loader: String,
    pub loader_version: String,
    pub pack_url: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub active: bool,
    #[serde(default)]
    pub synced: bool,
    #[serde(default)]
    pub synced_at: Option<String>,
    #[serde(default)]
    pub local_path: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct ManagedPacksManifest {
    #[serde(default)]
    packs: Vec<ManagedPack>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ManagedPacksResponse {
    pub packs: Vec<ManagedPack>,
    pub source_url: String,
    pub reachable: bool,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct SyncedPackRecord {
    synced_at: String,
    local_path: String,
    version: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TunnelStatus {
    pub status: String,
    pub running: bool,
    pub provider: Option<String>,
    pub binary_found: bool,
    pub local_address: String,
    pub public_address: Option<String>,
    pub share_code: Option<String>,
    pub pack_url: Option<String>,
    pub shared_instance_name: Option<String>,
    pub message: String,
}

struct TunnelRuntimeState {
    child: Option<Child>,
    pack_child: Option<Child>,
    pack_server: Option<tokio::task::JoinHandle<()>>,
    heartbeat_task: Option<tokio::task::JoinHandle<()>>,
    auto_watch_task: Option<tokio::task::JoinHandle<()>>,
    temp_zip_path: Option<PathBuf>,
    hosting_mode: String,
    room_id: Option<String>,
    provider: Option<String>,
    local_address: String,
    public_address: Option<String>,
    share_code: Option<String>,
    pack_url: Option<String>,
    shared_instance_name: Option<String>,
    last_message: Option<String>,
}

impl Default for TunnelRuntimeState {
    fn default() -> Self {
        Self {
            child: None,
            pack_child: None,
            pack_server: None,
            heartbeat_task: None,
            auto_watch_task: None,
            temp_zip_path: None,
            hosting_mode: "manual".to_string(),
            room_id: None,
            provider: None,
            local_address: DEFAULT_LOCAL_SERVER_ADDR.to_string(),
            public_address: None,
            share_code: None,
            pack_url: None,
            shared_instance_name: None,
            last_message: None,
        }
    }
}

impl TunnelRuntimeState {
    fn to_status(&self, status: &str, running: bool, binary_found: bool, message: String) -> TunnelStatus {
        TunnelStatus {
            status: status.to_string(),
            running,
            provider: self.provider.clone(),
            binary_found,
            local_address: self.local_address.clone(),
            public_address: self.public_address.clone(),
            share_code: self.share_code.clone(),
            pack_url: self.pack_url.clone(),
            shared_instance_name: self.shared_instance_name.clone(),
            message,
        }
    }
}

static TUNNEL_STATE: LazyLock<Mutex<TunnelRuntimeState>> =
    LazyLock::new(|| Mutex::new(TunnelRuntimeState::default()));

pub(crate) fn http_client() -> reqwest::Result<reqwest::Client> {
    reqwest::Client::builder()
        .timeout(Duration::from_secs(30))
        .build()
}

fn managed_packs_root<R: Runtime>(app: &AppHandle<R>) -> anyhow::Result<PathBuf> {
    let base = app
        .path()
        .app_data_dir()
        .context("failed to resolve app data directory")?;
    Ok(base.join("managed-packs"))
}

fn state_file_path<R: Runtime>(app: &AppHandle<R>) -> anyhow::Result<PathBuf> {
    Ok(managed_packs_root(app)?.join("state.json"))
}

async fn load_sync_state<R: Runtime>(
    app: &AppHandle<R>,
) -> HashMap<String, SyncedPackRecord> {
    let Ok(path) = state_file_path(app) else {
        return HashMap::new();
    };
    let Ok(contents) = tokio::fs::read_to_string(path).await else {
        return HashMap::new();
    };
    serde_json::from_str(&contents).unwrap_or_default()
}

async fn save_sync_state<R: Runtime>(
    app: &AppHandle<R>,
    state: &HashMap<String, SyncedPackRecord>,
) -> anyhow::Result<()> {
    let path = state_file_path(app)?;
    if let Some(parent) = path.parent() {
        tokio::fs::create_dir_all(parent).await?;
    }
    let json = serde_json::to_string_pretty(state)?;
    tokio::fs::write(path, json).await?;
    Ok(())
}

async fn fetch_remote_manifest() -> anyhow::Result<ManagedPacksManifest> {
    let client = http_client()?;
    let response = client
        .get(MANAGED_PACKS_URL)
        .send()
        .await
        .with_context(|| format!("failed to reach {MANAGED_PACKS_URL}"))?;

    if !response.status().is_success() {
        anyhow::bail!(
            "managed packs endpoint returned HTTP {}",
            response.status()
        );
    }

    let body = response
        .text()
        .await
        .context("failed to read managed-packs.json response body")?;
    let manifest = serde_json::from_str::<ManagedPacksManifest>(&body)
        .context("failed to parse managed-packs.json")?;
    Ok(manifest)
}

#[tauri::command]
pub async fn get_managed_packs<R: Runtime>(
    app: AppHandle<R>,
) -> Result<ManagedPacksResponse> {
    let sync_state = load_sync_state(&app).await;

    match fetch_remote_manifest().await {
        Ok(mut manifest) => {
            for pack in &mut manifest.packs {
                if let Some(record) = sync_state.get(&pack.id) {
                    pack.synced = true;
                    pack.synced_at = Some(record.synced_at.clone());
                    pack.local_path = Some(record.local_path.clone());
                }
            }

            Ok(ManagedPacksResponse {
                packs: manifest.packs,
                source_url: MANAGED_PACKS_URL.to_string(),
                reachable: true,
                error: None,
            })
        }
        Err(err) => Ok(ManagedPacksResponse {
            packs: Vec::new(),
            source_url: MANAGED_PACKS_URL.to_string(),
            reachable: false,
            error: Some(format!("{err:#}")),
        }),
    }
}

#[tauri::command]
pub async fn sync_managed_pack<R: Runtime>(
    app: AppHandle<R>,
    pack_id: String,
) -> Result<ManagedPack> {
    let manifest = fetch_remote_manifest().await?;
    let mut pack = manifest
        .packs
        .into_iter()
        .find(|p| p.id == pack_id)
        .with_context(|| format!("managed pack '{pack_id}' not found"))?;

    let client = http_client()?;
    let pack_toml = client
        .get(&pack.pack_url)
        .send()
        .await
        .with_context(|| format!("failed to fetch {}", pack.pack_url))?
        .error_for_status()
        .with_context(|| format!("error status fetching {}", pack.pack_url))?
        .text()
        .await?;

    let pack_dir = managed_packs_root(&app)?.join(&pack.id);
    tokio::fs::create_dir_all(&pack_dir).await?;
    tokio::fs::write(pack_dir.join("pack.toml"), &pack_toml).await?;

    if let Some(base_url) = pack.pack_url.rsplit_once('/').map(|(base, _)| base)
    {
        let index_url = format!("{base_url}/index.toml");
        if let Ok(resp) = client.get(&index_url).send().await
            && resp.status().is_success()
            && let Ok(index_toml) = resp.text().await
        {
            let _ =
                tokio::fs::write(pack_dir.join("index.toml"), index_toml).await;
        }
    }

    let synced_at = Utc::now().to_rfc3339();
    let local_path = pack_dir.to_string_lossy().to_string();

    let mut sync_state = load_sync_state(&app).await;
    sync_state.insert(
        pack.id.clone(),
        SyncedPackRecord {
            synced_at: synced_at.clone(),
            local_path: local_path.clone(),
            version: pack.version.clone(),
        },
    );
    save_sync_state(&app, &sync_state).await?;

    pack.synced = true;
    pack.synced_at = Some(synced_at);
    pack.local_path = Some(local_path);

    Ok(pack)
}

#[tauri::command]
pub async fn remove_managed_pack<R: Runtime>(
    app: AppHandle<R>,
    pack_id: String,
) -> Result<()> {
    let pack_dir = managed_packs_root(&app)?.join(&pack_id);
    if tokio::fs::try_exists(&pack_dir).await.unwrap_or(false) {
        tokio::fs::remove_dir_all(&pack_dir).await?;
    }

    let mut sync_state = load_sync_state(&app).await;
    sync_state.remove(&pack_id);
    save_sync_state(&app, &sync_state).await?;

    Ok(())
}

fn candidate_binary_dirs<R: Runtime>(app: &AppHandle<R>) -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Ok(exe) = std::env::current_exe()
        && let Some(parent) = exe.parent()
    {
        dirs.push(parent.to_path_buf());
    }
    if let Ok(resource_dir) = app.path().resource_dir()
        && !dirs.contains(&resource_dir)
    {
        dirs.push(resource_dir);
    }
    if let Ok(app_data) = app.path().app_data_dir() {
        let bin_dir = app_data.join("tunnels");
        if !dirs.contains(&bin_dir) {
            dirs.push(bin_dir);
        }
    }
    dirs
}

fn find_tunnel_binary<R: Runtime>(
    app: &AppHandle<R>,
) -> Option<(&'static str, PathBuf)> {
    #[cfg(windows)]
    let candidates = [("bore", "bore.exe"), ("frpc", "frpc.exe")];
    #[cfg(not(windows))]
    let candidates = [("bore", "bore"), ("frpc", "frpc")];

    for dir in candidate_binary_dirs(app) {
        for (provider, filename) in candidates {
            let path = dir.join(filename);
            if path.is_file() {
                return Some((provider, path));
            }
        }
    }
    None
}

fn configure_background_command(
    cmd: &mut Command,
    cwd: Option<&Path>,
    pipe_stdout: bool,
) {
    cmd.stdin(Stdio::null())
        .stdout(if pipe_stdout {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stderr(Stdio::null());
    if let Some(dir) = cwd {
        cmd.current_dir(dir);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
}

fn extract_tunnel_address(line: &str) -> Option<String> {
    let trimmed = line.trim();
    if let Some(idx) = trimmed.find("tcp://") {
        let addr = trimmed[idx + 6..]
            .split_whitespace()
            .next()
            .unwrap_or("")
            .trim();
        if !addr.is_empty() && addr.contains(':') {
            return Some(addr.to_string());
        }
    }
    if let Some(idx) = trimmed.find("listening at ") {
        let addr = trimmed[idx + 13..]
            .split_whitespace()
            .next()
            .unwrap_or("")
            .trim();
        if !addr.is_empty() && addr.contains(':') {
            return Some(addr.to_string());
        }
    }
    None
}

fn spawn_tunnel_output_reader(stdout: std::process::ChildStdout) {
    std::thread::spawn(move || {
        use std::io::{BufRead, BufReader};
        let reader = BufReader::new(stdout);
        for line in reader.lines().map_while(std::result::Result::ok) {
            if let Some(addr) = extract_tunnel_address(&line) {
                let mut state = TUNNEL_STATE.blocking_lock();
                state.public_address = Some(addr.clone());
                state.last_message =
                    Some(format!("Tunnel live at {addr}"));
            }
        }
    });
}

fn refresh_child_state(state: &mut TunnelRuntimeState) -> bool {
    if let Some(child) = state.child.as_mut() {
        match child.try_wait() {
            Ok(None) => return true,
            Ok(Some(status)) => {
                state.child = None;
                state.public_address = None;
                state.last_message = Some(format!(
                    "Tunnel process exited with status {status}"
                ));
            }
            Err(err) => {
                state.child = None;
                state.public_address = None;
                state.last_message =
                    Some(format!("Failed to query tunnel process: {err}"));
            }
        }
    }
    false
}

#[tauri::command]
pub async fn get_tunnel_status<R: Runtime>(
    app: AppHandle<R>,
) -> Result<TunnelStatus> {
    let mut state = TUNNEL_STATE.lock().await;
    let running = refresh_child_state(&mut state);
    let detected = find_tunnel_binary(&app);
    let binary_found = detected.is_some();

    if running {
        let msg = state.last_message.clone().unwrap_or_else(|| {
            format!(
                "Tunnel active for {} via {}",
                state.local_address,
                state.provider.as_deref().unwrap_or("tunnel")
            )
        });
        return Ok(state.to_status("running", true, true, msg));
    }

    if let Some((provider, _)) = detected {
        let msg = state.last_message.clone().unwrap_or_else(|| {
            format!(
                "Bundled {provider} binary detected. Click Start Tunnel to expose {}.",
                state.local_address
            )
        });
        let mut s = state.to_status("stopped", false, binary_found, msg);
        s.provider = Some(provider.to_string());
        s.public_address = None;
        return Ok(s);
    }

    let mut s = state.to_status(
        "ready",
        false,
        false,
        "Ready: click + Host World to share your world and mods via Pinggy SSH.".to_string(),
    );
    s.provider = None;
    s.public_address = None;
    Ok(s)
}

async fn detect_lan_port() -> Option<u16> {
    let instances = theseus::instance::list().await.ok()?;
    let mut inst_dirs = Vec::with_capacity(instances.len());
    for m in instances {
        if let Ok(dir) = theseus::instance::get_full_path(&m.instance.id).await {
            inst_dirs.push(dir);
        }
    }

    tokio::task::spawn_blocking(move || {
        let mut latest_log: Option<(std::time::SystemTime, PathBuf)> = None;
        for dir in inst_dirs {
            let log_path = dir.join("logs").join("latest.log");
            if let Ok(meta) = std::fs::metadata(&log_path)
                && let Ok(modified) = meta.modified()
                && latest_log.as_ref().is_none_or(|(t, _)| modified > *t)
            {
                latest_log = Some((modified, log_path));
            }
        }

        let (_, log_path) = latest_log?;
        let content = std::fs::read_to_string(log_path).ok()?;
        for line in content.lines().rev() {
            if let Some(rest) = line.split("Local game hosted on port ").nth(1) {
                let digits: String =
                    rest.chars().take_while(|c| c.is_ascii_digit()).collect();
                if let Ok(port) = digits.parse::<u16>() {
                    return Some(port);
                }
            }
        }
        None
    })
    .await
    .ok()
    .flatten()
}

#[tauri::command]
pub async fn start_tunnel<R: Runtime>(
    app: AppHandle<R>,
    port: Option<u16>,
    remote_host: Option<String>,
) -> Result<TunnelStatus> {
    let port = match port.filter(|&p| p > 0) {
        Some(p) => p,
        None => detect_lan_port().await.unwrap_or(25565),
    };
    let local_address = format!("localhost:{port}");
    let remote_host = remote_host
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| DEFAULT_BORE_RELAY.to_string());

    let mut state = TUNNEL_STATE.lock().await;
    if refresh_child_state(&mut state) {
        let msg = state
            .last_message
            .clone()
            .unwrap_or_else(|| "Tunnel is already running.".to_string());
        return Ok(state.to_status("running", true, true, msg));
    }

    let (provider, bin_path, bin_dir) =
        if let Some((provider, bin_path)) = find_tunnel_binary(&app) {
            let dir = bin_path.parent().map(PathBuf::from);
            (provider, bin_path, dir)
        } else {
            ("pinggy", PathBuf::from("ssh"), None)
        };

    let mut cmd = Command::new(&bin_path);
    let pipe_stdout = matches!(provider, "pinggy" | "bore");
    configure_background_command(&mut cmd, bin_dir.as_deref(), pipe_stdout);

    match provider {
        "pinggy" => {
            cmd.args([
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
                &format!("0:127.0.0.1:{port}"),
                "tcp@a.pinggy.io",
            ]);
        }
        "bore" => {
            cmd.args(["local", &port.to_string(), "--to", &remote_host]);
        }
        "frpc" => {
            if let Some(dir) = bin_dir.as_deref() {
                let toml_cfg = dir.join("frpc.toml");
                let ini_cfg = dir.join("frpc.ini");
                if toml_cfg.is_file() {
                    cmd.args(["-c", &toml_cfg.to_string_lossy()]);
                } else if ini_cfg.is_file() {
                    cmd.args(["-c", &ini_cfg.to_string_lossy()]);
                }
            }
        }
        _ => {}
    }

    let mut child = cmd.spawn().with_context(|| {
        format!("failed to spawn {provider} at {}", bin_path.display())
    })?;

    if let Some(stdout) = child.stdout.take() {
        spawn_tunnel_output_reader(stdout);
    }

    let msg = format!("Starting {provider} tunnel for {local_address}...");
    state.child = Some(child);
    state.provider = Some(provider.to_string());
    state.local_address = local_address.clone();
    state.public_address = None;
    state.last_message = Some(msg.clone());
    drop(state);

    // Wait briefly for the public host:port to be printed by pinggy/bore
    for _ in 0..20 {
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
        let state = TUNNEL_STATE.lock().await;
        if state.public_address.is_some() || state.child.is_none() {
            break;
        }
    }

    let mut state = TUNNEL_STATE.lock().await;
    let running = refresh_child_state(&mut state);
    let final_msg = state.last_message.clone().unwrap_or_else(|| msg.clone());
    Ok(state.to_status(
        if running { "running" } else { "stopped" },
        running,
        true,
        final_msg,
    ))
}

pub async fn shutdown_cleanup() {
    let _ = stop_tunnel().await;
}

#[tauri::command]
pub async fn stop_tunnel() -> Result<TunnelStatus> {
    let (child, pack_child, temp_zip, room_id, status) = {
        let mut state = TUNNEL_STATE.lock().await;
        let child = state.child.take();
        let pack_child = state.pack_child.take();
        let temp_zip = state.temp_zip_path.take();
        if let Some(handle) = state.pack_server.take() {
            handle.abort();
        }
        if let Some(hb) = state.heartbeat_task.take() {
            hb.abort();
        }
        if let Some(watch) = state.auto_watch_task.take() {
            watch.abort();
        }
        let room_id = state.room_id.take();
        state.public_address = None;
        state.share_code = None;
        state.pack_url = None;
        state.shared_instance_name = None;
        let msg = "Tunnel stopped.".to_string();
        state.last_message = Some(msg.clone());
        let binary_found = state.provider.is_some();
        let status = state.to_status("stopped", false, binary_found, msg);
        (child, pack_child, temp_zip, room_id, status)
    };

    let _ = tokio::task::spawn_blocking(move || {
        if let Some(mut c) = child {
            let _ = c.kill();
            let _ = c.wait();
        }
        if let Some(mut pc) = pack_child {
            let _ = pc.kill();
            let _ = pc.wait();
        }
        if let Some(path) = temp_zip {
            let _ = std::fs::remove_file(path);
        }
    })
    .await;

    if let Some(room_id) = room_id {
        let _ = tokio::time::timeout(
            Duration::from_secs(2),
            crate::api::p2p_share::stop_directory_room(&room_id),
        )
        .await;
    }

    Ok(status)
}

#[tauri::command]
pub async fn list_shareable_instances() -> Result<Vec<crate::api::p2p_share::ShareableInstance>> {
    let instances = theseus::instance::list().await?;
    Ok(instances
        .into_iter()
        .map(|m| crate::api::p2p_share::ShareableInstance {
            id: m.instance.id,
            name: m.instance.name,
            game_version: m.applied_content_set.game_version,
            loader: crate::api::p2p_share::loader_to_str(m.applied_content_set.loader).to_string(),
            loader_version: m.applied_content_set.loader_version,
        })
        .collect())
}

#[tauri::command]
pub async fn start_shared_host<R: Runtime>(
    app: AppHandle<R>,
    port: Option<u16>,
    instance_id: Option<String>,
    remote_host: Option<String>,
) -> Result<TunnelStatus> {
    let base_status = start_tunnel(app, port, remote_host).await?;
    if !base_status.running {
        return Ok(base_status);
    }

    let Some(inst_id) = instance_id.filter(|s| !s.trim().is_empty()) else {
        return Ok(base_status);
    };

    let meta = match theseus::instance::get(&inst_id)
        .await
        .context("failed to load instance")
        .and_then(|opt| opt.context("selected instance not found"))
    {
        Ok(m) => m,
        Err(e) => {
            let _ = stop_tunnel().await;
            return Err(e.into());
        }
    };
    let inst_dir = match theseus::instance::get_full_path(&inst_id).await {
        Ok(d) => d,
        Err(e) => {
            let _ = stop_tunnel().await;
            return Err(e.into());
        }
    };
    let zip_path = std::env::temp_dir().join(format!("resent-share-{inst_id}.zip"));
    {
        let mut state = TUNNEL_STATE.lock().await;
        state.temp_zip_path = Some(zip_path.clone());
    }

    let zip_for_pack = zip_path.clone();
    let pack_res = tokio::task::spawn_blocking(move || {
        crate::api::p2p_share::package_instance_for_share(&inst_dir, &zip_for_pack)
    })
    .await
    .map_err(|e| anyhow::anyhow!("pack task failed: {e}"));
    match pack_res {
        Ok(Ok(_)) => {}
        Ok(Err(e)) | Err(e) => {
            let _ = stop_tunnel().await;
            return Err(e.into());
        }
    }

    let (http_port, server_handle) =
        match crate::api::p2p_share::start_pack_http_server(zip_path).await {
            Ok(res) => res,
            Err(e) => {
                let _ = stop_tunnel().await;
                return Err(e.into());
            }
        };
    let (pack_child, pack_url) =
        match crate::api::p2p_share::start_pinggy_http_tunnel(http_port).await {
            Ok(res) => res,
            Err(e) => {
                server_handle.abort();
                let _ = stop_tunnel().await;
                return Err(e.into());
            }
        };

    let game_addr = base_status
        .public_address
        .clone()
        .unwrap_or_else(|| base_status.local_address.clone());

    let payload = crate::api::p2p_share::SharedPackPayload {
        g: game_addr,
        p: pack_url.clone(),
        n: meta.instance.name.clone(),
        v: meta.applied_content_set.game_version,
        l: crate::api::p2p_share::loader_to_str(meta.applied_content_set.loader).to_string(),
        lv: meta.applied_content_set.loader_version,
    };
    let share_code = match crate::api::p2p_share::encode_share_code(&payload) {
        Ok(c) => c,
        Err(e) => {
            server_handle.abort();
            let mut pc = pack_child;
            let _ = tokio::task::spawn_blocking(move || {
                let _ = pc.kill();
                let _ = pc.wait();
            })
            .await;
            let _ = stop_tunnel().await;
            return Err(e.into());
        }
    };

    let mut state = TUNNEL_STATE.lock().await;
    state.pack_child = Some(pack_child);
    state.pack_server = Some(server_handle);
    state.pack_url = pack_url;
    state.share_code = Some(share_code);
    state.shared_instance_name = Some(meta.instance.name.clone());
    let msg = format!(
        "Live! Sharing world + '{}' (mods, resourcepacks, configs; personal options.txt excluded).",
        meta.instance.name
    );
    state.last_message = Some(msg.clone());
    Ok(state.to_status("running", true, true, msg))
}

#[tauri::command]
pub async fn join_shared_host(
    code: String,
    launch_now: Option<bool>,
) -> Result<crate::api::p2p_share::JoinSharedResult> {
    Ok(crate::api::p2p_share::sync_and_join_shared_host(
        code,
        launch_now.unwrap_or(true),
    )
    .await?)
}

#[tauri::command]
pub async fn list_directory_rooms() -> Result<Vec<crate::api::p2p_share::DirectoryRoom>> {
    Ok(crate::api::p2p_share::list_directory_rooms()
        .await
        .unwrap_or_default())
}

#[tauri::command]
pub async fn host_directory_room<R: Runtime>(
    app: AppHandle<R>,
    instance_id: String,
    pack_mode: Option<String>,
    port: Option<u16>,
) -> Result<TunnelStatus> {
    let detected_port = match port.filter(|&p| p > 0) {
        Some(p) => p,
        None => detect_lan_port().await.unwrap_or(25565),
    };

    let status = start_shared_host(app, Some(detected_port), Some(instance_id.clone()), None).await?;
    if !status.running {
        return Ok(status);
    }

    let meta = theseus::instance::get(&instance_id)
        .await?
        .context("selected instance not found")?;
    let default_id = theseus::minecraft_auth::get_default_user()
        .await
        .ok()
        .flatten();
    let host_name = theseus::minecraft_auth::users()
        .await
        .ok()
        .and_then(|list| {
            default_id
                .and_then(|id| {
                    list.iter()
                        .find(|u| u.offline_profile.id == id)
                        .map(|u| u.offline_profile.name.clone())
                })
                .or_else(|| list.into_iter().next().map(|u| u.offline_profile.name))
        })
        .unwrap_or_else(|| "Host".to_string());

    let room_id = format!("{}-{}", host_name.to_lowercase(), meta.instance.id);
    let mode = pack_mode
        .filter(|m| m == "required" || m == "recommended")
        .unwrap_or_else(|| "recommended".to_string());
    let game_addr = status
        .public_address
        .clone()
        .unwrap_or_else(|| status.local_address.clone());
    let loader_str = crate::api::p2p_share::loader_to_str(meta.applied_content_set.loader);

    let _ = crate::api::p2p_share::register_directory_room(
        &room_id,
        &meta.instance.name,
        &host_name,
        &meta.applied_content_set.game_version,
        loader_str,
        meta.applied_content_set.loader_version.as_deref(),
        &mode,
        &game_addr,
        status.pack_url.as_deref(),
    )
    .await;

    let hb_room_id = room_id.clone();
    let hb_host = host_name.clone();
    let hb_task = tokio::spawn(async move {
        let mut interval = tokio::time::interval(std::time::Duration::from_secs(15));
        loop {
            interval.tick().await;
            let tunnel_alive = {
                let mut st = TUNNEL_STATE.lock().await;
                refresh_child_state(&mut st)
            };
            if !tunnel_alive {
                let _ = crate::api::p2p_share::send_directory_heartbeat(
                    &hb_room_id,
                    false,
                    &[],
                )
                .await;
                break;
            }
            let port_alive = crate::api::p2p_share::probe_local_port_async(detected_port).await;
            let players = if port_alive {
                vec![hb_host.clone()]
            } else {
                Vec::new()
            };
            let _ = crate::api::p2p_share::send_directory_heartbeat(
                &hb_room_id,
                port_alive,
                &players,
            )
            .await;
        }
    });

    let port_live = crate::api::p2p_share::probe_local_port_async(detected_port).await;
    let mut state = TUNNEL_STATE.lock().await;
    if let Some(old_hb) = state.heartbeat_task.take() {
        old_hb.abort();
    }
    state.heartbeat_task = Some(hb_task);
    state.room_id = Some(room_id);
    let msg = if port_live {
        format!("Hosting \"{}\" — visible as Online to friends.", meta.instance.name)
    } else {
        format!(
            "Hosting \"{}\". Click Open to LAN in Minecraft (or start Paper) to go Online.",
            meta.instance.name
        )
    };
    state.last_message = Some(msg.clone());
    Ok(state.to_status("running", true, true, msg))
}

#[tauri::command]
pub async fn join_directory_room(
    room_id: String,
    sync_pack: Option<bool>,
) -> Result<crate::api::p2p_share::JoinSharedResult> {
    Ok(crate::api::p2p_share::join_directory_room(room_id, sync_pack).await?)
}

#[tauri::command]
pub async fn get_hosting_mode() -> Result<String> {
    let state = TUNNEL_STATE.lock().await;
    Ok(state.hosting_mode.clone())
}

#[tauri::command]
pub async fn set_hosting_mode<R: Runtime>(
    app: AppHandle<R>,
    mode: String,
) -> Result<String> {
    let normalized = match mode.trim().to_ascii_lowercase().as_str() {
        "automatic" => "automatic".to_string(),
        "off" => "off".to_string(),
        _ => "manual".to_string(),
    };

    {
        let mut state = TUNNEL_STATE.lock().await;
        state.hosting_mode = normalized.clone();
        if let Some(handle) = state.auto_watch_task.take() {
            handle.abort();
        }
        if normalized == "automatic" {
            let app_handle = app.clone();
            let watch = tokio::spawn(async move {
                let mut interval = tokio::time::interval(std::time::Duration::from_secs(6));
                loop {
                    interval.tick().await;
                    let (mode_still_auto, already_running) = {
                        let mut st = TUNNEL_STATE.lock().await;
                        let running = refresh_child_state(&mut st);
                        (st.hosting_mode == "automatic", running)
                    };
                    if !mode_still_auto {
                        break;
                    }
                    if already_running {
                        continue;
                    }

                    let detected = match detect_lan_port().await {
                        Some(p) if crate::api::p2p_share::probe_local_port_async(p).await => Some(p),
                        _ if crate::api::p2p_share::probe_local_port_async(25565).await => Some(25565),
                        _ => None,
                    };

                    if let Some(port) = detected
                        && let Ok(mut instances) = theseus::instance::list().await
                        && !instances.is_empty()
                    {
                        instances.sort_by(|a, b| b.instance.last_played.cmp(&a.instance.last_played));
                        let inst_id = instances[0].instance.id.clone();
                        let _ = host_directory_room(
                            app_handle.clone(),
                            inst_id,
                            Some("recommended".to_string()),
                            Some(port),
                        )
                        .await;
                    }
                }
            });
            state.auto_watch_task = Some(watch);
        }
    }

    if normalized == "off" {
        let _ = stop_tunnel().await;
    }

    Ok(normalized)
}
