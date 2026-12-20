#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod access;
mod appearance;
mod changelog;
mod commands;
mod config;
mod constants;
// CurseForge вмикається прапорцем `constants::ENABLE_CURSEFORGE` (потрібен API-ключ гравця).
#[allow(dead_code)]
mod curseforge;
mod custom;
mod danger;
mod diagnostics;
mod error;
mod features;
mod horizon;
mod hardware;
mod events;
mod i18n;
mod import_pack;
mod inspector;
mod instance;
mod java;
mod lan_agent;
mod launch;
mod loaders;
mod manage;
mod manifest;
mod migrate;
mod minecraft;
mod mirrors;
mod modpack;
mod modrinth;
mod mods;
mod nbt;
mod network;
mod pack_debugger;
mod paths;
mod project;
mod radmin;
mod server_status;
mod servers;
mod share;
mod skins;
mod social;
mod state;
mod sync;
mod tools;
mod toolkit;
mod system;
mod updater;
mod util;
mod version;

use tauri::Manager;

fn main() {
    tauri::Builder::default()
        .manage(state::AppState::new())
        .setup(|app| {
            updater::cleanup_old_executable();
            // Вікно створюється прихованим (`visible: false`) і з'являється вже з потрібною темою
            // рамки, матеріалом і фоном — без білого чи прозорого кадру на старті.
            if let Some(window) = app.get_webview_window("main") {
                let look = paths::Paths::app_root(app.handle())
                    .map(|root| tauri::async_runtime::block_on(config::load(&root)).appearance)
                    .unwrap_or_default();
                appearance::apply(&window, &look.theme_mode, &look.backdrop_material);
                let _ = window.show();
                let _ = window.set_focus();
            }
            // Дзеркала: спершу кеш із диска (миттєво, без мережі), потім — свіжий конфіг у фоні.
            if let Ok(root) = paths::Paths::app_root(app.handle()) {
                mirrors::init_from_disk(&root);
                let client = app.state::<state::AppState>().client.clone();
                tauri::async_runtime::spawn(async move {
                    mirrors::refresh(&client, &root).await;
                });
            }
            // Акаунт і Rich Presence: heartbeat у фоні (без інтернету — тихо чекає мережу).
            social::start(app.handle().clone());
            // Індикатор «Онлайн / Офлайн»: офлайн збірки проєкту не запускаються.
            network::start(app.handle().clone());
            Ok(())
        })
        // Згорнуте вікно — режим сну WebView2 і звільнення пам'яті; розгорнуте — пробудження.
        .on_window_event(|window, event| {
            let Some(webview) = window.app_handle().get_webview_window(window.label()) else {
                return;
            };
            // Втрата фокусу (Focused(false)) нічого не будить: вона приходить і посеред згортання.
            let minimized = || webview.is_minimized().unwrap_or(false);
            match event {
                tauri::WindowEvent::Resized(_) if minimized() => system::on_minimized(&webview),
                tauri::WindowEvent::Resized(_) | tauri::WindowEvent::Focused(true) if !minimized() => {
                    system::on_restored(&webview)
                }
                _ => {}
            }
        })
        .invoke_handler(tauri::generate_handler![
            commands::get_init_info,
            commands::open_sponsor,
            commands::open_horizon_mods,
            commands::check_webview,
            commands::open_webview_download,
            social::account_info,
            social::account_recovery_code,
            social::regenerate_recovery_code,
            social::onboarding_account,
            social::claim_username,
            social::logout_account,
            social::account_details,
            social::rename_account,
            social::delete_account,
            social::set_invisible,
            network::network_status,
            social::social_snapshot,
            social::search_users,
            access::admin_project_panel,
            access::admin_set_project_defaults,
            access::admin_set_member_packs,
            access::admin_set_member_role,
            social::send_friend_request,
            social::respond_friend_request,
            social::remove_friend,
            social::request_pack_access,
            social::respond_pack_request,
            share::set_pack_visibility,
            share::download_friend_pack,
            commands::finish_onboarding,
            commands::check_launcher_update,
            commands::sync_all,
            commands::install_launcher_update,
            commands::connect_project,
            commands::leave_project,
            commands::list_projects,
            commands::load_changelog,
            commands::open_github,
            commands::load_project,
            commands::load_project_cached,
            commands::instance_details,
            commands::server_status,
            radmin::radmin_status,
            radmin::radmin_install,
            radmin::radmin_open,
            radmin::radmin_open_site,
            commands::save_settings,
            appearance::apply_window_appearance,
            appearance::get_supported_window_materials,
            commands::mirrors_info,
            commands::apply_graphics_preset,
            commands::set_instance_preset,
            commands::pick_folder,
            commands::set_data_dir,
            commands::open_data_folder,
            commands::add_profile,
            commands::remove_profile,
            commands::set_active_profile,
            commands::save_skin,
            commands::pick_skin,
            commands::clear_skin,
            commands::get_skin,
            commands::play,
            commands::stop_instance,
            commands::repair_instance,
            commands::debug_instance,
            commands::instance_extras,
            commands::pick_zip,
            commands::import_local_pack,
            commands::open_instance_folder,
            commands::list_installed,
            commands::delete_instance,
            commands::forget_instance,
            commands::export_custom_instance,
            commands::mod_details,
            commands::open_modrinth,
            commands::instance_disk_usage,
            commands::delete_all_instances,
            commands::crash_report,
            commands::diagnose_crash,
            commands::diagnose_error,
            commands::minecraft_versions,
            commands::loader_versions,
            commands::loader_game_versions,
            commands::create_custom_instance,
            commands::pick_pack_icon,
            commands::set_custom_icon,
            commands::set_custom_author_hidden,
            commands::mod_sources,
            commands::mod_categories,
            commands::search_mods,
            commands::mod_versions,
            commands::list_mods,
            commands::install_mod,
            commands::set_mod_enabled,
            commands::remove_mod,
            commands::open_mods_folder,
            commands::content_status,
            commands::install_shader_mod,
            commands::search_modpacks,
            commands::modpack_versions,
            commands::install_modpack,
            commands::reset_launcher_data,
            commands::uninstall_launcher,
            tools::get_pc_specs,
            tools::set_custom_gpu,
            tools::inspect_custom_instance,
            tools::autofix_custom_instance,
            tools::rollback_custom_instance,
            tools::check_mod_updates,
            tools::update_mods,
            tools::install_feature_modules,
            tools::setup_coop,
            tools::scan_local_modpacks,
            tools::pick_modpack_folder,
            tools::import_local_instance,
            tools::export_light_pack,
            toolkit::instance_servers,
            toolkit::save_instance_servers,
            toolkit::instance_worlds,
            toolkit::backup_world,
            toolkit::open_world_folder,
            toolkit::instance_screenshots,
            toolkit::screenshot_thumb,
            toolkit::screenshot_full,
            toolkit::open_instance_subfolder,
            toolkit::clean_instance,
            toolkit::game_log,
            toolkit::save_game_log,
            skins::nickname_skin
        ])
        .build(tauri::generate_context!())
        .expect("помилка запуску лаунчера")
        .run(|handle, event| {
            // Лаунчер закривається: друзі бачать «Офлайн» одразу, а не через 150 с.
            if let tauri::RunEvent::Exit = event {
                if !handle.state::<state::AppState>().is_shutting_down() {
                    social::shutdown(handle);
                }
            }
        });
}
