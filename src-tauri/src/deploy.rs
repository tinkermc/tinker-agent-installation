use crate::askpass::{request_prompt, AskpassServer, PromptState};
use crate::tools::{
    find_repo_root, find_script, find_tool, shell_quote, strip_ansi,
    validate_data_dir, validate_run_user, validate_ssh_target, TempDirGuard,
};
#[cfg(windows)]
use crate::tools::hide_console_window;
use serde::{Deserialize, Serialize};
use std::fs;
use std::io::{BufReader, Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tauri::{AppHandle, Emitter, State};

pub struct DeployState {
    pub running: Arc<AtomicBool>,
    pub cancelled: Arc<AtomicBool>,
    pub active_pid: Arc<Mutex<Option<u32>>>,
}

impl Default for DeployState {
    fn default() -> Self {
        Self {
            running: Arc::new(AtomicBool::new(false)),
            cancelled: Arc::new(AtomicBool::new(false)),
            active_pid: Arc::new(Mutex::new(None)),
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeployRequest {
    pub mode: String, // "remote" | "local"
    pub target: String,
    pub ssh_port: Option<u16>,
    pub run_user: String,
    pub data_dir: String,
    pub port: u16,
}

#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct StepEvent {
    pub step: String,
    pub label: String,
}

#[derive(Serialize, Deserialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct InstallResult {
    pub token: String,
    pub address: String,
    pub port: u16,
    pub data_dir: String,
    pub config_file: String,
    #[serde(default)]
    pub pid: String,
    #[serde(default)]
    pub reachable: bool,
    #[serde(default)]
    pub service_command: String,
}

#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct FinishedEvent {
    pub ok: bool,
    pub cancelled: bool,
    pub error: Option<String>,
    pub result: Option<InstallResult>,
}

#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct RemoteProbe {
    pub connected: bool,
    pub os: String,
    pub arch: String,
    pub distro: String,
    pub pkg_manager: String,
    pub has_systemd: bool,
    pub sudo_nopass: bool,
    pub java_major: u32,
    pub agent_active: bool,
    pub user_exists: Option<bool>,
    pub error: Option<String>,
}

fn emit_step(app: &AppHandle, step: &str, label: &str) {
    let _ = app.emit(
        "install-step",
        StepEvent {
            step: step.to_string(),
            label: label.to_string(),
        },
    );
}

fn emit_log(app: &AppHandle, line: &str) {
    let cleaned = strip_ansi(line).trim_end().to_string();
    if cleaned.is_empty() {
        return;
    }
    if let Some(step_name) = cleaned.strip_prefix("##tinker-step ") {
        let step_name = step_name.trim();
        let label = match step_name {
            "java" => "Checking & installing Java 25",
            "agent" => "Installing Tinker Agent binary",
            "token" => "Configuring settings & access token",
            "service" => "Registering background service",
            "start" => "Starting & verifying Agent service",
            other => other,
        };
        emit_step(app, step_name, label);
        return;
    }
    let _ = app.emit("install-log", cleaned);
}

fn read_stream<R: Read + Send + 'static>(app: AppHandle, stream: R) -> std::thread::JoinHandle<()> {
    std::thread::spawn(move || {
        let mut reader = BufReader::new(stream);
        let mut buf = Vec::with_capacity(256);
        let mut raw = [0u8; 1024];
        loop {
            match reader.read(&mut raw) {
                Ok(0) => {
                    if !buf.is_empty() {
                        let line = String::from_utf8_lossy(&buf);
                        emit_log(&app, &line);
                    }
                    break;
                }
                Ok(n) => {
                    for &b in &raw[..n] {
                        if b == b'\n' || b == b'\r' {
                            if !buf.is_empty() {
                                let line = String::from_utf8_lossy(&buf);
                                emit_log(&app, &line);
                                buf.clear();
                            }
                        } else {
                            buf.push(b);
                        }
                    }
                }
                Err(_) => break,
            }
        }
    })
}

fn stream_log_file(
    app: AppHandle,
    path: PathBuf,
    done: Arc<AtomicBool>,
) -> std::thread::JoinHandle<()> {
    std::thread::spawn(move || {
        let mut offset = 0;
        let mut pending = Vec::new();
        loop {
            if let Ok(contents) = fs::read(&path) {
                if contents.len() < offset {
                    offset = 0;
                    pending.clear();
                }
                if contents.len() > offset {
                    pending.extend_from_slice(&contents[offset..]);
                    offset = contents.len();
                    while let Some(end) = pending
                        .iter()
                        .position(|b| *b == b'\n' || *b == b'\r')
                    {
                        let line: Vec<u8> = pending.drain(..end).collect();
                        pending.drain(..1);
                        emit_log(&app, &String::from_utf8_lossy(&line));
                    }
                }
            }
            if done.load(Ordering::Relaxed) {
                if !pending.is_empty() {
                    emit_log(&app, &String::from_utf8_lossy(&pending));
                }
                break;
            }
            std::thread::sleep(Duration::from_millis(150));
        }
    })
}

fn kill_pid(pid: u32) {
    #[cfg(unix)]
    {
        let _ = Command::new("kill")
            .args(["-TERM", &pid.to_string()])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
    #[cfg(windows)]
    {
        let mut cmd = Command::new("taskkill");
        cmd.args(["/F", "/T", "/PID", &pid.to_string()])
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        hide_console_window(&mut cmd);
        let _ = cmd.status();
    }
}

fn run_streaming(
    app: &AppHandle,
    state: &DeployState,
    mut cmd: Command,
    stdin_data: Option<&str>,
) -> Result<(), String> {
    if state.cancelled.load(Ordering::Relaxed) {
        return Err("Installation cancelled.".into());
    }

    cmd.stdout(Stdio::piped()).stderr(Stdio::piped());
    if stdin_data.is_some() {
        cmd.stdin(Stdio::piped());
    } else {
        cmd.stdin(Stdio::null());
    }

    let mut child: Child = cmd
        .spawn()
        .map_err(|e| format!("Failed to start command: {e}"))?;

    if let Ok(mut guard) = state.active_pid.lock() {
        *guard = Some(child.id());
    }

    if let Some(input) = stdin_data {
        if let Some(mut child_in) = child.stdin.take() {
            let _ = child_in.write_all(input.as_bytes());
            let _ = child_in.write_all(b"\n");
            let _ = child_in.flush();
        }
    }

    let out_handle = child
        .stdout
        .take()
        .map(|s| read_stream(app.clone(), s));
    let err_handle = child
        .stderr
        .take()
        .map(|s| read_stream(app.clone(), s));

    let status = child
        .wait()
        .map_err(|e| format!("Failed waiting on process: {e}"))?;

    if let Ok(mut guard) = state.active_pid.lock() {
        *guard = None;
    }

    if let Some(h) = out_handle {
        let _ = h.join();
    }
    if let Some(h) = err_handle {
        let _ = h.join();
    }

    if state.cancelled.load(Ordering::Relaxed) {
        return Err("Installation cancelled.".into());
    }

    if status.success() {
        Ok(())
    } else {
        Err(format!(
            "Command exited with status {}",
            status
                .code()
                .map(|c| c.to_string())
                .unwrap_or_else(|| "unknown".into())
        ))
    }
}

fn ssh_command(ssh_bin: &Path, ssh_port: u16, askpass: &AskpassServer) -> Command {
    let mut cmd = crate::tools::command_with_path(ssh_bin);
    cmd.args([
        "-o",
        "ConnectTimeout=10",
        "-o",
        "StrictHostKeyChecking=accept-new",
        "-o",
        "ServerAliveInterval=15",
        "-p",
        &ssh_port.to_string(),
    ]);
    askpass.apply_to_command(&mut cmd);
    cmd
}

fn scp_command(scp_bin: &Path, ssh_port: u16, askpass: &AskpassServer) -> Command {
    let mut cmd = crate::tools::command_with_path(scp_bin);
    cmd.args([
        "-q",
        "-o",
        "ConnectTimeout=10",
        "-o",
        "StrictHostKeyChecking=accept-new",
        "-P",
        &ssh_port.to_string(),
    ]);
    askpass.apply_to_command(&mut cmd);
    cmd
}

fn build_probe_script(run_user: Option<&str>) -> String {
    let user_check = match run_user {
        Some(u) if !u.is_empty() => format!(
            "if id {} >/dev/null 2>&1; then echo 'USER_EXISTS=1'; else echo 'USER_EXISTS=0'; fi;",
            shell_quote(u)
        ),
        _ => String::new(),
    };
    format!(
        "printf 'OS=%s\\n' \"$(uname -s)\"; \
         printf 'ARCH=%s\\n' \"$(uname -m)\"; \
         if [ -r /etc/os-release ]; then . /etc/os-release; printf 'DISTRO=%s\\n' \"${{PRETTY_NAME:-$ID}}\"; fi; \
         if command -v apt-get >/dev/null 2>&1; then echo 'PKG=apt'; elif command -v pacman >/dev/null 2>&1; then echo 'PKG=pacman'; else echo 'PKG=unsupported'; fi; \
         if command -v systemctl >/dev/null 2>&1; then echo 'SYSTEMD=1'; else echo 'SYSTEMD=0'; fi; \
         if sudo -n true 2>/dev/null; then echo 'SUDO_NOPASS=1'; else echo 'SUDO_NOPASS=0'; fi; \
         if command -v java >/dev/null 2>&1; then printf 'JAVA=%s\\n' \"$(java -version 2>&1 | sed -n 's/.* version \"\\([0-9]*\\).*/\\1/p' | head -n1)\"; else echo 'JAVA=0'; fi; \
         if systemctl is-active --quiet tinker-agent 2>/dev/null; then echo 'AGENT_ACTIVE=1'; else echo 'AGENT_ACTIVE=0'; fi; \
         {user_check}"
    )
}

fn parse_probe_output(raw: &str) -> RemoteProbe {
    let mut probe = RemoteProbe {
        connected: true,
        os: String::new(),
        arch: String::new(),
        distro: String::new(),
        pkg_manager: String::new(),
        has_systemd: false,
        sudo_nopass: false,
        java_major: 0,
        agent_active: false,
        user_exists: None,
        error: None,
    };
    for line in raw.lines() {
        let Some((k, v)) = line.split_once('=') else {
            continue;
        };
        let v = v.trim();
        match k.trim() {
            "OS" => probe.os = v.to_string(),
            "ARCH" => probe.arch = v.to_string(),
            "DISTRO" => probe.distro = v.to_string(),
            "PKG" => probe.pkg_manager = v.to_string(),
            "SYSTEMD" => probe.has_systemd = v == "1",
            "SUDO_NOPASS" => probe.sudo_nopass = v == "1",
            "JAVA" => probe.java_major = v.parse::<u32>().unwrap_or(0),
            "AGENT_ACTIVE" => probe.agent_active = v == "1",
            "USER_EXISTS" => probe.user_exists = Some(v == "1"),
            _ => {}
        }
    }
    probe
}

#[tauri::command]
pub fn test_ssh(
    app: AppHandle,
    prompts: State<'_, Arc<PromptState>>,
    target: String,
    ssh_port: Option<u16>,
    run_user: Option<String>,
) -> Result<RemoteProbe, String> {
    let (_user, target) = validate_ssh_target(&target)?;
    let ssh_port = ssh_port.unwrap_or(22);
    if ssh_port == 0 {
        return Err("SSH port must be between 1 and 65535.".into());
    }
    let ssh_bin = find_tool("ssh").ok_or_else(|| "OpenSSH client not found.".to_string())?;
    let askpass = AskpassServer::start(app, Arc::clone(&prompts))?;

    let valid_user = run_user
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(validate_run_user)
        .transpose()?;

    let script = build_probe_script(valid_user.as_deref());
    let mut cmd = ssh_command(&ssh_bin, ssh_port, &askpass);
    cmd.arg(&target)
        .arg(script)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    let out = cmd
        .output()
        .map_err(|e| format!("Failed to invoke ssh: {e}"))?;
    if !out.status.success() {
        let err_msg = strip_ansi(&String::from_utf8_lossy(&out.stderr))
            .trim()
            .to_string();
        return Ok(RemoteProbe {
            connected: false,
            os: String::new(),
            arch: String::new(),
            distro: String::new(),
            pkg_manager: String::new(),
            has_systemd: false,
            sudo_nopass: false,
            java_major: 0,
            agent_active: false,
            user_exists: None,
            error: Some(if err_msg.is_empty() {
                "Could not connect over SSH.".into()
            } else {
                err_msg
            }),
        });
    }

    let stdout = String::from_utf8_lossy(&out.stdout);
    Ok(parse_probe_output(&stdout))
}

fn prepare_source_dir(
    app: &AppHandle,
    state: &DeployState,
    build_tmp: &Path,
) -> Result<PathBuf, String> {
    if let Some(repo) = find_repo_root() {
        emit_log(
            app,
            &format!("Using local Tinker Agent source at {}", repo.display()),
        );
        return Ok(repo);
    }
    let git_bin = find_tool("git").ok_or_else(|| {
        "Git is required to download the Tinker Agent source when running outside a repo checkout."
            .to_string()
    })?;
    let clone_dir = build_tmp.join("src");
    emit_log(app, "Downloading Tinker Agent source from GitHub…");
    let mut cmd = crate::tools::command_with_path(&git_bin);
    cmd.args([
        "clone",
        "--depth",
        "1",
        "https://github.com/tinkermc/tinker-agent.git",
    ])
    .arg(&clone_dir);
    run_streaming(app, state, cmd, None)
        .map_err(|e| format!("Could not download Tinker Agent source: {e}"))?;
    Ok(clone_dir)
}

fn build_agent_binary(
    app: &AppHandle,
    state: &DeployState,
    source_dir: &Path,
    target_os: &str,
    target_arch: &str,
    output_path: &Path,
) -> Result<(), String> {
    let go_bin = find_tool("go")
        .ok_or_else(|| "Go compiler is not installed or not in PATH.".to_string())?;
    emit_log(
        app,
        &format!("Building tinker-agent for {target_os}/{target_arch}…"),
    );
    let mut cmd = crate::tools::command_with_path(&go_bin);
    cmd.current_dir(source_dir)
        .env("GOOS", target_os)
        .env("GOARCH", target_arch)
        .env("CGO_ENABLED", "0")
        .arg("build")
        .arg("-o")
        .arg(output_path)
        .arg("./cmd/tinker-agent");
    run_streaming(app, state, cmd, None)
        .map_err(|e| format!("Failed to compile Tinker Agent: {e}"))?;
    if !output_path.is_file() {
        return Err(format!(
            "Compiled binary was not produced at {}",
            output_path.display()
        ));
    }
    Ok(())
}

fn check_tcp_reachable(host: &str, port: u16) -> bool {
    let Ok(addrs) = (host, port).to_socket_addrs() else {
        return false;
    };
    for addr in addrs {
        if TcpStream::connect_timeout(&addr, Duration::from_secs(2)).is_ok() {
            return true;
        }
    }
    false
}

fn parse_result_json(raw: &str) -> Result<InstallResult, String> {
    let trimmed = raw.trim().trim_start_matches('\u{feff}');
    serde_json::from_str::<InstallResult>(trimmed)
        .map_err(|e| format!("Failed to parse installation result JSON: {e}"))
}

fn prompt_and_verify_sudo_remote(
    app: &AppHandle,
    prompts: &Arc<PromptState>,
    ssh_bin: &Path,
    ssh_port: u16,
    target: &str,
    askpass: &AskpassServer,
) -> Result<String, String> {
    let cached_password = prompts
        .get_cached_answer("sudo-password")
        .or_else(|| prompts.get_cached_answer("ssh-password"));
    if let Some(password) = cached_password {
        let mut cmd = ssh_command(ssh_bin, ssh_port, askpass);
        cmd.arg(target)
            .arg("sudo -S -p '' -v")
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::piped());
        let mut child = cmd
            .spawn()
            .map_err(|e| format!("Failed to run sudo check: {e}"))?;
        if let Some(mut stdin) = child.stdin.take() {
            let _ = stdin.write_all(password.as_bytes());
            let _ = stdin.write_all(b"\n");
            let _ = stdin.flush();
        }
        let out = child
            .wait_with_output()
            .map_err(|e| format!("Failed waiting for sudo check: {e}"))?;
        if out.status.success() {
            prompts.cache_answer("sudo-password", &password);
            return Ok(password);
        }
    }

    for attempt in 1..=3 {
        let msg = if attempt == 1 {
            format!("Enter the sudo password for {target} to install system files:")
        } else {
            format!("Incorrect sudo password. Try again for {target} (attempt {attempt}/3):")
        };
        let password = request_prompt(app, prompts, "Remote Sudo Password", msg, true)
            .ok_or_else(|| "Sudo authentication cancelled.".to_string())?;

        let mut cmd = ssh_command(ssh_bin, ssh_port, askpass);
        cmd.arg(target)
            .arg("sudo -S -p '' -v")
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::piped());

        let mut child = cmd
            .spawn()
            .map_err(|e| format!("Failed to run sudo check: {e}"))?;
        if let Some(mut stdin) = child.stdin.take() {
            let _ = stdin.write_all(password.as_bytes());
            let _ = stdin.write_all(b"\n");
            let _ = stdin.flush();
        }
        let out = child
            .wait_with_output()
            .map_err(|e| format!("Failed waiting for sudo check: {e}"))?;
        if out.status.success() {
            prompts.cache_answer("sudo-password", &password);
            return Ok(password);
        }
        emit_log(app, "Sudo authentication failed; prompting again…");
    }
    Err("Failed sudo authentication after 3 attempts.".into())
}

fn run_remote_deploy(
    app: &AppHandle,
    state: &DeployState,
    prompts: &Arc<PromptState>,
    req: &DeployRequest,
) -> Result<InstallResult, String> {
    let (ssh_user, target) = validate_ssh_target(&req.target)?;
    let ssh_port = req.ssh_port.unwrap_or(22);
    if ssh_port == 0 {
        return Err("SSH port must be between 1 and 65535.".into());
    }
    let run_user = validate_run_user(&req.run_user)?;
    let data_dir = validate_data_dir(&req.data_dir)?;

    let ssh_bin = find_tool("ssh").ok_or_else(|| "OpenSSH client not found.".to_string())?;
    let scp_bin = find_tool("scp").ok_or_else(|| "scp client not found.".to_string())?;
    let askpass = AskpassServer::start(app.clone(), Arc::clone(prompts))?;

    emit_step(app, "prepare", "Connecting to server over SSH");
    emit_log(app, &format!("Connecting to {target} (port {ssh_port})…"));

    let probe_script = build_probe_script(Some(&run_user));
    let mut probe_cmd = ssh_command(&ssh_bin, ssh_port, &askpass);
    probe_cmd
        .arg(&target)
        .arg(&probe_script)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    let probe_out = probe_cmd
        .output()
        .map_err(|e| format!("Failed to execute ssh: {e}"))?;
    if !probe_out.status.success() {
        let err = strip_ansi(&String::from_utf8_lossy(&probe_out.stderr))
            .trim()
            .to_string();
        return Err(if err.is_empty() {
            format!("Could not connect to {target} over SSH.")
        } else {
            format!("SSH connection failed: {err}")
        });
    }

    let probe = parse_probe_output(&String::from_utf8_lossy(&probe_out.stdout));
    if !probe.os.eq_ignore_ascii_case("Linux") {
        return Err(format!(
            "Remote host reported OS '{}'. Remote SSH deploy supports Linux servers.",
            probe.os
        ));
    }
    if !probe.has_systemd {
        return Err("Remote server does not have systemd (required for Tinker Agent service).".into());
    }
    if probe.pkg_manager == "unsupported" {
        return Err("Remote server must use apt-get (Debian/Ubuntu) or pacman (Arch/CachyOS).".into());
    }
    let go_arch = match probe.arch.as_str() {
        "x86_64" | "amd64" => "amd64",
        "aarch64" | "arm64" => "arm64",
        other => return Err(format!("Unsupported remote CPU architecture: {other}")),
    };
    if probe.user_exists == Some(false) {
        return Err(format!(
            "User '{run_user}' does not exist on {target}. Create the user or pick an existing account (such as '{ssh_user}')."
        ));
    }
    emit_log(
        app,
        &format!(
            "Connected: {} ({}) · package manager: {}",
            if probe.distro.is_empty() {
                "Linux"
            } else {
                &probe.distro
            },
            go_arch,
            probe.pkg_manager
        ),
    );

    emit_step(app, "build", "Building Tinker Agent for Linux");
    let build_tmp = TempDirGuard::create("tinker-build")?;
    let source_dir = prepare_source_dir(app, state, &build_tmp.path)?;
    let bin_path = build_tmp.path.join("tinker-agent");
    build_agent_binary(app, state, &source_dir, "linux", go_arch, &bin_path)?;

    let install_script_src = source_dir.join("scripts").join("install.sh");
    let install_script_path = if install_script_src.is_file() {
        install_script_src
    } else {
        find_script(app, "install.sh")?
    };
    let raw_script = fs::read_to_string(&install_script_path)
        .map_err(|e| format!("Failed reading install.sh: {e}"))?;
    let clean_script_path = build_tmp.path.join("install.sh");
    fs::write(&clean_script_path, raw_script.replace('\r', ""))
        .map_err(|e| format!("Failed preparing install.sh: {e}"))?;

    emit_step(app, "copy", "Uploading Agent files to server");
    let mut mk_cmd = ssh_command(&ssh_bin, ssh_port, &askpass);
    mk_cmd
        .arg(&target)
        .arg("mktemp -d /tmp/tinker-install.XXXXXX")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mk_out = mk_cmd
        .output()
        .map_err(|e| format!("Failed creating remote staging directory: {e}"))?;
    if !mk_out.status.success() {
        return Err("Could not create temporary staging directory on remote server.".into());
    }
    let remote_tmp = String::from_utf8_lossy(&mk_out.stdout).trim().to_string();
    if remote_tmp.is_empty() || !remote_tmp.starts_with("/tmp/tinker-install.") {
        return Err("Remote server returned an unexpected staging path.".into());
    }

    struct RemoteCleanup {
        ssh_bin: PathBuf,
        ssh_port: u16,
        target: String,
        remote_tmp: String,
    }
    impl Drop for RemoteCleanup {
        fn drop(&mut self) {
            let mut cmd = crate::tools::command_with_path(&self.ssh_bin);
            cmd.args([
                "-o",
                "BatchMode=yes",
                "-o",
                "ConnectTimeout=5",
                "-p",
                &self.ssh_port.to_string(),
                &self.target,
                &format!("rm -rf {}", shell_quote(&self.remote_tmp)),
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
            let _ = cmd.status();
        }
    }
    let _remote_guard = RemoteCleanup {
        ssh_bin: ssh_bin.clone(),
        ssh_port,
        target: target.clone(),
        remote_tmp: remote_tmp.clone(),
    };

    emit_log(app, &format!("Copying Agent binary and installer to {target}…"));
    let mut scp_cmd = scp_command(&scp_bin, ssh_port, &askpass);
    scp_cmd
        .arg(&bin_path)
        .arg(&clean_script_path)
        .arg(format!("{target}:{remote_tmp}/"));
    run_streaming(app, state, scp_cmd, None)
        .map_err(|e| format!("Failed uploading Agent files over SCP: {e}"))?;

    let sudo_pw = if probe.sudo_nopass {
        None
    } else {
        Some(prompt_and_verify_sudo_remote(
            app, prompts, &ssh_bin, ssh_port, &target, &askpass,
        )?)
    };

    let result_remote_path = format!("{remote_tmp}/result.json");
    let remote_env = format!(
        "TINKER_GUI=1 TINKER_USER={} TINKER_DATA_DIR={} TINKER_PORT={} TINKER_RESULT_FILE={}",
        shell_quote(&run_user),
        shell_quote(&data_dir),
        shell_quote(&req.port.to_string()),
        shell_quote(&result_remote_path),
    );
    let remote_script = format!("{remote_tmp}/install.sh");
    let remote_bin = format!("{remote_tmp}/tinker-agent");

    let remote_cmd = if sudo_pw.is_some() {
        format!(
            "sudo -S -p '' env {remote_env} bash -c 'exec </dev/null; exec bash \"$1\" \"$2\"' _ {} {}",
            shell_quote(&remote_script),
            shell_quote(&remote_bin)
        )
    } else {
        format!(
            "sudo env {remote_env} bash {} {}",
            shell_quote(&remote_script),
            shell_quote(&remote_bin)
        )
    };

    let mut install_cmd = ssh_command(&ssh_bin, ssh_port, &askpass);
    install_cmd.arg(&target).arg(remote_cmd);
    run_streaming(app, state, install_cmd, sudo_pw.as_deref())?;

    emit_step(app, "verify", "Verifying connection & service");
    let mut cat_cmd = ssh_command(&ssh_bin, ssh_port, &askpass);
    cat_cmd
        .arg(&target)
        .arg(format!("cat {}", shell_quote(&result_remote_path)))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let cat_out = cat_cmd
        .output()
        .map_err(|e| format!("Failed reading install result from server: {e}"))?;
    if !cat_out.status.success() {
        return Err("Agent installed, but connection details could not be read back.".into());
    }

    let mut result = parse_result_json(&String::from_utf8_lossy(&cat_out.stdout))?;
    let ssh_host = target
        .split_once('@')
        .map(|(_, h)| h.split(':').next().unwrap_or(h))
        .unwrap_or("");
    let mut reachable = check_tcp_reachable(&result.address, result.port);
    if !reachable && !ssh_host.is_empty() && ssh_host != result.address {
        if check_tcp_reachable(ssh_host, result.port) {
            result.address = ssh_host.to_string();
            reachable = true;
        }
    }
    result.reachable = reachable;
    result.service_command = "sudo systemctl enable --now tinker-agent".into();
    Ok(result)
}

fn run_local_deploy(
    app: &AppHandle,
    state: &DeployState,
    prompts: &Arc<PromptState>,
    req: &DeployRequest,
) -> Result<InstallResult, String> {
    let data_dir = validate_data_dir(&req.data_dir)?;
    let local_os = std::env::consts::OS;
    let local_arch = match std::env::consts::ARCH {
        "x86_64" => "amd64",
        "aarch64" => "arm64",
        other => return Err(format!("Unsupported architecture: {other}")),
    };

    emit_step(app, "prepare", "Checking local environment");
    let run_user = if local_os == "windows" {
        String::new()
    } else {
        validate_run_user(&req.run_user)?
    };

    emit_step(app, "build", "Building Tinker Agent");
    let build_tmp = TempDirGuard::create("tinker-local-build")?;
    let source_dir = prepare_source_dir(app, state, &build_tmp.path)?;
    let bin_name = if local_os == "windows" {
        "tinker-agent.exe"
    } else {
        "tinker-agent"
    };
    let bin_path = build_tmp.path.join(bin_name);
    let go_os = if local_os == "macos" { "darwin" } else { local_os };
    build_agent_binary(app, state, &source_dir, go_os, local_arch, &bin_path)?;

    let result_file = build_tmp.path.join("result.json");

    #[cfg(target_os = "macos")]
    {
        let script_src = find_script(app, "install-macos.sh")?;
        let bash_bin = find_tool("bash").ok_or_else(|| "bash not found.".to_string())?;
        let sudo_bin = find_tool("sudo").ok_or_else(|| "sudo not found.".to_string())?;

        let mut nopass_cmd = crate::tools::command_with_path(&sudo_bin);
        nopass_cmd.args(["-n", "true"]);
        let nopass = nopass_cmd
            .status()
            .map(|s| s.success())
            .unwrap_or(false);

        let sudo_pw = if nopass {
            None
        } else {
            let mut verified = None;
            for attempt in 1..=3 {
                let msg = if attempt == 1 {
                    "Enter your macOS password to install the Tinker Agent background service:"
                        .to_string()
                } else {
                    format!("Incorrect macOS password. Try again (attempt {attempt}/3):")
                };
                let pw = request_prompt(app, prompts, "Administrator Password", msg, true)
                    .ok_or_else(|| "Administrator authentication cancelled.".to_string())?;
                let mut check = crate::tools::command_with_path(&sudo_bin);
                check
                    .args(["-S", "-p", "", "-v"])
                    .stdin(Stdio::piped())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null());
                let mut child = check
                    .spawn()
                    .map_err(|e| format!("Failed checking password: {e}"))?;
                if let Some(mut stdin) = child.stdin.take() {
                    let _ = stdin.write_all(pw.as_bytes());
                    let _ = stdin.write_all(b"\n");
                }
                if child.wait().map(|s| s.success()).unwrap_or(false) {
                    verified = Some(pw);
                    break;
                }
            }
            Some(verified.ok_or_else(|| "Failed administrator authentication.".to_string())?)
        };

        let mut cmd = crate::tools::command_with_path(&sudo_bin);
        if sudo_pw.is_some() {
            cmd.args(["-S", "-p", ""]);
        }
        cmd.arg("env")
            .arg("TINKER_GUI=1")
            .arg(format!("TINKER_USER={run_user}"))
            .arg(format!("TINKER_DATA_DIR={data_dir}"))
            .arg(format!("TINKER_PORT={}", req.port))
            .arg(format!("TINKER_RESULT_FILE={}", result_file.display()))
            .arg(&bash_bin)
            .arg("-c")
            .arg("exec </dev/null; exec bash \"$1\" \"$2\"")
            .arg("_")
            .arg(&script_src)
            .arg(&bin_path);
        run_streaming(app, state, cmd, sudo_pw.as_deref())?;

        emit_step(app, "verify", "Verifying service & port");
        let raw = fs::read_to_string(&result_file)
            .map_err(|e| format!("Could not read install result: {e}"))?;
        let mut res = parse_result_json(&raw)?;
        res.reachable = check_tcp_reachable("127.0.0.1", res.port);
        res.service_command = "sudo launchctl kickstart -k system/gg.tinker.agent".into();
        return Ok(res);
    }

    #[cfg(target_os = "linux")]
    {
        let script_src = find_script(app, "install.sh")?;
        let bash_bin = find_tool("bash").ok_or_else(|| "bash not found.".to_string())?;
        let is_root = Command::new("id")
            .arg("-u")
            .output()
            .map(|o| String::from_utf8_lossy(&o.stdout).trim() == "0")
            .unwrap_or(false);

        if is_root {
            let mut cmd = crate::tools::command_with_path(&bash_bin);
            cmd.env("TINKER_GUI", "1")
                .env("TINKER_USER", &run_user)
                .env("TINKER_DATA_DIR", &data_dir)
                .env("TINKER_PORT", req.port.to_string())
                .env("TINKER_RESULT_FILE", &result_file)
                .arg(&script_src)
                .arg(&bin_path);
            run_streaming(app, state, cmd, None)?;
        } else if let Some(pkexec) = find_tool("pkexec") {
            let mut cmd = crate::tools::command_with_path(&pkexec);
            cmd.arg("env")
                .arg("TINKER_GUI=1")
                .arg(format!("TINKER_USER={run_user}"))
                .arg(format!("TINKER_DATA_DIR={data_dir}"))
                .arg(format!("TINKER_PORT={}", req.port))
                .arg(format!("TINKER_RESULT_FILE={}", result_file.display()))
                .arg(&bash_bin)
                .arg(&script_src)
                .arg(&bin_path);
            run_streaming(app, state, cmd, None)?;
        } else {
            let sudo_bin = find_tool("sudo")
                .ok_or_else(|| "Neither pkexec nor sudo is available to elevate privileges.".to_string())?;
            let pw = request_prompt(
                app,
                prompts,
                "Sudo Password",
                "Enter your password to install Tinker Agent as a systemd service:",
                true,
            )
            .ok_or_else(|| "Authentication cancelled.".to_string())?;
            let mut cmd = crate::tools::command_with_path(&sudo_bin);
            cmd.args(["-S", "-p", "", "env"])
                .arg("TINKER_GUI=1")
                .arg(format!("TINKER_USER={run_user}"))
                .arg(format!("TINKER_DATA_DIR={data_dir}"))
                .arg(format!("TINKER_PORT={}", req.port))
                .arg(format!("TINKER_RESULT_FILE={}", result_file.display()))
                .arg(&bash_bin)
                .arg("-c")
                .arg("exec </dev/null; exec bash \"$1\" \"$2\"")
                .arg("_")
                .arg(&script_src)
                .arg(&bin_path);
            run_streaming(app, state, cmd, Some(&pw))?;
        }

        emit_step(app, "verify", "Verifying service & port");
        let raw = fs::read_to_string(&result_file)
            .map_err(|e| format!("Could not read install result: {e}"))?;
        let mut res = parse_result_json(&raw)?;
        res.reachable = check_tcp_reachable("127.0.0.1", res.port);
        res.service_command = "sudo systemctl enable --now tinker-agent".into();
        return Ok(res);
    }

    #[cfg(target_os = "windows")]
    {
        let script_src = find_script(app, "install-windows.ps1")?;
        let ps_bin = find_tool("powershell")
            .or_else(|| find_tool("pwsh"))
            .ok_or_else(|| "PowerShell not found.".to_string())?;

        // Check if already running elevated.
        let mut admin_check = Command::new("net");
        admin_check.arg("session").stdout(Stdio::null()).stderr(Stdio::null());
        hide_console_window(&mut admin_check);
        let is_admin = admin_check.status().map(|s| s.success()).unwrap_or(false);

        if is_admin {
            let mut cmd = crate::tools::command_with_path(&ps_bin);
            cmd.args(["-NoProfile", "-ExecutionPolicy", "Bypass", "-File"])
                .arg(&script_src)
                .arg("-Binary")
                .arg(&bin_path)
                .arg("-DataDir")
                .arg(&data_dir)
                .arg("-Port")
                .arg(req.port.to_string())
                .arg("-ResultFile")
                .arg(&result_file)
                .arg("-Gui");
            run_streaming(app, state, cmd, None)?;
        } else {
            emit_step(app, "java", "Requesting Windows Administrator elevation");
            emit_log(app, "Prompting for Windows UAC administrator elevation…");
            let log_file = build_tmp.path.join("win-install.log");
            let elevated_script = build_tmp.path.join("win-elevated-install.ps1");
            let ps_escape = |s: &str| s.replace('\'', "''");
            fs::write(&log_file, b"")
                .map_err(|e| format!("Could not prepare Windows install log: {e}"))?;
            let script = format!(
                "$ErrorActionPreference = 'Stop'\n\
                 $utf8 = [System.Text.UTF8Encoding]::new($false)\n\
                 try {{\n\
                   & '{}' -Binary '{}' -DataDir '{}' -Port {} -ResultFile '{}' -Gui *>&1 | ForEach-Object {{\n\
                     [System.IO.File]::AppendAllText('{}', ([string]$_ + [Environment]::NewLine), $utf8)\n\
                   }}\n\
                 }} catch {{\n\
                   [System.IO.File]::AppendAllText('{}', ($_ | Out-String), $utf8)\n\
                   exit 1\n\
                 }}\n",
                ps_escape(&script_src.to_string_lossy()),
                ps_escape(&bin_path.to_string_lossy()),
                ps_escape(&data_dir),
                req.port,
                ps_escape(&result_file.to_string_lossy()),
                ps_escape(&log_file.to_string_lossy()),
                ps_escape(&log_file.to_string_lossy()),
            );
            fs::write(&elevated_script, script)
                .map_err(|e| format!("Could not prepare elevated Windows installer: {e}"))?;
            let outer = format!(
                "$p = Start-Process -FilePath '{}' -ArgumentList '-NoProfile -ExecutionPolicy Bypass -File \"{}\"' -Verb RunAs -PassThru -Wait; exit $p.ExitCode",
                ps_escape(&ps_bin.to_string_lossy()),
                ps_escape(&elevated_script.to_string_lossy())
            );
            let mut cmd = crate::tools::command_with_path(&ps_bin);
            cmd.args(["-NoProfile", "-Command", &outer]);
            let log_done = Arc::new(AtomicBool::new(false));
            let log_thread = stream_log_file(app.clone(), log_file, Arc::clone(&log_done));
            let res = run_streaming(app, state, cmd, None);
            log_done.store(true, Ordering::Relaxed);
            let _ = log_thread.join();
            res?;
        }

        emit_step(app, "verify", "Verifying Windows service & port");
        let raw = fs::read_to_string(&result_file)
            .map_err(|e| format!("Could not read Windows install result: {e}"))?;
        let mut res = parse_result_json(&raw)?;
        res.reachable = check_tcp_reachable("127.0.0.1", res.port);
        res.service_command = "Start-Service TinkerAgent".into();
        return Ok(res);
    }

    #[allow(unreachable_code)]
    Err("Unsupported operating system for local install.".into())
}

#[tauri::command]
pub fn deploy(
    app: AppHandle,
    state: State<'_, Arc<DeployState>>,
    prompts: State<'_, Arc<PromptState>>,
    req: DeployRequest,
) -> Result<(), String> {
    if req.port < 1024 {
        return Err("Agent port must be between 1024 and 65535.".into());
    }
    if req.mode != "remote" && req.mode != "local" {
        return Err("Invalid install mode.".into());
    }
    if req.mode == "remote" {
        let _ = validate_ssh_target(&req.target)?;
    }
    if req.mode != "local" || std::env::consts::OS != "windows" {
        let _ = validate_run_user(&req.run_user)?;
    }
    let _ = validate_data_dir(&req.data_dir)?;

    if state
        .running
        .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
        .is_err()
    {
        return Err("An installation is already in progress.".into());
    }

    state.cancelled.store(false, Ordering::SeqCst);

    let state_bg = Arc::clone(&state);
    let prompts_bg = Arc::clone(&prompts);

    std::thread::spawn(move || {
        let outcome = if req.mode == "remote" {
            run_remote_deploy(&app, &state_bg, &prompts_bg, &req)
        } else {
            run_local_deploy(&app, &state_bg, &prompts_bg, &req)
        };

        let was_cancelled = state_bg.cancelled.load(Ordering::Relaxed);
        state_bg.running.store(false, Ordering::SeqCst);
        if let Ok(mut guard) = state_bg.active_pid.lock() {
            *guard = None;
        }
        prompts_bg.cancel_all();

        let payload = match outcome {
            Ok(result) => FinishedEvent {
                ok: true,
                cancelled: false,
                error: None,
                result: Some(result),
            },
            Err(err) => FinishedEvent {
                ok: false,
                cancelled: was_cancelled,
                error: Some(err),
                result: None,
            },
        };
        let _ = app.emit("install-finished", payload);
    });

    Ok(())
}

#[tauri::command]
pub fn cancel_deploy(
    state: State<'_, Arc<DeployState>>,
    prompts: State<'_, Arc<PromptState>>,
) {
    state.cancelled.store(true, Ordering::SeqCst);
    prompts.cancel_all();
    if let Ok(mut guard) = state.active_pid.lock() {
        if let Some(pid) = guard.take() {
            kill_pid(pid);
        }
    }
}

#[tauri::command]
pub fn submit_prompt(
    prompts: State<'_, Arc<PromptState>>,
    id: String,
    value: Option<String>,
) {
    prompts.resolve(&id, value);
}

#[tauri::command]
pub fn verify_connection(address: String, port: u16) -> bool {
    let addr = address.trim();
    if addr.is_empty() || port == 0 {
        return false;
    }
    check_tcp_reachable(addr, port)
}
