use std::sync::{Arc, Mutex};
use std::sync::atomic::AtomicBool;
use std::process::Command as StdCommand;
use tauri::Manager;

pub struct Command;

impl Command {
    /// Drop-in for `std::process::Command::new` that never flashes a console window.
    #[allow(clippy::new_ret_no_self)]
    pub fn new<S: AsRef<std::ffi::OsStr>>(program: S) -> StdCommand {
        let mut cmd = StdCommand::new(program);
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x08000000); // CREATE_NO_WINDOW
        }
        cmd
    }
}

pub mod config;
pub mod prompts;
pub mod audio;
pub mod ai;
pub mod memory;
pub mod core;
pub mod tools;
pub mod platform;
pub mod diagnostics;
pub mod presence;
pub mod commands;
pub mod tray;

pub use memory::{ByteMemory, UserProfile, Reminder};

/// Shared application state.
pub struct AppState {
    pub is_recording: Arc<AtomicBool>,
    pub recorded_data: Arc<Mutex<Vec<f32>>>,
    pub device_sample_rate: Mutex<u32>,
    pub is_interacting: Arc<AtomicBool>,
    pub wake_word_enabled: Arc<AtomicBool>,
    pub http_client: reqwest::Client,
    pub memory: Arc<Mutex<ByteMemory>>,
    /// A tool call waiting for the user's yes/no, and when it was asked.
    pub pending_tool_call: Mutex<Option<(tools::ToolCall, std::time::Instant)>>,
    /// In-memory context for follow-up questions in the current conversation.
    pub session: Mutex<crate::core::ConversationSession>,
    pub active_interaction: Arc<Mutex<Option<crate::core::InteractionContext>>>,
    pub presence: crate::presence::PresenceManager,
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let is_interacting = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let is_interacting_clone = Arc::clone(&is_interacting);
    let is_interacting_for_wake = Arc::clone(&is_interacting);

    let is_recording = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let is_recording_clone = Arc::clone(&is_recording);
    let is_recording_for_wake = Arc::clone(&is_recording);

    let memory = Arc::new(Mutex::new(ByteMemory::load()));
    let memory_clone = Arc::clone(&memory);
    let startup_config = crate::config::AppConfig::load();
    let wake_word_enabled = Arc::new(AtomicBool::new(startup_config.wake_word_enabled));
    let first_run_greeting_enabled = startup_config.first_run_greeting_enabled;
    let wake_word_enabled_for_detector = Arc::clone(&wake_word_enabled);

    tauri::Builder::default()
        // A second launch just brings the running Byte forward.
        .plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| tray::reveal(app)))
        .manage(AppState {
            is_recording: is_recording_clone,
            recorded_data: Arc::new(Mutex::new(Vec::new())),
            device_sample_rate: Mutex::new(0),
            is_interacting: is_interacting_clone,
            wake_word_enabled: Arc::clone(&wake_word_enabled),
            http_client: reqwest::Client::builder()
                .timeout(std::time::Duration::from_secs(120))
                .build()
                .unwrap(),
            memory,
            pending_tool_call: Mutex::new(None),
            session: Mutex::new(Default::default()),
            active_interaction: Arc::new(Mutex::new(None)),
            presence: crate::presence::PresenceManager::new(),
        })
        .invoke_handler(tauri::generate_handler![
            commands::start_interaction,
            commands::start_text_interaction,
            commands::stop_action,
            commands::reposition_presence,
            commands::set_conversation_window_size,
            commands::get_model_settings,
            commands::save_model_settings,
            commands::list_ollama_models,
            commands::check_cloud_connection,
            commands::remove_cloud_api_key,
            commands::reset_saved_memory,
            commands::get_wake_word_enabled,
            commands::set_wake_word_enabled,
            commands::open_log_folder,
            commands::get_spotlight_version
        ])
        // Closing the window (e.g. Alt+F4) keeps Byte running in the tray.
        .on_window_event(|window, event| {
            if let tauri::WindowEvent::CloseRequested { api, .. } = event {
                api.prevent_close();
                let _ = window.hide();
            }
        })
        .setup(move |app| {
            // Log to %LOCALAPPDATA%\com.byte.desktop\logs\byte.log in all builds
            // (and to the console in debug). Tray > "Open log folder" opens it.
            {
                use tauri_plugin_log::{RotationStrategy, Target, TargetKind, TimezoneStrategy};
                let mut targets = vec![Target::new(TargetKind::LogDir { file_name: Some("byte".into()) })];
                if cfg!(debug_assertions) {
                    targets.push(Target::new(TargetKind::Stdout));
                }
                app.handle().plugin(
                    tauri_plugin_log::Builder::new()
                        .clear_targets()
                        .targets(targets)
                        .level(log::LevelFilter::Info)
                        .level_for("reqwest", log::LevelFilter::Warn)
                        .level_for("hyper", log::LevelFilter::Warn)
                        .max_file_size(5_000_000)
                        .rotation_strategy(RotationStrategy::KeepOne)
                        .timezone_strategy(TimezoneStrategy::UseLocal)
                        .build(),
                )?;
            }

            tray::setup(app.handle())?;

            // Silently verify subsystem health on startup (Whisper, Phonon, Ollama, Mic)
            let http_client = app.state::<AppState>().http_client.clone();
            tauri::async_runtime::spawn(async move {
                let report = crate::diagnostics::HealthChecker::check_system(&http_client).await;
                log::info!("=== Byte Subsystem Startup Health ===");
                log::info!("Microphone:     {} ({})", if report.microphone.available { "✓" } else { "✗" }, report.microphone.details);
                log::info!("Whisper STT:    {} ({})", if report.whisper_binary.available && report.whisper_model.available { "✓" } else { "✗" }, report.whisper_binary.details);
                log::info!("Phonon TTS:     {} ({})", if report.phonon_binary.available && report.phonon_model.available { "✓" } else { "✗" }, report.phonon_binary.details);
                log::info!("Model API:      {} ({})", if report.ollama_service.available { "✓" } else { "✗" }, report.ollama_service.details);
                log::info!("Overall Ready:  {}", if report.overall_status { "YES ✓" } else { "DEGRADED ⚠️" });
                log::info!("=====================================");
            });

            // Spawn proactive background cognitive loop for scheduled reminders
            let memory_for_loop = Arc::clone(&memory_clone);
            let app_for_reminders = app.handle().clone();
            tauri::async_runtime::spawn(async move {
                loop {
                    tokio::time::sleep(std::time::Duration::from_secs(5)).await;
                    let now_ms = std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .unwrap_or_default()
                        .as_millis() as u64;

                    let mut to_trigger = Vec::new();
                    {
                        if let Ok(mut mem) = memory_for_loop.lock() {
                            let before_len = mem.scheduled_reminders.len();
                            mem.scheduled_reminders.retain(|r| {
                                if now_ms >= r.target_time_ms {
                                    to_trigger.push(r.clone());
                                    false
                                } else {
                                    true
                                }
                            });
                            if mem.scheduled_reminders.len() != before_len {
                                let _ = mem.save();
                            }
                        }
                    }

                    for reminder in to_trigger {
                        log::info!("Reminder due: {}", reminder.label);
                        let _ = crate::tools::utility::show_notification("Byte reminder", &reminder.label);
                        let app = app_for_reminders.clone();
                        std::thread::spawn(move || audio::speak_with_orb(&app, &format!("Reminder: {}", reminder.label)));
                    }
                }
            });

            // Register global shortcut Ctrl+B
            #[cfg(desktop)]
            {
                use tauri::Manager;
                use tauri_plugin_global_shortcut::{Code, GlobalShortcutExt, Modifiers, Shortcut, ShortcutState};
                let ctrl_b = Shortcut::new(Some(Modifiers::CONTROL), Code::KeyB);
                let ctrl_b_clone = ctrl_b;
                let app_handle = app.handle().clone();
                app.handle().plugin(
                    tauri_plugin_global_shortcut::Builder::new()
                        .with_handler(move |_app, shortcut, event| {
                            if event.state() == ShortcutState::Pressed
                                && shortcut == &ctrl_b_clone {
                                    log::info!("Global shortcut Ctrl+B pressed! Invoking presence toggle...");
                                    if let Some(window) = app_handle.get_webview_window("main") {
                                        let state = app_handle.state::<AppState>();
                                        let _ = state.presence.toggle(&window);
                                    }
                                }
                        })
                        .build()
                )?;
                if let Err(e) = app.global_shortcut().register(ctrl_b) {
                    log::warn!("Global shortcut Ctrl+B registration notice: {}", e);
                }
            }

            // Start background voice wake word detector
            let app_handle_for_wake = app.handle().clone();
            audio::start_wake_word_detector(
                is_recording_for_wake,
                is_interacting_for_wake,
                wake_word_enabled_for_detector,
                app_handle_for_wake,
            );

            // Speak a first-run greeting only when explicitly enabled in config.
            let memory_for_hello = Arc::clone(&memory_clone);
            let app_for_hello = app.handle().clone();
            std::thread::spawn(move || {
                std::thread::sleep(std::time::Duration::from_millis(1000));
                let mut should_greet = false;
                if let Ok(mut mem) = memory_for_hello.lock() {
                    if mem.is_first_run {
                        should_greet = first_run_greeting_enabled;
                        mem.is_first_run = false;
                        let _ = mem.save();
                    }
                }
                if should_greet {
                    audio::speak_with_orb(&app_for_hello, "Hi, I'm Byte, your desktop assistant. Say Hey Byte whenever you need me.");
                }
            });

            Ok(())
        })
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}
