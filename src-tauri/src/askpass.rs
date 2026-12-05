use crate::tools::{random_hex_token, TempDirGuard};
use serde::Serialize;
use std::collections::HashMap;
use std::env;
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use tauri::{AppHandle, Emitter};

#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct PromptEvent {
    pub id: String,
    pub title: String,
    pub message: String,
    pub is_secret: bool,
}

#[derive(Default)]
pub struct PromptState {
    pending: Mutex<HashMap<String, mpsc::Sender<Option<String>>>>,
    cached_answers: Mutex<HashMap<String, String>>,
}

impl PromptState {
    pub fn resolve(&self, id: &str, value: Option<String>) {
        if let Ok(mut map) = self.pending.lock() {
            if let Some(tx) = map.remove(id) {
                let _ = tx.send(value);
            }
        }
    }

    pub fn cancel_all(&self) {
        if let Ok(mut map) = self.pending.lock() {
            for (_, tx) in map.drain() {
                let _ = tx.send(None);
            }
        }
    }

    pub fn get_cached_answer(&self, key: &str) -> Option<String> {
        self.cached_answers
            .lock()
            .ok()
            .and_then(|answers| answers.get(key).cloned())
    }

    pub fn cache_answer(&self, key: &str, answer: &str) {
        if let Ok(mut answers) = self.cached_answers.lock() {
            answers.insert(key.to_string(), answer.to_string());
        }
    }

}

pub fn request_prompt(
    app: &AppHandle,
    state: &PromptState,
    title: impl Into<String>,
    message: impl Into<String>,
    is_secret: bool,
) -> Option<String> {
    let id = format!("prompt-{}", &random_hex_token()[..12]);
    let (tx, rx) = mpsc::channel();
    {
        let mut map = state.pending.lock().ok()?;
        map.insert(id.clone(), tx);
    }
    let payload = PromptEvent {
        id: id.clone(),
        title: title.into(),
        message: message.into(),
        is_secret,
    };
    if app.emit("install-prompt", payload).is_err() {
        if let Ok(mut map) = state.pending.lock() {
            map.remove(&id);
        }
        return None;
    }
    rx.recv().ok().flatten()
}

pub fn request_cached_secret(
    app: &AppHandle,
    state: &PromptState,
    cache_key: &str,
    title: impl Into<String>,
    message: impl Into<String>,
) -> Option<String> {
    if let Some(answer) = state.get_cached_answer(cache_key) {
        return Some(answer);
    }
    let answer = request_prompt(app, state, title, message, true)?;
    state.cache_answer(cache_key, &answer);
    Some(answer)
}

pub fn maybe_run_askpass_cli() -> Option<i32> {
    let mut args = env::args();
    let _exe = args.next();
    let flag = args.next()?;
    if flag != "--askpass" {
        return None;
    }
    let prompt = args.next().unwrap_or_else(|| "Authentication required:".into());
    let Ok(port) = env::var("TINKER_ASKPASS_PORT") else {
        return Some(1);
    };
    let Ok(token) = env::var("TINKER_ASKPASS_TOKEN") else {
        return Some(1);
    };
    let addr = format!("127.0.0.1:{port}");
    let Ok(mut stream) = TcpStream::connect(&addr) else {
        return Some(1);
    };
    let clean_prompt = prompt.replace(['\r', '\n'], " ");
    if writeln!(stream, "{token}").is_err() || writeln!(stream, "{clean_prompt}").is_err() {
        return Some(1);
    }
    let _ = stream.flush();

    let mut reader = BufReader::new(stream);
    let mut response = String::new();
    if reader.read_line(&mut response).is_err() {
        return Some(1);
    }
    let response = response.trim_end_matches(['\r', '\n']);
    if let Some(secret) = response.strip_prefix("OK:") {
        println!("{secret}");
        Some(0)
    } else {
        Some(1)
    }
}

pub struct AskpassServer {
    pub addr: SocketAddr,
    pub token: String,
    pub script_path: PathBuf,
    _temp_dir: TempDirGuard,
    stop: Arc<AtomicBool>,
}

impl AskpassServer {
    pub fn start(app: AppHandle, prompts: Arc<PromptState>) -> Result<Self, String> {
        let temp_dir = TempDirGuard::create("tinker-askpass")?;
        let listener = TcpListener::bind("127.0.0.1:0")
            .map_err(|e| format!("Failed to start askpass listener: {e}"))?;
        let addr = listener
            .local_addr()
            .map_err(|e| format!("Failed to inspect askpass port: {e}"))?;
        let token = random_hex_token();
        let exe = env::current_exe()
            .map_err(|e| format!("Failed to locate installer executable: {e}"))?;

        let script_path = if cfg!(windows) {
            let p = temp_dir.path.join("askpass.cmd");
            let content = format!("@echo off\r\n\"{}\" --askpass \"%~1\"\r\n", exe.display());
            fs::write(&p, content).map_err(|e| format!("Failed to write askpass helper: {e}"))?;
            p
        } else {
            let p = temp_dir.path.join("askpass.sh");
            let escaped = exe.to_string_lossy().replace('\'', "'\\''");
            let content = format!("#!/bin/sh\nexec '{escaped}' --askpass \"$1\"\n");
            fs::write(&p, content).map_err(|e| format!("Failed to write askpass helper: {e}"))?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                fs::set_permissions(&p, fs::Permissions::from_mode(0o700))
                    .map_err(|e| format!("Failed to chmod askpass helper: {e}"))?;
            }
            p
        };

        let stop = Arc::new(AtomicBool::new(false));
        let stop_bg = Arc::clone(&stop);
        let expected_token = token.clone();

        std::thread::spawn(move || {
            for stream_res in listener.incoming() {
                if stop_bg.load(Ordering::Relaxed) {
                    break;
                }
                let Ok(mut stream) = stream_res else {
                    break;
                };
                let mut reader = BufReader::new(match stream.try_clone() {
                    Ok(s) => s,
                    Err(_) => continue,
                });
                let mut tok_line = String::new();
                let mut prompt_line = String::new();
                if reader.read_line(&mut tok_line).is_err()
                    || reader.read_line(&mut prompt_line).is_err()
                {
                    continue;
                }
                if tok_line.trim_end_matches(['\r', '\n']) != expected_token {
                    let _ = writeln!(stream, "CANCEL");
                    continue;
                }
                let prompt = prompt_line.trim_end_matches(['\r', '\n']).trim().to_string();
                let lower = prompt.to_ascii_lowercase();
                let is_secret = !(lower.contains("yes/no") || lower.contains("continue connecting"));
                let title = if !is_secret {
                    "Verify SSH Host Key"
                } else if lower.contains("passphrase") {
                    "SSH Key Passphrase"
                } else {
                    "SSH Authentication"
                };
                let answer = if !is_secret {
                    request_prompt(&app, &prompts, title, prompt, false)
                } else if lower.contains("passphrase") {
                    request_cached_secret(
                        &app,
                        &prompts,
                        "ssh-passphrase",
                        title,
                        prompt,
                    )
                } else {
                    request_cached_secret(&app, &prompts, "ssh-password", title, prompt)
                };
                match answer {
                    Some(answer) => {
                        let clean = answer.replace(['\r', '\n'], "");
                        let _ = writeln!(stream, "OK:{clean}");
                    }
                    None => {
                        let _ = writeln!(stream, "CANCEL");
                    }
                }
                let _ = stream.flush();
            }
        });

        Ok(Self {
            addr,
            token,
            script_path,
            _temp_dir: temp_dir,
            stop,
        })
    }

    pub fn apply_to_command(&self, cmd: &mut Command) {
        cmd.env("SSH_ASKPASS", &self.script_path);
        cmd.env("SSH_ASKPASS_REQUIRE", "force");
        cmd.env("DISPLAY", "tinker:0");
        cmd.env("TINKER_ASKPASS_PORT", self.addr.port().to_string());
        cmd.env("TINKER_ASKPASS_TOKEN", &self.token);
    }
}

impl Drop for AskpassServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        let _ = TcpStream::connect(self.addr);
    }
}
