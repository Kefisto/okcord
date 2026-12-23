pub mod audio_player;
pub mod badges;
pub mod button_menu;
pub mod chat_buttons;
pub(crate) mod collapsible_menu;
pub mod commands;
pub mod composer;
pub mod context_menu;
pub mod extensions;
pub mod frecency;
pub mod header_bar;
pub mod images;
#[cfg(target_arch = "x86_64")]
pub mod leyline_slots;
pub mod local_activity;
pub mod member_list_decorators;
pub(crate) mod message_accessories;
pub(crate) mod message_content_layout;
pub mod message_decorations;
pub mod message_popover;
pub mod messages_loaded;
pub mod nickname_icons;
pub mod notices;
pub mod notifications;
pub mod open_guild_settings;
pub mod open_profile;
pub(crate) mod overlay;
pub mod profile_sections;
pub mod relative_time;
#[cfg(all(target_arch = "x86_64", any(windows, target_os = "linux")))]
pub mod running_games;
pub mod self_video;
pub mod self_voice;
pub mod server_list;
#[cfg(target_arch = "x86_64")]
pub mod server_tooltip;
pub mod settings;
pub mod settings_sync;
pub mod speaking;
pub mod streamer_mode;
pub(crate) mod surface_classes;
#[cfg(any(
    all(any(windows, target_os = "linux"), target_arch = "x86_64"),
    all(target_os = "macos", target_arch = "aarch64")
))]
pub(crate) mod theme_attributes;
pub mod user_area;
pub mod user_settings;
#[cfg(all(target_arch = "x86_64", any(windows, target_os = "linux")))]
pub mod voice_panel;
pub(crate) mod voice_recorder;
