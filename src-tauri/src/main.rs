#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod askpass;
mod deploy;
mod tools;

use askpass::PromptState;
use deploy::{cancel_deploy, deploy, submit_prompt, test_ssh, verify_connection, DeployState};
use std::sync::Arc;
use tools::{inspect_system, InspectInfo};

#[tauri::command]
fn inspect() -> InspectInfo {
    inspect_system()
}

fn main() {
    if let Some(code) = askpass::maybe_run_askpass_cli() {
        std::process::exit(code);
    }

    tauri::Builder::default()
        .manage(Arc::new(DeployState::default()))
        .manage(Arc::new(PromptState::default()))
        .invoke_handler(tauri::generate_handler![
            inspect,
            test_ssh,
            deploy,
            cancel_deploy,
            submit_prompt,
            verify_connection
        ])
        .run(tauri::generate_context!())
        .expect("Tauri setup failed");
}
