use log::{error, warn};
use serde::Serialize;
use specta::Type;
use std::sync::Arc;
use tauri::{AppHandle, Emitter, Manager};
use tauri_plugin_autostart::ManagerExt;
use tauri_plugin_global_shortcut::{GlobalShortcutExt, Shortcut, ShortcutState};

use crate::actions::ACTION_MAP;
use crate::managers::audio::AudioRecordingManager;
use crate::settings::ShortcutBinding;
use crate::settings::{
    self, get_settings, ClipboardHandling, LLMPrompt, OverlayPosition, PasteMethod, SoundTheme,
    APPLE_INTELLIGENCE_DEFAULT_MODEL_ID, APPLE_INTELLIGENCE_PROVIDER_ID,
};
use crate::tray;
use crate::ManagedToggleState;

pub fn init_shortcuts(app: &AppHandle) {
    let default_bindings = settings::get_default_settings().bindings;
    let user_settings = settings::load_or_create_app_settings(app);

    // Register all default shortcuts, applying user customizations
    for (id, default_binding) in default_bindings {
        if id == "cancel" {
            continue; // Skip cancel shortcut, it will be registered dynamically
        }
        let binding = user_settings
            .bindings
            .get(&id)
            .cloned()
            .unwrap_or(default_binding);

        if let Err(e) = register_shortcut(app, binding) {
            error!("Failed to register shortcut {} during init: {}", id, e);
        }
    }
}

#[derive(Serialize, Type)]
pub struct BindingResponse {
    success: bool,
    binding: Option<ShortcutBinding>,
    error: Option<String>,
}

/// Check if a binding string conflicts with any existing bindings from other actions.
/// Returns the conflicting action's id and name if found.
fn check_binding_conflict(
    app: &AppHandle,
    target_id: &str,
    binding_str: &str,
) -> Option<(String, String)> {
    let settings = settings::get_settings(app);

    for (id, shortcut_binding) in &settings.bindings {
        if id == target_id {
            continue; // Skip self
        }
        if shortcut_binding
            .current_bindings
            .contains(&binding_str.to_string())
        {
            return Some((id.clone(), shortcut_binding.name.clone()));
        }
    }

    None
}

/// Add a new binding to an action.
#[tauri::command]
#[specta::specta]
pub fn add_binding(app: AppHandle, id: String, binding: String) -> Result<BindingResponse, String> {
    let mut settings = settings::get_settings(&app);

    // Get the binding to modify
    let binding_to_modify = match settings.bindings.get(&id) {
        Some(b) => b.clone(),
        None => {
            let error_msg = format!("Binding with id '{}' not found", id);
            warn!("add_binding error: {}", error_msg);
            return Ok(BindingResponse {
                success: false,
                binding: None,
                error: Some(error_msg),
            });
        }
    };

    // Validate the new shortcut
    if let Err(e) = validate_shortcut_string(&binding) {
        warn!("add_binding validation error: {}", e);
        return Err(e);
    }

    // Check for conflicts with other actions
    if let Some((conflict_id, conflict_name)) = check_binding_conflict(&app, &id, &binding) {
        let error_msg = format!(
            "Shortcut '{}' is already used by '{}'",
            binding, conflict_name
        );
        warn!(
            "add_binding conflict: {} (action id: {})",
            error_msg, conflict_id
        );
        return Ok(BindingResponse {
            success: false,
            binding: None,
            error: Some(error_msg),
        });
    }

    // Check if binding already exists in this action
    if binding_to_modify.current_bindings.contains(&binding) {
        let error_msg = format!("Binding '{}' already exists for this action", binding);
        warn!("add_binding duplicate: {}", error_msg);
        return Ok(BindingResponse {
            success: false,
            binding: None,
            error: Some(error_msg),
        });
    }

    // Register the new binding (only for non-cancel, cancel is dynamic)
    if id != "cancel" {
        if let Err(e) = register_single_shortcut(&app, &id, &binding) {
            let error_msg = format!("Failed to register shortcut: {}", e);
            error!("add_binding error: {}", error_msg);
            return Ok(BindingResponse {
                success: false,
                binding: None,
                error: Some(error_msg),
            });
        }
    }

    // Update the binding in settings
    let mut updated_binding = binding_to_modify;
    updated_binding.current_bindings.push(binding);
    settings.bindings.insert(id, updated_binding.clone());
    settings::write_settings(&app, settings);

    Ok(BindingResponse {
        success: true,
        binding: Some(updated_binding),
        error: None,
    })
}

/// Remove a binding from an action.
/// Fails if it's the last binding (must have at least one).
#[tauri::command]
#[specta::specta]
pub fn remove_binding(
    app: AppHandle,
    id: String,
    binding: String,
) -> Result<BindingResponse, String> {
    let mut settings = settings::get_settings(&app);

    // Get the binding to modify
    let binding_to_modify = match settings.bindings.get(&id) {
        Some(b) => b.clone(),
        None => {
            let error_msg = format!("Binding with id '{}' not found", id);
            warn!("remove_binding error: {}", error_msg);
            return Ok(BindingResponse {
                success: false,
                binding: None,
                error: Some(error_msg),
            });
        }
    };

    // Check if this is the last binding
    if binding_to_modify.current_bindings.len() <= 1 {
        let error_msg =
            "Cannot remove the last binding. Each action must have at least one binding."
                .to_string();
        warn!("remove_binding error: {}", error_msg);
        return Ok(BindingResponse {
            success: false,
            binding: None,
            error: Some(error_msg),
        });
    }

    // Check if binding exists
    if !binding_to_modify.current_bindings.contains(&binding) {
        let error_msg = format!("Binding '{}' not found for this action", binding);
        warn!("remove_binding error: {}", error_msg);
        return Ok(BindingResponse {
            success: false,
            binding: None,
            error: Some(error_msg),
        });
    }

    // Unregister the binding (only for non-cancel, cancel is dynamic)
    if id != "cancel" {
        if let Err(e) = unregister_single_shortcut(&app, &binding) {
            let error_msg = format!("Failed to unregister shortcut: {}", e);
            error!("remove_binding error: {}", error_msg);
            // Continue anyway - the binding might not be registered
        }
    }

    // Update settings
    let mut updated_binding = binding_to_modify;
    updated_binding.current_bindings.retain(|b| b != &binding);
    settings.bindings.insert(id, updated_binding.clone());
    settings::write_settings(&app, settings);

    Ok(BindingResponse {
        success: true,
        binding: Some(updated_binding),
        error: None,
    })
}

/// Update an existing binding (replace old with new).
#[tauri::command]
#[specta::specta]
pub fn update_binding(
    app: AppHandle,
    id: String,
    old_binding: String,
    new_binding: String,
) -> Result<BindingResponse, String> {
    let mut settings = settings::get_settings(&app);

    // Get the binding to modify
    let binding_to_modify = match settings.bindings.get(&id) {
        Some(b) => b.clone(),
        None => {
            let error_msg = format!("Binding with id '{}' not found", id);
            warn!("update_binding error: {}", error_msg);
            return Ok(BindingResponse {
                success: false,
                binding: None,
                error: Some(error_msg),
            });
        }
    };

    // Check if old binding exists
    if !binding_to_modify.current_bindings.contains(&old_binding) {
        let error_msg = format!("Binding '{}' not found for this action", old_binding);
        warn!("update_binding error: {}", error_msg);
        return Ok(BindingResponse {
            success: false,
            binding: None,
            error: Some(error_msg),
        });
    }

    // Validate the new shortcut
    if let Err(e) = validate_shortcut_string(&new_binding) {
        warn!("update_binding validation error: {}", e);
        return Err(e);
    }

    // Check for conflicts with other actions
    if let Some((conflict_id, conflict_name)) = check_binding_conflict(&app, &id, &new_binding) {
        let error_msg = format!(
            "Shortcut '{}' is already used by '{}'",
            new_binding, conflict_name
        );
        warn!(
            "update_binding conflict: {} (action id: {})",
            error_msg, conflict_id
        );
        return Ok(BindingResponse {
            success: false,
            binding: None,
            error: Some(error_msg),
        });
    }

    // For non-cancel bindings, update the registration
    if id != "cancel" {
        // Unregister old
        if let Err(e) = unregister_single_shortcut(&app, &old_binding) {
            error!("update_binding: failed to unregister old shortcut: {}", e);
            // Continue anyway
        }

        // Register new
        if let Err(e) = register_single_shortcut(&app, &id, &new_binding) {
            // Try to re-register the old one
            let _ = register_single_shortcut(&app, &id, &old_binding);
            let error_msg = format!("Failed to register new shortcut: {}", e);
            error!("update_binding error: {}", error_msg);
            return Ok(BindingResponse {
                success: false,
                binding: None,
                error: Some(error_msg),
            });
        }
    }

    // Update settings
    let mut updated_binding = binding_to_modify;
    if let Some(pos) = updated_binding
        .current_bindings
        .iter()
        .position(|b| b == &old_binding)
    {
        updated_binding.current_bindings[pos] = new_binding;
    }
    settings.bindings.insert(id, updated_binding.clone());
    settings::write_settings(&app, settings);

    Ok(BindingResponse {
        success: true,
        binding: Some(updated_binding),
        error: None,
    })
}

/// Reset all bindings for an action to defaults.
#[tauri::command]
#[specta::specta]
pub fn reset_bindings(app: AppHandle, id: String) -> Result<BindingResponse, String> {
    let mut settings = settings::get_settings(&app);

    // Get current binding
    let binding_to_modify = match settings.bindings.get(&id) {
        Some(b) => b.clone(),
        None => {
            let error_msg = format!("Binding with id '{}' not found", id);
            warn!("reset_bindings error: {}", error_msg);
            return Ok(BindingResponse {
                success: false,
                binding: None,
                error: Some(error_msg),
            });
        }
    };

    // For non-cancel bindings, update registrations
    if id != "cancel" {
        // Unregister all current bindings
        for shortcut_str in &binding_to_modify.current_bindings {
            let _ = unregister_single_shortcut(&app, shortcut_str);
        }

        // Register all default bindings
        for shortcut_str in &binding_to_modify.default_bindings {
            if let Err(e) = register_single_shortcut(&app, &id, shortcut_str) {
                error!(
                    "reset_bindings: failed to register default '{}': {}",
                    shortcut_str, e
                );
            }
        }
    }

    // Update settings
    let mut updated_binding = binding_to_modify;
    updated_binding.current_bindings = updated_binding.default_bindings.clone();
    settings.bindings.insert(id, updated_binding.clone());
    settings::write_settings(&app, settings);

    Ok(BindingResponse {
        success: true,
        binding: Some(updated_binding),
        error: None,
    })
}

/// Legacy command for backward compatibility - updates the first binding.
/// Prefer using update_binding for new code.
#[tauri::command]
#[specta::specta]
pub fn change_binding(
    app: AppHandle,
    id: String,
    binding: String,
) -> Result<BindingResponse, String> {
    let settings = settings::get_settings(&app);

    // Get the current binding
    let binding_to_modify = match settings.bindings.get(&id) {
        Some(b) => b.clone(),
        None => {
            let error_msg = format!("Binding with id '{}' not found", id);
            warn!("change_binding error: {}", error_msg);
            return Ok(BindingResponse {
                success: false,
                binding: None,
                error: Some(error_msg),
            });
        }
    };

    // Get the first current binding to replace
    let old_binding = binding_to_modify
        .current_bindings
        .first()
        .cloned()
        .unwrap_or_default();

    // Use update_binding to do the actual work
    update_binding(app, id, old_binding, binding)
}

/// Legacy command for backward compatibility.
#[tauri::command]
#[specta::specta]
pub fn reset_binding(app: AppHandle, id: String) -> Result<BindingResponse, String> {
    reset_bindings(app, id)
}

#[tauri::command]
#[specta::specta]
pub fn change_ptt_setting(app: AppHandle, enabled: bool) -> Result<(), String> {
    let mut settings = settings::get_settings(&app);

    // TODO if the setting is currently false, we probably want to
    // cancel any ongoing recordings or actions
    settings.push_to_talk = enabled;

    settings::write_settings(&app, settings);

    Ok(())
}

#[tauri::command]
#[specta::specta]
pub fn change_audio_feedback_setting(app: AppHandle, enabled: bool) -> Result<(), String> {
    let mut settings = settings::get_settings(&app);
    settings.audio_feedback = enabled;
    settings::write_settings(&app, settings);
    Ok(())
}

#[tauri::command]
#[specta::specta]
pub fn change_audio_feedback_volume_setting(app: AppHandle, volume: f32) -> Result<(), String> {
    let mut settings = settings::get_settings(&app);
    settings.audio_feedback_volume = volume;
    settings::write_settings(&app, settings);
    Ok(())
}

#[tauri::command]
#[specta::specta]
pub fn change_sound_theme_setting(app: AppHandle, theme: String) -> Result<(), String> {
    let mut settings = settings::get_settings(&app);
    let parsed = match theme.as_str() {
        "marimba" => SoundTheme::Marimba,
        "pop" => SoundTheme::Pop,
        "custom" => SoundTheme::Custom,
        other => {
            warn!("Invalid sound theme '{}', defaulting to marimba", other);
            SoundTheme::Marimba
        }
    };
    settings.sound_theme = parsed;
    settings::write_settings(&app, settings);
    Ok(())
}

#[tauri::command]
#[specta::specta]
pub fn change_translate_to_english_setting(app: AppHandle, enabled: bool) -> Result<(), String> {
    let mut settings = settings::get_settings(&app);
    settings.translate_to_english = enabled;
    settings::write_settings(&app, settings);
    Ok(())
}

#[tauri::command]
#[specta::specta]
pub fn change_selected_language_setting(app: AppHandle, language: String) -> Result<(), String> {
    let mut settings = settings::get_settings(&app);
    settings.selected_language = language;
    settings::write_settings(&app, settings);
    Ok(())
}

#[tauri::command]
#[specta::specta]
pub fn change_overlay_position_setting(app: AppHandle, position: String) -> Result<(), String> {
    let mut settings = settings::get_settings(&app);
    let parsed = match position.as_str() {
        "none" => OverlayPosition::None,
        "top" => OverlayPosition::Top,
        "bottom" => OverlayPosition::Bottom,
        other => {
            warn!("Invalid overlay position '{}', defaulting to bottom", other);
            OverlayPosition::Bottom
        }
    };
    settings.overlay_position = parsed;
    settings::write_settings(&app, settings);

    // Update overlay position without recreating window
    crate::utils::update_overlay_position(&app);

    Ok(())
}

#[tauri::command]
#[specta::specta]
pub fn change_debug_mode_setting(app: AppHandle, enabled: bool) -> Result<(), String> {
    let mut settings = settings::get_settings(&app);
    settings.debug_mode = enabled;
    settings::write_settings(&app, settings);

    // Emit event to notify frontend of debug mode change
    let _ = app.emit(
        "settings-changed",
        serde_json::json!({
            "setting": "debug_mode",
            "value": enabled
        }),
    );

    Ok(())
}

#[tauri::command]
#[specta::specta]
pub fn change_start_hidden_setting(app: AppHandle, enabled: bool) -> Result<(), String> {
    let mut settings = settings::get_settings(&app);
    settings.start_hidden = enabled;
    settings::write_settings(&app, settings);

    // Notify frontend
    let _ = app.emit(
        "settings-changed",
        serde_json::json!({
            "setting": "start_hidden",
            "value": enabled
        }),
    );

    Ok(())
}

#[tauri::command]
#[specta::specta]
pub fn change_autostart_setting(app: AppHandle, enabled: bool) -> Result<(), String> {
    let mut settings = settings::get_settings(&app);
    settings.autostart_enabled = enabled;
    settings::write_settings(&app, settings);

    // Apply the autostart setting immediately
    let autostart_manager = app.autolaunch();
    if enabled {
        let _ = autostart_manager.enable();
    } else {
        let _ = autostart_manager.disable();
    }

    // Notify frontend
    let _ = app.emit(
        "settings-changed",
        serde_json::json!({
            "setting": "autostart_enabled",
            "value": enabled
        }),
    );

    Ok(())
}

#[tauri::command]
#[specta::specta]
pub fn change_update_checks_setting(app: AppHandle, enabled: bool) -> Result<(), String> {
    let mut settings = settings::get_settings(&app);
    settings.update_checks_enabled = enabled;
    settings::write_settings(&app, settings);

    let _ = app.emit(
        "settings-changed",
        serde_json::json!({
            "setting": "update_checks_enabled",
            "value": enabled
        }),
    );

    Ok(())
}

#[tauri::command]
#[specta::specta]
pub fn update_custom_words(app: AppHandle, words: Vec<String>) -> Result<(), String> {
    let mut settings = settings::get_settings(&app);
    settings.custom_words = words;
    settings::write_settings(&app, settings);
    Ok(())
}

#[tauri::command]
#[specta::specta]
pub fn change_word_correction_threshold_setting(
    app: AppHandle,
    threshold: f64,
) -> Result<(), String> {
    let mut settings = settings::get_settings(&app);
    settings.word_correction_threshold = threshold;
    settings::write_settings(&app, settings);
    Ok(())
}

#[tauri::command]
#[specta::specta]
pub fn change_paste_method_setting(app: AppHandle, method: String) -> Result<(), String> {
    let mut settings = settings::get_settings(&app);
    let parsed = match method.as_str() {
        "ctrl_v" => PasteMethod::CtrlV,
        "direct" => PasteMethod::Direct,
        "none" => PasteMethod::None,
        "shift_insert" => PasteMethod::ShiftInsert,
        "ctrl_shift_v" => PasteMethod::CtrlShiftV,
        other => {
            warn!("Invalid paste method '{}', defaulting to ctrl_v", other);
            PasteMethod::CtrlV
        }
    };
    settings.paste_method = parsed;
    settings::write_settings(&app, settings);
    Ok(())
}

#[tauri::command]
#[specta::specta]
pub fn change_clipboard_handling_setting(app: AppHandle, handling: String) -> Result<(), String> {
    let mut settings = settings::get_settings(&app);
    let parsed = match handling.as_str() {
        "dont_modify" => ClipboardHandling::DontModify,
        "copy_to_clipboard" => ClipboardHandling::CopyToClipboard,
        other => {
            warn!(
                "Invalid clipboard handling '{}', defaulting to dont_modify",
                other
            );
            ClipboardHandling::DontModify
        }
    };
    settings.clipboard_handling = parsed;
    settings::write_settings(&app, settings);
    Ok(())
}

#[tauri::command]
#[specta::specta]
pub fn change_post_process_enabled_setting(app: AppHandle, enabled: bool) -> Result<(), String> {
    let mut settings = settings::get_settings(&app);
    settings.post_process_enabled = enabled;
    settings::write_settings(&app, settings);
    Ok(())
}

#[tauri::command]
#[specta::specta]
pub fn change_post_process_base_url_setting(
    app: AppHandle,
    provider_id: String,
    base_url: String,
) -> Result<(), String> {
    let mut settings = settings::get_settings(&app);
    let label = settings
        .post_process_provider(&provider_id)
        .map(|provider| provider.label.clone())
        .ok_or_else(|| format!("Provider '{}' not found", provider_id))?;

    let provider = settings
        .post_process_provider_mut(&provider_id)
        .expect("Provider looked up above must exist");

    if provider.id != "custom" {
        return Err(format!(
            "Provider '{}' does not allow editing the base URL",
            label
        ));
    }

    provider.base_url = base_url;
    settings::write_settings(&app, settings);
    Ok(())
}

/// Generic helper to validate provider exists
fn validate_provider_exists(
    settings: &settings::AppSettings,
    provider_id: &str,
) -> Result<(), String> {
    if !settings
        .post_process_providers
        .iter()
        .any(|provider| provider.id == provider_id)
    {
        return Err(format!("Provider '{}' not found", provider_id));
    }
    Ok(())
}

#[tauri::command]
#[specta::specta]
pub fn change_post_process_api_key_setting(
    app: AppHandle,
    provider_id: String,
    api_key: String,
) -> Result<(), String> {
    let mut settings = settings::get_settings(&app);
    validate_provider_exists(&settings, &provider_id)?;
    settings.post_process_api_keys.insert(provider_id, api_key);
    settings::write_settings(&app, settings);
    Ok(())
}

#[tauri::command]
#[specta::specta]
pub fn change_post_process_model_setting(
    app: AppHandle,
    provider_id: String,
    model: String,
) -> Result<(), String> {
    let mut settings = settings::get_settings(&app);
    validate_provider_exists(&settings, &provider_id)?;
    settings.post_process_models.insert(provider_id, model);
    settings::write_settings(&app, settings);
    Ok(())
}

#[tauri::command]
#[specta::specta]
pub fn set_post_process_provider(app: AppHandle, provider_id: String) -> Result<(), String> {
    let mut settings = settings::get_settings(&app);
    validate_provider_exists(&settings, &provider_id)?;
    settings.post_process_provider_id = provider_id;
    settings::write_settings(&app, settings);
    Ok(())
}

#[tauri::command]
#[specta::specta]
pub fn add_post_process_prompt(
    app: AppHandle,
    name: String,
    prompt: String,
) -> Result<LLMPrompt, String> {
    let mut settings = settings::get_settings(&app);

    // Generate unique ID using timestamp and random component
    let id = format!("prompt_{}", chrono::Utc::now().timestamp_millis());

    let new_prompt = LLMPrompt {
        id: id.clone(),
        name,
        prompt,
    };

    settings.post_process_prompts.push(new_prompt.clone());
    settings::write_settings(&app, settings);

    Ok(new_prompt)
}

#[tauri::command]
#[specta::specta]
pub fn update_post_process_prompt(
    app: AppHandle,
    id: String,
    name: String,
    prompt: String,
) -> Result<(), String> {
    let mut settings = settings::get_settings(&app);

    if let Some(existing_prompt) = settings
        .post_process_prompts
        .iter_mut()
        .find(|p| p.id == id)
    {
        existing_prompt.name = name;
        existing_prompt.prompt = prompt;
        settings::write_settings(&app, settings);
        Ok(())
    } else {
        Err(format!("Prompt with id '{}' not found", id))
    }
}

#[tauri::command]
#[specta::specta]
pub fn delete_post_process_prompt(app: AppHandle, id: String) -> Result<(), String> {
    let mut settings = settings::get_settings(&app);

    // Don't allow deleting the last prompt
    if settings.post_process_prompts.len() <= 1 {
        return Err("Cannot delete the last prompt".to_string());
    }

    // Find and remove the prompt
    let original_len = settings.post_process_prompts.len();
    settings.post_process_prompts.retain(|p| p.id != id);

    if settings.post_process_prompts.len() == original_len {
        return Err(format!("Prompt with id '{}' not found", id));
    }

    // If the deleted prompt was selected, select the first one or None
    if settings.post_process_selected_prompt_id.as_ref() == Some(&id) {
        settings.post_process_selected_prompt_id =
            settings.post_process_prompts.first().map(|p| p.id.clone());
    }

    settings::write_settings(&app, settings);
    Ok(())
}

#[tauri::command]
#[specta::specta]
pub async fn fetch_post_process_models(
    app: AppHandle,
    provider_id: String,
) -> Result<Vec<String>, String> {
    let settings = settings::get_settings(&app);

    // Find the provider
    let provider = settings
        .post_process_providers
        .iter()
        .find(|p| p.id == provider_id)
        .ok_or_else(|| format!("Provider '{}' not found", provider_id))?;

    if provider.id == APPLE_INTELLIGENCE_PROVIDER_ID {
        #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
        {
            return Ok(vec![APPLE_INTELLIGENCE_DEFAULT_MODEL_ID.to_string()]);
        }

        #[cfg(not(all(target_os = "macos", target_arch = "aarch64")))]
        {
            return Err("Apple Intelligence is only available on Apple silicon Macs running macOS 15 or later.".to_string());
        }
    }

    // Get API key
    let api_key = settings
        .post_process_api_keys
        .get(&provider_id)
        .cloned()
        .unwrap_or_default();

    // Skip fetching if no API key for providers that typically need one
    if api_key.trim().is_empty() && provider.id != "custom" {
        return Err(format!(
            "API key is required for {}. Please add an API key to list available models.",
            provider.label
        ));
    }

    crate::llm_client::fetch_models(provider, api_key).await
}

#[tauri::command]
#[specta::specta]
pub fn set_post_process_selected_prompt(app: AppHandle, id: String) -> Result<(), String> {
    let mut settings = settings::get_settings(&app);

    // Verify the prompt exists
    if !settings.post_process_prompts.iter().any(|p| p.id == id) {
        return Err(format!("Prompt with id '{}' not found", id));
    }

    settings.post_process_selected_prompt_id = Some(id);
    settings::write_settings(&app, settings);
    Ok(())
}

#[tauri::command]
#[specta::specta]
pub fn change_mute_while_recording_setting(app: AppHandle, enabled: bool) -> Result<(), String> {
    let mut settings = settings::get_settings(&app);
    settings.mute_while_recording = enabled;
    settings::write_settings(&app, settings);

    Ok(())
}

#[tauri::command]
#[specta::specta]
pub fn change_append_trailing_space_setting(app: AppHandle, enabled: bool) -> Result<(), String> {
    let mut settings = settings::get_settings(&app);
    settings.append_trailing_space = enabled;
    settings::write_settings(&app, settings);

    Ok(())
}

#[tauri::command]
#[specta::specta]
pub fn change_app_language_setting(app: AppHandle, language: String) -> Result<(), String> {
    let mut settings = settings::get_settings(&app);
    settings.app_language = language.clone();
    settings::write_settings(&app, settings);

    // Refresh the tray menu with the new language
    tray::update_tray_menu(&app, &tray::TrayIconState::Idle, Some(&language));

    Ok(())
}

/// Determine whether a shortcut string contains at least one non-modifier key.
/// We allow single non-modifier keys (e.g. "f5" or "space") but disallow
/// modifier-only combos (e.g. "ctrl" or "ctrl+shift").
fn validate_shortcut_string(raw: &str) -> Result<(), String> {
    let modifiers = [
        "ctrl", "control", "shift", "alt", "option", "meta", "command", "cmd", "super", "win",
        "windows",
    ];
    let has_non_modifier = raw
        .split('+')
        .any(|part| !modifiers.contains(&part.trim().to_lowercase().as_str()));
    if has_non_modifier {
        Ok(())
    } else {
        Err("Shortcut must contain at least one non-modifier key".into())
    }
}

/// Temporarily unregister a binding while the user is editing it in the UI.
/// This avoids firing the action while keys are being recorded.
#[tauri::command]
#[specta::specta]
pub fn suspend_binding(app: AppHandle, id: String) -> Result<(), String> {
    if let Some(b) = settings::get_bindings(&app).get(&id).cloned() {
        if let Err(e) = unregister_shortcut(&app, b) {
            error!("suspend_binding error for id '{}': {}", id, e);
            return Err(e);
        }
    }
    Ok(())
}

/// Re-register the binding after the user has finished editing.
#[tauri::command]
#[specta::specta]
pub fn resume_binding(app: AppHandle, id: String) -> Result<(), String> {
    if let Some(b) = settings::get_bindings(&app).get(&id).cloned() {
        if let Err(e) = register_shortcut(&app, b) {
            error!("resume_binding error for id '{}': {}", id, e);
            return Err(e);
        }
    }
    Ok(())
}

pub fn register_cancel_shortcut(app: &AppHandle) {
    // Cancel shortcut is disabled on Linux due to instability with dynamic shortcut registration
    #[cfg(target_os = "linux")]
    {
        let _ = app;
        return;
    }

    #[cfg(not(target_os = "linux"))]
    {
        let app_clone = app.clone();
        tauri::async_runtime::spawn(async move {
            if let Some(cancel_binding) = get_settings(&app_clone).bindings.get("cancel").cloned() {
                if let Err(e) = register_shortcut(&app_clone, cancel_binding) {
                    eprintln!("Failed to register cancel shortcut: {}", e);
                }
            }
        });
    }
}

pub fn unregister_cancel_shortcut(app: &AppHandle) {
    // Cancel shortcut is disabled on Linux due to instability with dynamic shortcut registration
    #[cfg(target_os = "linux")]
    {
        let _ = app;
        return;
    }

    #[cfg(not(target_os = "linux"))]
    {
        let app_clone = app.clone();
        tauri::async_runtime::spawn(async move {
            if let Some(cancel_binding) = get_settings(&app_clone).bindings.get("cancel").cloned() {
                // We ignore errors here as it might already be unregistered
                let _ = unregister_shortcut(&app_clone, cancel_binding);
            }
        });
    }
}

/// Register a single shortcut string for a given binding ID.
/// This is the low-level function that registers one shortcut.
fn register_single_shortcut(
    app: &AppHandle,
    binding_id: &str,
    shortcut_str: &str,
) -> Result<(), String> {
    // Validate human-level rules first
    if let Err(e) = validate_shortcut_string(shortcut_str) {
        warn!(
            "register_single_shortcut validation error for binding '{}': {}",
            shortcut_str, e
        );
        return Err(e);
    }

    // Parse shortcut and return error if it fails
    let shortcut = match shortcut_str.parse::<Shortcut>() {
        Ok(s) => s,
        Err(e) => {
            let error_msg = format!("Failed to parse shortcut '{}': {}", shortcut_str, e);
            error!("register_single_shortcut parse error: {}", error_msg);
            return Err(error_msg);
        }
    };

    // Prevent duplicate registrations that would silently shadow one another
    if app.global_shortcut().is_registered(shortcut) {
        let error_msg = format!("Shortcut '{}' is already in use", shortcut_str);
        warn!("register_single_shortcut duplicate error: {}", error_msg);
        return Err(error_msg);
    }

    // Clone binding_id for use in the closure
    let binding_id_for_closure = binding_id.to_string();

    app.global_shortcut()
        .on_shortcut(shortcut, move |ah, scut, event| {
            if scut == &shortcut {
                let shortcut_string = scut.into_string();
                let settings = get_settings(ah);

                if let Some(action) = ACTION_MAP.get(&binding_id_for_closure) {
                    if binding_id_for_closure == "cancel" {
                        let audio_manager = ah.state::<Arc<AudioRecordingManager>>();
                        if audio_manager.is_recording() && event.state == ShortcutState::Pressed {
                            action.start(ah, &binding_id_for_closure, &shortcut_string);
                        }
                        return;
                    } else if settings.push_to_talk {
                        if event.state == ShortcutState::Pressed {
                            action.start(ah, &binding_id_for_closure, &shortcut_string);
                        } else if event.state == ShortcutState::Released {
                            action.stop(ah, &binding_id_for_closure, &shortcut_string);
                        }
                    } else {
                        // Toggle mode: toggle on press only
                        if event.state == ShortcutState::Pressed {
                            // Determine action and update state while holding the lock,
                            // but RELEASE the lock before calling the action to avoid deadlocks.
                            // (Actions may need to acquire the lock themselves, e.g., cancel_current_operation)
                            let should_start: bool;
                            {
                                let toggle_state_manager = ah.state::<ManagedToggleState>();
                                let mut states = toggle_state_manager
                                    .lock()
                                    .expect("Failed to lock toggle state manager");

                                let is_currently_active = states
                                    .active_toggles
                                    .entry(binding_id_for_closure.clone())
                                    .or_insert(false);

                                should_start = !*is_currently_active;
                                *is_currently_active = should_start;
                            } // Lock released here

                            // Now call the action without holding the lock
                            if should_start {
                                action.start(ah, &binding_id_for_closure, &shortcut_string);
                            } else {
                                action.stop(ah, &binding_id_for_closure, &shortcut_string);
                            }
                        }
                    }
                } else {
                    warn!(
                        "No action defined in ACTION_MAP for shortcut ID '{}'. Shortcut: '{}', State: {:?}",
                        binding_id_for_closure, shortcut_string, event.state
                    );
                }
            }
        })
        .map_err(|e| {
            let error_msg = format!("Couldn't register shortcut '{}': {}", shortcut_str, e);
            error!("register_single_shortcut registration error: {}", error_msg);
            error_msg
        })?;

    Ok(())
}

/// Unregister a single shortcut string.
fn unregister_single_shortcut(app: &AppHandle, shortcut_str: &str) -> Result<(), String> {
    let shortcut = match shortcut_str.parse::<Shortcut>() {
        Ok(s) => s,
        Err(e) => {
            let error_msg = format!(
                "Failed to parse shortcut '{}' for unregistration: {}",
                shortcut_str, e
            );
            error!("unregister_single_shortcut parse error: {}", error_msg);
            return Err(error_msg);
        }
    };

    app.global_shortcut().unregister(shortcut).map_err(|e| {
        let error_msg = format!("Failed to unregister shortcut '{}': {}", shortcut_str, e);
        error!("unregister_single_shortcut error: {}", error_msg);
        error_msg
    })?;

    Ok(())
}

/// Register all shortcuts for a binding (supports multiple bindings per action).
pub fn register_shortcut(app: &AppHandle, binding: ShortcutBinding) -> Result<(), String> {
    let mut registered: Vec<String> = Vec::new();

    for shortcut_str in &binding.current_bindings {
        if let Err(e) = register_single_shortcut(app, &binding.id, shortcut_str) {
            // Rollback: unregister any shortcuts we successfully registered
            for registered_shortcut in &registered {
                let _ = unregister_single_shortcut(app, registered_shortcut);
            }
            return Err(e);
        }
        registered.push(shortcut_str.clone());
    }

    Ok(())
}

/// Unregister all shortcuts for a binding.
pub fn unregister_shortcut(app: &AppHandle, binding: ShortcutBinding) -> Result<(), String> {
    let mut last_error: Option<String> = None;

    for shortcut_str in &binding.current_bindings {
        if let Err(e) = unregister_single_shortcut(app, shortcut_str) {
            // Continue trying to unregister others, but remember the error
            last_error = Some(e);
        }
    }

    if let Some(e) = last_error {
        return Err(e);
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_validate_shortcut_string_valid() {
        // Single non-modifier key
        assert!(validate_shortcut_string("f5").is_ok());
        assert!(validate_shortcut_string("space").is_ok());
        assert!(validate_shortcut_string("a").is_ok());

        // Modifier + non-modifier key
        assert!(validate_shortcut_string("ctrl+a").is_ok());
        assert!(validate_shortcut_string("option+space").is_ok());
        assert!(validate_shortcut_string("ctrl+shift+f5").is_ok());
        assert!(validate_shortcut_string("cmd+shift+p").is_ok());
    }

    #[test]
    fn test_validate_shortcut_string_invalid() {
        // Single modifier key - invalid
        assert!(validate_shortcut_string("ctrl").is_err());
        assert!(validate_shortcut_string("shift").is_err());
        assert!(validate_shortcut_string("alt").is_err());
        assert!(validate_shortcut_string("option").is_err());
        assert!(validate_shortcut_string("command").is_err());

        // Multiple modifiers only - invalid
        assert!(validate_shortcut_string("ctrl+shift").is_err());
        assert!(validate_shortcut_string("ctrl+alt+shift").is_err());
        assert!(validate_shortcut_string("cmd+option").is_err());
    }

    #[test]
    fn test_shortcut_binding_default_bindings_is_vec() {
        let binding = ShortcutBinding {
            id: "test".to_string(),
            name: "Test".to_string(),
            description: "Test binding".to_string(),
            default_bindings: vec!["ctrl+a".to_string(), "f5".to_string()],
            current_bindings: vec!["ctrl+a".to_string()],
        };

        assert_eq!(binding.default_bindings.len(), 2);
        assert_eq!(binding.current_bindings.len(), 1);
        assert!(binding.current_bindings.contains(&"ctrl+a".to_string()));
    }

    #[test]
    fn test_shortcut_binding_serialization() {
        let binding = ShortcutBinding {
            id: "transcribe".to_string(),
            name: "Transcribe".to_string(),
            description: "Start transcription".to_string(),
            default_bindings: vec!["option+space".to_string()],
            current_bindings: vec!["option+space".to_string(), "f13".to_string()],
        };

        // Test serialization
        let json = serde_json::to_string(&binding).unwrap();
        assert!(json.contains("\"current_bindings\""));
        assert!(json.contains("\"option+space\""));
        assert!(json.contains("\"f13\""));

        // Test deserialization
        let deserialized: ShortcutBinding = serde_json::from_str(&json).unwrap();
        assert_eq!(deserialized.current_bindings.len(), 2);
        assert_eq!(deserialized.current_bindings[0], "option+space");
        assert_eq!(deserialized.current_bindings[1], "f13");
    }

    #[test]
    fn test_shortcut_binding_migration_from_old_format() {
        // Simulate old format with single string
        let old_json = r#"{
            "id": "transcribe",
            "name": "Transcribe",
            "description": "Start transcription",
            "default_bindings": "option+space",
            "current_bindings": "ctrl+a"
        }"#;

        let binding: ShortcutBinding = serde_json::from_str(old_json).unwrap();

        // Should migrate single string to vec with one element
        assert_eq!(binding.default_bindings.len(), 1);
        assert_eq!(binding.default_bindings[0], "option+space");
        assert_eq!(binding.current_bindings.len(), 1);
        assert_eq!(binding.current_bindings[0], "ctrl+a");
    }

    #[test]
    fn test_shortcut_binding_new_format() {
        // New format with array
        let new_json = r#"{
            "id": "transcribe",
            "name": "Transcribe",
            "description": "Start transcription",
            "default_bindings": ["option+space"],
            "current_bindings": ["option+space", "f13"]
        }"#;

        let binding: ShortcutBinding = serde_json::from_str(new_json).unwrap();

        assert_eq!(binding.current_bindings.len(), 2);
        assert_eq!(binding.current_bindings[0], "option+space");
        assert_eq!(binding.current_bindings[1], "f13");
    }
}
