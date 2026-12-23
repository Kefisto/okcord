pub mod advanced_permissions;
pub mod alt_krisp_switch;
pub mod always_animate;
pub mod always_expand_profiles;
pub mod always_expand_roles;
pub mod always_trust;
pub mod anonymise_file_names;
#[cfg(all(target_arch = "x86_64", any(windows, target_os = "linux")))]
pub mod attachment_urls;
pub mod auto_zipper;
pub mod better_activities;
pub mod better_folders;
pub mod better_gif_picker;
#[cfg(target_arch = "x86_64")]
pub mod better_settings;
pub mod better_upload_button;
pub mod block_krisp;
pub mod blur_nsfw;
pub mod bypass_pin_prompt;
pub mod cleaner_channel_groups;
pub mod clickable_roles;
pub mod color_sighted;
#[cfg(windows)]
pub mod ctrl_q;
#[cfg(target_arch = "x86_64")]
pub mod custom_idle;
pub mod declared;
#[cfg(all(windows, target_arch = "x86_64"))]
pub mod declutter;
pub mod disable_call_idle;
#[cfg(all(windows, target_arch = "x86_64"))]
pub mod embed_scripts;
#[cfg(all(windows, target_arch = "x86_64"))]
pub mod experiments;
pub mod font_loader;
pub mod force_owner_crown;
#[cfg(target_arch = "x86_64")]
pub mod friend_rows;
pub mod gate;
pub mod gateway;
pub mod gif_paste;
#[cfg(any(test, target_os = "linux"))]
pub mod global_shortcuts;
#[cfg(all(windows, target_arch = "x86_64"))]
pub mod image_zoom;
#[cfg(windows)]
pub mod krisp;
pub mod limitless_screenshare;
pub mod loading_quotes;
pub(crate) mod locate;
#[cfg(target_os = "macos")]
pub mod macos_appkit;
pub mod message_alerts;
#[cfg(any(windows, target_os = "macos", target_os = "linux"))]
pub mod messages;
pub mod mic_loopback_tester;
pub mod middle_click_tweaks;
#[cfg(target_arch = "x86_64")]
pub mod muted_servers_activity_badge;
pub mod native_audio;
pub mod never_pause_previews;
pub mod no_mosaic;
#[cfg(target_arch = "x86_64")]
pub mod no_onboarding_delay;
#[cfg(target_arch = "x86_64")]
pub mod no_pending_count;
pub mod no_role_headers;
pub mod no_rpc;
#[cfg(all(windows, target_arch = "x86_64"))]
pub mod no_system_badge;
pub mod no_typing_animation;
#[cfg(target_arch = "x86_64")]
pub mod no_unblock_to_jump;
pub mod open_channel;
pub mod open_url;
#[cfg(target_arch = "x86_64")]
#[cfg(all(target_arch = "x86_64", any(windows, target_os = "linux")))]
pub mod own_activity_buttons;
pub mod permission_free_will;
pub mod picture_urls;
#[cfg(target_arch = "x86_64")]
pub mod pin_dms;
pub mod plain_folder_icon;
pub mod relaunch;
pub mod repatch;
pub mod role_dot_copy;
pub mod spotify;
pub mod streaming_codec_disabler;
#[cfg(windows)]
pub mod text_gamma;
pub(crate) mod translations;
#[cfg(any(windows, target_os = "macos"))]
pub mod typing;
pub mod unlimited_accounts;
pub mod unlocked_avatar_zoom;
#[cfg(all(windows, target_arch = "x86_64"))]
pub mod video_window;
#[cfg(all(windows, target_arch = "x86_64"))]
pub mod voice_double_click;
pub mod volume_booster;
