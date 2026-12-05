use serde::Serialize;
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{SystemTime, UNIX_EPOCH};
use tauri::Manager;

#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct ToolCheck {
    pub ok: bool,
    pub detail: String,
}

#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct InspectInfo {
    pub os: String,
    pub os_label: String,
    pub arch: String,
    pub current_user: String,
    pub default_data_dir: String,
    pub in_repo: bool,
    pub ssh: ToolCheck,
    pub go: ToolCheck,
    pub git: ToolCheck,
    pub local_elevation: ToolCheck,
    pub can_remote_install: bool,
    pub can_local_install: bool,
}

pub fn hide_console_window(cmd: &mut Command) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    #[cfg(not(windows))]
    let _ = cmd;
}

pub fn augmented_path() -> String {
    let existing = env::var("PATH").unwrap_or_default();
    let sep = if cfg!(windows) { ";" } else { ":" };
    let mut dirs: Vec<String> = Vec::new();

    #[cfg(not(windows))]
    {
        let home = env::var("HOME").unwrap_or_default();
        for p in [
            "/opt/homebrew/bin",
            "/opt/homebrew/sbin",
            "/usr/local/bin",
            "/usr/local/go/bin",
        ] {
            dirs.push(p.to_string());
        }
        if !home.is_empty() {
            dirs.push(format!("{home}/go/bin"));
            dirs.push(format!("{home}/.local/bin"));
        }
    }

    #[cfg(windows)]
    {
        let profile = env::var("USERPROFILE").unwrap_or_default();
        for p in [
            r"C:\Program Files\Git\bin",
            r"C:\Program Files\Git\usr\bin",
            r"C:\Program Files\Go\bin",
            r"C:\Windows\System32\OpenSSH",
        ] {
            dirs.push(p.to_string());
        }
        if !profile.is_empty() {
            dirs.push(format!(r"{profile}\go\bin"));
        }
    }

    for entry in existing.split(sep).filter(|s| !s.is_empty()) {
        if !dirs.iter().any(|d| d == entry) {
            dirs.push(entry.to_string());
        }
    }

    dirs.join(sep)
}

pub fn find_tool(name: &str) -> Option<PathBuf> {
    let sep = if cfg!(windows) { ';' } else { ':' };
    let path_str = augmented_path();

    let candidates: Vec<String> = if cfg!(windows) {
        if name.ends_with(".exe") || name.ends_with(".cmd") {
            vec![name.to_string()]
        } else {
            vec![format!("{name}.exe"), format!("{name}.cmd"), name.to_string()]
        }
    } else {
        vec![name.to_string()]
    };

    for dir in path_str.split(sep).filter(|s| !s.is_empty()) {
        for cand in &candidates {
            let full = Path::new(dir).join(cand);
            if full.is_file() {
                // On Windows, avoid WSL's System32\bash.exe which lacks Windows SSH keys & Go.
                #[cfg(windows)]
                if name == "bash"
                    && full
                        .to_string_lossy()
                        .to_ascii_lowercase()
                        .contains(r"\windows\system32\bash.exe")
                {
                    continue;
                }
                return Some(full);
            }
        }
    }
    None
}

pub fn command_with_path(bin: &Path) -> Command {
    let mut cmd = Command::new(bin);
    cmd.env("PATH", augmented_path());
    hide_console_window(&mut cmd);
    cmd
}

fn check_ssh() -> ToolCheck {
    let Some(ssh_bin) = find_tool("ssh") else {
        return ToolCheck {
            ok: false,
            detail: "OpenSSH client not found in PATH".into(),
        };
    };
    let Some(_scp_bin) = find_tool("scp") else {
        return ToolCheck {
            ok: false,
            detail: "scp not found alongside ssh".into(),
        };
    };
    let mut cmd = command_with_path(&ssh_bin);
    cmd.arg("-V").stdout(Stdio::piped()).stderr(Stdio::piped());
    match cmd.output() {
        Ok(out) if out.status.success() => {
            let stderr_txt = String::from_utf8_lossy(&out.stderr);
            let stdout_txt = String::from_utf8_lossy(&out.stdout);
            let ver = stderr_txt
                .lines()
                .next()
                .filter(|l| !l.trim().is_empty())
                .or_else(|| stdout_txt.lines().next())
                .unwrap_or("OpenSSH available")
                .split(',')
                .next()
                .unwrap_or("OpenSSH available")
                .trim()
                .to_string();
            ToolCheck {
                ok: true,
                detail: ver,
            }
        }
        _ => ToolCheck {
            ok: false,
            detail: "ssh failed to run".into(),
        },
    }
}

fn check_go() -> ToolCheck {
    let Some(go_bin) = find_tool("go") else {
        return ToolCheck {
            ok: false,
            detail: "Go compiler not found (required to build Agent)".into(),
        };
    };
    let mut cmd = command_with_path(&go_bin);
    cmd.arg("version")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    match cmd.output() {
        Ok(out) if out.status.success() => {
            let text = String::from_utf8_lossy(&out.stdout).trim().to_string();
            let ver = text
                .strip_prefix("go version ")
                .unwrap_or(&text)
                .split_whitespace()
                .next()
                .unwrap_or("Go installed")
                .to_string();
            ToolCheck {
                ok: true,
                detail: ver,
            }
        }
        _ => ToolCheck {
            ok: false,
            detail: "go version failed".into(),
        },
    }
}

fn check_git() -> ToolCheck {
    let Some(git_bin) = find_tool("git") else {
        return ToolCheck {
            ok: false,
            detail: "Git not found".into(),
        };
    };
    let mut cmd = command_with_path(&git_bin);
    cmd.arg("--version")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    match cmd.output() {
        Ok(out) if out.status.success() => {
            let ver = String::from_utf8_lossy(&out.stdout).trim().to_string();
            ToolCheck {
                ok: true,
                detail: ver,
            }
        }
        _ => ToolCheck {
            ok: false,
            detail: "git --version failed".into(),
        },
    }
}

fn check_local_elevation() -> ToolCheck {
    #[cfg(target_os = "macos")]
    {
        ToolCheck {
            ok: find_tool("sudo").is_some(),
            detail: "macOS administrator password prompt ready".into(),
        }
    }
    #[cfg(target_os = "linux")]
    {
        if find_tool("pkexec").is_some() {
            ToolCheck {
                ok: true,
                detail: "PolicyKit (pkexec) or sudo ready".into(),
            }
        } else if find_tool("sudo").is_some() {
            ToolCheck {
                ok: true,
                detail: "sudo authentication ready".into(),
            }
        } else {
            ToolCheck {
                ok: false,
                detail: "Requires pkexec, sudo, or root privileges".into(),
            }
        }
    }
    #[cfg(target_os = "windows")]
    {
        ToolCheck {
            ok: find_tool("powershell").is_some() || find_tool("pwsh").is_some(),
            detail: "Windows UAC administrator prompt ready".into(),
        }
    }
}

fn is_repo_root(dir: &Path) -> bool {
    dir.join("go.mod").is_file()
        && dir.join("cmd").join("tinker-agent").join("main.go").is_file()
        && dir.join("scripts").join("install.sh").is_file()
}

pub fn find_repo_root() -> Option<PathBuf> {
    if let Ok(cwd) = env::current_dir() {
        for anc in cwd.ancestors() {
            if is_repo_root(anc) {
                return Some(anc.to_path_buf());
            }
        }
    }
    if let Ok(exe) = env::current_exe() {
        for anc in exe.ancestors() {
            if is_repo_root(anc) {
                return Some(anc.to_path_buf());
            }
        }
    }
    if let Some(manifest) = option_env!("CARGO_MANIFEST_DIR") {
        let p = Path::new(manifest);
        for anc in p.ancestors() {
            if is_repo_root(anc) {
                return Some(anc.to_path_buf());
            }
        }
    }
    None
}

pub fn find_script(app: &tauri::AppHandle, filename: &str) -> Result<PathBuf, String> {
    if let Some(repo) = find_repo_root() {
        let cand = repo.join("scripts").join(filename);
        if cand.is_file() {
            return Ok(cand);
        }
    }
    if let Ok(res_dir) = app.path().resource_dir() {
        let cand = res_dir.join("scripts").join(filename);
        if cand.is_file() {
            return Ok(cand);
        }
    }
    Err(format!(
        "Installer script scripts/{filename} is missing from this build."
    ))
}

pub fn inspect_system() -> InspectInfo {
    let os = env::consts::OS.to_string();
    let os_label = match os.as_str() {
        "macos" => "macOS",
        "linux" => "Linux",
        "windows" => "Windows",
        other => other,
    }
    .to_string();
    let arch = match env::consts::ARCH {
        "x86_64" => "amd64",
        "aarch64" => "arm64",
        other => other,
    }
    .to_string();

    let current_user = env::var("USER")
        .or_else(|_| env::var("USERNAME"))
        .or_else(|_| env::var("LOGNAME"))
        .unwrap_or_else(|_| "minecraft".into());

    let default_data_dir = if cfg!(windows) {
        let home = env::var("USERPROFILE").unwrap_or_else(|_| r"C:\tinker".into());
        format!(r"{home}\tinker\servers")
    } else {
        "~/tinker/servers".into()
    };

    let in_repo = find_repo_root().is_some();
    let ssh = check_ssh();
    let go = check_go();
    let git = check_git();
    let local_elevation = check_local_elevation();

    let has_source = in_repo || git.ok;
    let can_remote_install = ssh.ok && go.ok && has_source;
    let can_local_install = go.ok && has_source && local_elevation.ok;

    InspectInfo {
        os,
        os_label,
        arch,
        current_user,
        default_data_dir,
        in_repo,
        ssh,
        go,
        git,
        local_elevation,
        can_remote_install,
        can_local_install,
    }
}

pub fn strip_ansi(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut chars = input.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\x1b' {
            if let Some(&next) = chars.peek() {
                if next == '[' {
                    chars.next();
                    while let Some(ch) = chars.next() {
                        if ('@'..='~').contains(&ch) {
                            break;
                        }
                    }
                    continue;
                } else if next == ']' {
                    chars.next();
                    while let Some(ch) = chars.next() {
                        if ch == '\x07' {
                            break;
                        }
                    }
                    continue;
                }
            }
            continue;
        }
        if c == '\u{0008}' {
            out.pop();
            continue;
        }
        out.push(c);
    }
    out
}

pub fn shell_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

pub fn validate_ssh_target(raw: &str) -> Result<(String, String), String> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.chars().any(char::is_whitespace)
        || trimmed.contains('\0')
    {
        return Err("Enter an SSH target as username@server-address.".into());
    }
    if trimmed.starts_with('-') {
        return Err("SSH target cannot start with '-'.".into());
    }
    let Some((user, host)) = trimmed.split_once('@') else {
        return Err("Enter an SSH target as username@server-address.".into());
    };
    if user.is_empty() || host.is_empty() || host.starts_with('-') || host.contains('@') {
        return Err("Enter a valid username@server-address.".into());
    }
    Ok((user.to_string(), trimmed.to_string()))
}

pub fn validate_run_user(raw: &str) -> Result<String, String> {
    let user = raw.trim();
    if user.is_empty() {
        return Err("Enter the Linux/macOS user account for the Agent service.".into());
    }
    if user == "root" {
        return Err("The Agent should run as a normal user account, not root.".into());
    }
    let mut chars = user.chars();
    let Some(first) = chars.next() else {
        return Err("Invalid user account name.".into());
    };
    if !(first.is_ascii_alphabetic() || first == '_') {
        return Err("Invalid user account name.".into());
    }
    let rest: Vec<char> = chars.collect();
    for (idx, &ch) in rest.iter().enumerate() {
        let is_last = idx + 1 == rest.len();
        let ok = ch.is_ascii_alphanumeric()
            || ch == '_'
            || ch == '.'
            || ch == '-'
            || (is_last && ch == '$');
        if !ok {
            return Err("User account name contains unsupported characters.".into());
        }
    }
    Ok(user.to_string())
}

pub fn validate_data_dir(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.contains('\n') || trimmed.contains('\r') || trimmed.contains('\0') {
        return Err("Enter a valid Tinker data directory path.".into());
    }
    Ok(trimmed.to_string())
}

pub fn random_hex_token() -> String {
    use std::collections::hash_map::RandomState;
    use std::hash::{BuildHasher, Hasher};

    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let pid = std::process::id();
    let mut out = String::with_capacity(32);
    for i in 0..2u64 {
        let mut h = RandomState::new().build_hasher();
        h.write_u128(now);
        h.write_u32(pid);
        h.write_u64(i);
        out.push_str(&format!("{:016x}", h.finish()));
    }
    out
}

pub struct TempDirGuard {
    pub path: PathBuf,
}

impl TempDirGuard {
    pub fn create(prefix: &str) -> Result<Self, String> {
        let suffix = &random_hex_token()[..12];
        let path = env::temp_dir().join(format!("{prefix}-{suffix}"));
        fs::create_dir_all(&path).map_err(|e| format!("Failed to create temp directory: {e}"))?;
        Ok(Self { path })
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strip_ansi_clears_sgr_and_osc() {
        let raw = "\x1b[1;32m==>\x1b[0m Installing \x1b]0;title\x07done";
        assert_eq!(strip_ansi(raw), "==> Installing done");
    }

    #[test]
    fn validates_ssh_targets() {
        assert!(validate_ssh_target("theo@192.168.1.50").is_ok());
        assert!(validate_ssh_target("-oProxyCommand=evil@host").is_err());
        assert!(validate_ssh_target("theo@-badhost").is_err());
        assert!(validate_ssh_target("no-at-sign").is_err());
        assert!(validate_ssh_target("theo@host with space").is_err());
    }

    #[test]
    fn validates_run_users() {
        assert!(validate_run_user("minecraft").is_ok());
        assert!(validate_run_user("mc-server_1").is_ok());
        assert!(validate_run_user("root").is_err());
        assert!(validate_run_user("bad user").is_err());
        assert!(validate_run_user("123bad").is_err());
    }

    #[test]
    fn inspect_finds_tools_in_this_env() {
        let info = inspect_system();
        assert!(info.in_repo);
        assert!(info.go.ok, "expected go to be found: {}", info.go.detail);
        assert!(info.git.ok, "expected git to be found: {}", info.git.detail);
        assert!(info.ssh.ok, "expected ssh to be found: {}", info.ssh.detail);
    }
}

