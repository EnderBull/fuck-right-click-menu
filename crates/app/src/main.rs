#![cfg_attr(windows, windows_subsystem = "windows")]

mod ui_state;

use frcm_core::{
    resolve_portable_data_dir, AppConfig, ContextMenuScanner, DensityMode, FileSnapshotStore,
    LanguagePreference, MenuEntry, MenuKind, MutationEngine, ProtectionLevel, ScanReport,
    SnapshotStore, SortMode, ThemePreference,
};
use frcm_win_backend::{
    copy_text_to_clipboard, detect_windows_dark_theme, detect_windows_prefers_chinese,
    detect_windows_reduced_motion, is_process_elevated, notify_shell_assoc_changed,
    open_folder_in_explorer, open_in_regedit, restart_explorer, WinRegistryStore, WinRegistryView,
    WinSystemEnv,
};
use slint::{Color, ComponentHandle, ModelRc, SharedString, VecModel};
use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use ui_state::{
    badge_initials, badge_rgb, filter_entries, kind_label, scope_label, status_label, NavCategory,
    QuickFilter,
};

slint::include_modules!();

struct Controller {
    data_dir: PathBuf,
    backups_dir: PathBuf,
    config: AppConfig,
    report: ScanReport,
    nav: NavCategory,
    filter: QuickFilter,
    query: String,
    grid_cols: usize,
    zh: bool,
    dark_mode: bool,
    selected_id: String,
}

impl Controller {
    fn new() -> Self {
        let exe_dir = std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(PathBuf::from))
            .unwrap_or_else(|| PathBuf::from("."));
        let local_appdata = std::env::var_os("LOCALAPPDATA").map(PathBuf::from);
        let resolved = resolve_portable_data_dir(&exe_dir, local_appdata.as_deref());
        let data_dir = resolved.data_dir;
        let backups_dir = data_dir.join("backups");

        let config = AppConfig::load_or_default(&data_dir);
        let dark_mode = match config.theme {
            ThemePreference::System => detect_windows_dark_theme(),
            ThemePreference::Light => false,
            ThemePreference::Dark => true,
        };
        let zh = match config.language {
            LanguagePreference::Auto => detect_windows_prefers_chinese(),
            LanguagePreference::ZhCn => true,
            LanguagePreference::EnUs => false,
        };

        let reg = WinRegistryView::new();
        let env = WinSystemEnv::new();
        let report = ContextMenuScanner::new(&reg, &env).scan_all();

        Self {
            data_dir,
            backups_dir,
            config,
            report,
            nav: NavCategory::All,
            filter: QuickFilter::All,
            query: String::new(),
            grid_cols: 3,
            zh,
            dark_mode,
            selected_id: String::new(),
        }
    }

    fn rescan(&mut self) {
        let reg = WinRegistryView::new();
        let env = WinSystemEnv::new();
        self.report = ContextMenuScanner::new(&reg, &env).scan_all();
    }

    fn snapshot_stats(&self) -> (i32, bool) {
        let store = FileSnapshotStore::new(self.backups_dir.clone());
        match store.list() {
            Ok(list) => {
                let total = list.len() as i32;
                let has_undoable = list.iter().any(|r| !r.rolled_back);
                (total, has_undoable)
            }
            Err(_) => (0, false),
        }
    }

    fn to_item_data(&self, entry: &MenuEntry) -> MenuItemData {
        let (r, g, b) = badge_rgb(entry);
        let can_toggle = matches!(
            entry.kind,
            MenuKind::ClassicShell | MenuKind::ClassicCom | MenuKind::Win11ModernCom
        );
        let can_delete = matches!(entry.kind, MenuKind::ClassicShell | MenuKind::ClassicCom);
        let command_or_target = entry
            .command
            .clone()
            .or_else(|| entry.target_path.clone())
            .or_else(|| entry.clsid.clone())
            .unwrap_or_default();

        MenuItemData {
            id: SharedString::from(entry.id.as_str()),
            display_name: SharedString::from(entry.display_name.as_str()),
            source_app: SharedString::from(entry.source_app.as_str()),
            scope_label: SharedString::from(scope_label(entry.scope, self.zh)),
            kind_label: SharedString::from(kind_label(entry.kind, entry.is_dead_entry, self.zh)),
            status_label: SharedString::from(status_label(
                entry.status,
                entry.protection,
                self.zh,
            )),
            enabled: entry.status.is_enabled(),
            is_dead: entry.is_dead_entry,
            is_protected: entry.protection == ProtectionLevel::SystemCritical,
            protection_reason: SharedString::from(
                entry.protection_reason.as_deref().unwrap_or(""),
            ),
            registry_path: SharedString::from(entry.registry_path.as_str()),
            command_or_target: SharedString::from(command_or_target.as_str()),
            item_type_filter: SharedString::from(entry.item_type_filter.as_deref().unwrap_or("")),
            badge_text: SharedString::from(badge_initials(entry)),
            badge_color: Color::from_rgb_u8(r, g, b),
            can_toggle,
            can_delete,
            extended_shift_only: entry.extended_shift_only,
        }
    }

    fn sync_ui(&self, ui: &AppWindow) {
        ui.global::<Theme>().set_dark_mode(self.dark_mode);
        ui.global::<I18n>().set_zh(self.zh);

        ui.set_win11_classic_enabled(self.report.summary.win11_classic_menu_enabled);
        ui.set_density_mode(self.config.density.as_index());
        ui.set_sort_mode(self.config.sort.as_index());
        ui.set_active_section_title(SharedString::from(self.nav.title(self.zh)));

        // Nav category counts
        let entries = &self.report.entries;
        ui.set_count_all(entries.len() as i32);
        ui.set_count_file(
            entries
                .iter()
                .filter(|e| NavCategory::File.matches(e.scope))
                .count() as i32,
        );
        ui.set_count_folder(
            entries
                .iter()
                .filter(|e| NavCategory::FolderAndBg.matches(e.scope))
                .count() as i32,
        );
        ui.set_count_desktop(
            entries
                .iter()
                .filter(|e| NavCategory::Desktop.matches(e.scope))
                .count() as i32,
        );
        ui.set_count_win11(
            entries
                .iter()
                .filter(|e| NavCategory::Win11Modern.matches(e.scope))
                .count() as i32,
        );
        ui.set_count_new(
            entries
                .iter()
                .filter(|e| NavCategory::ShellNew.matches(e.scope))
                .count() as i32,
        );
        ui.set_count_sendto(
            entries
                .iter()
                .filter(|e| NavCategory::SendTo.matches(e.scope))
                .count() as i32,
        );

        let dead_count = entries
            .iter()
            .filter(|e| {
                e.is_dead_entry
                    && e.protection != ProtectionLevel::SystemCritical
                    && matches!(e.kind, MenuKind::ClassicShell | MenuKind::ClassicCom)
            })
            .count() as i32;
        ui.set_dead_count(dead_count);

        let (snap_count, has_undoable) = self.snapshot_stats();
        ui.set_snapshot_count(snap_count);
        ui.set_has_undoable_snapshot(has_undoable);

        // Filtered & sorted items
        let filtered = filter_entries(
            entries,
            self.nav,
            self.filter,
            &self.query,
            self.config.sort,
        );
        let ui_items: Vec<MenuItemData> = filtered.iter().map(|e| self.to_item_data(e)).collect();
        ui.set_filtered_count(ui_items.len() as i32);

        // Pack into responsive 2-column or 3-column GridRowData
        let cols = self.grid_cols.clamp(2, 3);
        let mut rows = Vec::with_capacity(ui_items.len().div_ceil(cols));
        for chunk in ui_items.chunks(cols) {
            let c0 = chunk[0].clone();
            let (has_c1, c1) = if let Some(item) = chunk.get(1) {
                (true, item.clone())
            } else {
                (false, MenuItemData::default())
            };
            let (has_c2, c2) = if let Some(item) = chunk.get(2) {
                (true, item.clone())
            } else {
                (false, MenuItemData::default())
            };
            rows.push(GridRowData {
                cols: cols as i32,
                c0,
                has_c1,
                c1,
                has_c2,
                c2,
            });
        }

        ui.set_flat_items(ModelRc::new(VecModel::from(ui_items)));
        ui.set_grid_rows(ModelRc::new(VecModel::from(rows)));

        // Refresh selected drawer item if still present
        if !self.selected_id.is_empty() {
            if let Some(entry) = entries.iter().find(|e| e.id == self.selected_id) {
                ui.set_selected_item(self.to_item_data(entry));
            } else {
                ui.set_drawer_open(false);
            }
        }
    }

    fn show_toast(&self, ui: &AppWindow, msg: String, is_error: bool, show_restart: bool) {
        ui.set_toast_message(SharedString::from(msg));
        ui.set_toast_is_error(is_error);
        ui.set_toast_show_restart(show_restart);
        ui.set_toast_visible(true);
    }

    fn save_config(&self) {
        let _ = self.config.save(&self.data_dir);
    }
}

fn main() {
    let ui = AppWindow::new().expect("Failed to initialize Slint UI window");
    ui.global::<Theme>()
        .set_reduced_motion(detect_windows_reduced_motion());
    ui.set_is_admin(is_process_elevated());

    let ctrl = Rc::new(RefCell::new(Controller::new()));
    ctrl.borrow().sync_ui(&ui);

    // Navigation & Filter & Search & Density
    {
        let ctrl = Rc::clone(&ctrl);
        let ui_weak = ui.as_weak();
        ui.on_nav_changed(move |idx| {
            let mut c = ctrl.borrow_mut();
            c.nav = NavCategory::from_index(idx);
            if let Some(ui) = ui_weak.upgrade() {
                c.sync_ui(&ui);
            }
        });
    }

    {
        let ctrl = Rc::clone(&ctrl);
        let ui_weak = ui.as_weak();
        ui.on_filter_changed(move |idx| {
            let mut c = ctrl.borrow_mut();
            c.filter = QuickFilter::from_index(idx);
            if let Some(ui) = ui_weak.upgrade() {
                c.sync_ui(&ui);
            }
        });
    }

    {
        let ctrl = Rc::clone(&ctrl);
        let ui_weak = ui.as_weak();
        ui.on_search_changed(move |text| {
            let mut c = ctrl.borrow_mut();
            c.query = text.to_string();
            if let Some(ui) = ui_weak.upgrade() {
                c.sync_ui(&ui);
            }
        });
    }

    {
        let ctrl = Rc::clone(&ctrl);
        let ui_weak = ui.as_weak();
        ui.on_density_changed(move |mode| {
            let mut c = ctrl.borrow_mut();
            c.config.density = DensityMode::from_index(mode);
            c.save_config();
            if let Some(ui) = ui_weak.upgrade() {
                c.sync_ui(&ui);
            }
        });
    }

    {
        let ctrl = Rc::clone(&ctrl);
        let ui_weak = ui.as_weak();
        ui.on_sort_changed(move |mode| {
            let mut c = ctrl.borrow_mut();
            c.config.sort = SortMode::from_index(mode);
            c.save_config();
            if let Some(ui) = ui_weak.upgrade() {
                c.sync_ui(&ui);
            }
        });
    }

    {
        let ctrl = Rc::clone(&ctrl);
        let ui_weak = ui.as_weak();
        ui.on_grid_columns_changed(move |cols| {
            let mut c = ctrl.borrow_mut();
            c.grid_cols = cols.clamp(2, 3) as usize;
            if let Some(ui) = ui_weak.upgrade() {
                c.sync_ui(&ui);
            }
        });
    }

    // Selection & Drawer
    {
        let ctrl = Rc::clone(&ctrl);
        let ui_weak = ui.as_weak();
        ui.on_item_selected(move |id| {
            let mut c = ctrl.borrow_mut();
            c.selected_id = id.to_string();
            if let Some(ui) = ui_weak.upgrade() {
                if let Some(entry) = c.report.entries.iter().find(|e| e.id == c.selected_id) {
                    ui.set_selected_id(id);
                    ui.set_selected_item(c.to_item_data(entry));
                    ui.set_delete_armed(false);
                    ui.set_drawer_open(true);
                }
            }
        });
    }

    // Toggle Enable / Disable
    {
        let ctrl = Rc::clone(&ctrl);
        let ui_weak = ui.as_weak();
        ui.on_item_toggled(move |id| {
            let mut c = ctrl.borrow_mut();
            let Some(entry) = c
                .report
                .entries
                .iter()
                .find(|e| e.id == id.as_str())
                .cloned()
            else {
                return;
            };

            let mut store = WinRegistryStore::new();
            let mut snaps = FileSnapshotStore::new(c.backups_dir.clone());
            let mut engine = MutationEngine::new(&mut store, &mut snaps);
            let res = if entry.status.is_enabled() {
                engine.disable_entry(&entry)
            } else {
                engine.enable_entry(&entry)
            };

            if let Some(ui) = ui_weak.upgrade() {
                match res {
                    Ok(out) => {
                        notify_shell_assoc_changed();
                        c.rescan();
                        c.sync_ui(&ui);
                        let msg = if c.zh {
                            format!("已自动备份并{}（快照 {}）", out.action, out.snapshot_id)
                        } else {
                            format!("Saved snapshot {} — updated {}", out.snapshot_id, entry.display_name)
                        };
                        c.show_toast(&ui, msg, false, out.requires_explorer_restart);
                    }
                    Err(err) => {
                        c.show_toast(&ui, err.to_string(), true, false);
                    }
                }
            }
        });
    }

    // Delete single entry (after 2-step confirmation)
    {
        let ctrl = Rc::clone(&ctrl);
        let ui_weak = ui.as_weak();
        ui.on_item_deleted(move |id| {
            let mut c = ctrl.borrow_mut();
            let Some(entry) = c
                .report
                .entries
                .iter()
                .find(|e| e.id == id.as_str())
                .cloned()
            else {
                return;
            };

            let mut store = WinRegistryStore::new();
            let mut snaps = FileSnapshotStore::new(c.backups_dir.clone());
            let res = MutationEngine::new(&mut store, &mut snaps).delete_entry(&entry);

            if let Some(ui) = ui_weak.upgrade() {
                match res {
                    Ok(out) => {
                        notify_shell_assoc_changed();
                        c.selected_id.clear();
                        ui.set_drawer_open(false);
                        c.rescan();
                        c.sync_ui(&ui);
                        let msg = if c.zh {
                            format!("已备份 .reg 并删除（可一键撤销，快照 {}）", out.snapshot_id)
                        } else {
                            format!("Backed up .reg & deleted (snapshot {})", out.snapshot_id)
                        };
                        c.show_toast(&ui, msg, false, out.requires_explorer_restart);
                    }
                    Err(err) => {
                        c.show_toast(&ui, err.to_string(), true, false);
                    }
                }
            }
        });
    }

    // Batch Clean Dead Entries
    {
        let ctrl = Rc::clone(&ctrl);
        let ui_weak = ui.as_weak();
        ui.on_clean_dead_clicked(move || {
            let mut c = ctrl.borrow_mut();
            let entries = c.report.entries.clone();
            let mut store = WinRegistryStore::new();
            let mut snaps = FileSnapshotStore::new(c.backups_dir.clone());
            let res = MutationEngine::new(&mut store, &mut snaps).clean_dead_entries(&entries);

            if let Some(ui) = ui_weak.upgrade() {
                match res {
                    Ok(out) => {
                        notify_shell_assoc_changed();
                        c.rescan();
                        c.sync_ui(&ui);
                        let msg = if c.zh {
                            format!(
                                "已备份并清理 {} 个失效残余（快照 {}）",
                                out.affected_count, out.snapshot_id
                            )
                        } else {
                            format!(
                                "Cleaned {} dead entries (snapshot {})",
                                out.affected_count, out.snapshot_id
                            )
                        };
                        c.show_toast(&ui, msg, false, out.requires_explorer_restart);
                    }
                    Err(err) => c.show_toast(&ui, err.to_string(), true, false),
                }
            }
        });
    }

    // Win11 Classic / Modern Style Switch
    {
        let ctrl = Rc::clone(&ctrl);
        let ui_weak = ui.as_weak();
        ui.on_toggle_win11_style(move || {
            let mut c = ctrl.borrow_mut();
            let target_classic = !c.report.summary.win11_classic_menu_enabled;
            let mut store = WinRegistryStore::new();
            let mut snaps = FileSnapshotStore::new(c.backups_dir.clone());
            let res = MutationEngine::new(&mut store, &mut snaps)
                .set_win11_classic_menu(target_classic);

            if let Some(ui) = ui_weak.upgrade() {
                match res {
                    Ok(out) => {
                        c.rescan();
                        c.sync_ui(&ui);
                        let msg = if c.zh {
                            format!("{} — 请点击右侧按钮重启资源管理器生效", out.action)
                        } else {
                            format!("Switched Win11 menu style (snapshot {}) — restart Explorer to apply", out.snapshot_id)
                        };
                        c.show_toast(&ui, msg, false, true);
                    }
                    Err(err) => c.show_toast(&ui, err.to_string(), true, false),
                }
            }
        });
    }

    // Undo Latest Snapshot
    {
        let ctrl = Rc::clone(&ctrl);
        let ui_weak = ui.as_weak();
        ui.on_undo_latest_clicked(move || {
            let mut c = ctrl.borrow_mut();
            let mut store = WinRegistryStore::new();
            let mut snaps = FileSnapshotStore::new(c.backups_dir.clone());
            let res = MutationEngine::new(&mut store, &mut snaps).rollback_latest();

            if let Some(ui) = ui_weak.upgrade() {
                match res {
                    Ok(rec) => {
                        notify_shell_assoc_changed();
                        c.rescan();
                        c.sync_ui(&ui);
                        let msg = if c.zh {
                            format!("已一键撤销：{}（{}）", rec.action, rec.id)
                        } else {
                            format!("Rolled back snapshot {}", rec.id)
                        };
                        c.show_toast(&ui, msg, false, true);
                    }
                    Err(err) => c.show_toast(&ui, err.to_string(), true, false),
                }
            }
        });
    }

    // Open Backups Folder
    {
        let ctrl = Rc::clone(&ctrl);
        let ui_weak = ui.as_weak();
        ui.on_open_backups_clicked(move || {
            let c = ctrl.borrow();
            if let Err(err) = open_folder_in_explorer(&c.backups_dir) {
                if let Some(ui) = ui_weak.upgrade() {
                    c.show_toast(&ui, err.to_string(), true, false);
                }
            }
        });
    }

    // Rescan
    {
        let ctrl = Rc::clone(&ctrl);
        let ui_weak = ui.as_weak();
        ui.on_rescan_clicked(move || {
            let mut c = ctrl.borrow_mut();
            c.rescan();
            if let Some(ui) = ui_weak.upgrade() {
                c.sync_ui(&ui);
                let msg = if c.zh {
                    format!("重新扫描完成，共发现 {} 个右键菜单项", c.report.summary.total)
                } else {
                    format!("Rescan complete: {} entries found", c.report.summary.total)
                };
                c.show_toast(&ui, msg, false, false);
            }
        });
    }

    // Restart Explorer
    {
        let ctrl = Rc::clone(&ctrl);
        let ui_weak = ui.as_weak();
        ui.on_restart_explorer_clicked(move || {
            let c = ctrl.borrow();
            if let Some(ui) = ui_weak.upgrade() {
                match restart_explorer() {
                    Ok(()) => {
                        let msg = if c.zh {
                            "已安全重启资源管理器，最新右键菜单设置已生效".to_string()
                        } else {
                            "Explorer restarted — context menu changes are now active".to_string()
                        };
                        c.show_toast(&ui, msg, false, false);
                    }
                    Err(err) => c.show_toast(&ui, err.to_string(), true, false),
                }
            }
        });
    }

    // Regedit & Copy Path
    {
        let ctrl = Rc::clone(&ctrl);
        let ui_weak = ui.as_weak();
        ui.on_open_regedit_clicked(move |path| {
            let c = ctrl.borrow();
            if let Some(ui) = ui_weak.upgrade() {
                match open_in_regedit(path.as_str()) {
                    Ok(()) => {
                        let msg = if c.zh {
                            "已启动注册表编辑器并尝试定位该路径".to_string()
                        } else {
                            "Opened Registry Editor at target path".to_string()
                        };
                        c.show_toast(&ui, msg, false, false);
                    }
                    Err(err) => c.show_toast(&ui, err.to_string(), true, false),
                }
            }
        });
    }

    {
        let ctrl = Rc::clone(&ctrl);
        let ui_weak = ui.as_weak();
        ui.on_copy_path_clicked(move |path| {
            let c = ctrl.borrow();
            if let Some(ui) = ui_weak.upgrade() {
                match copy_text_to_clipboard(path.as_str()) {
                    Ok(()) => {
                        let msg = if c.zh {
                            "已复制路径到剪贴板".to_string()
                        } else {
                            "Copied path to clipboard".to_string()
                        };
                        c.show_toast(&ui, msg, false, false);
                    }
                    Err(err) => c.show_toast(&ui, err.to_string(), true, false),
                }
            }
        });
    }

    // Theme & Language toggles
    {
        let ctrl = Rc::clone(&ctrl);
        let ui_weak = ui.as_weak();
        ui.on_toggle_theme_clicked(move || {
            let mut c = ctrl.borrow_mut();
            c.dark_mode = !c.dark_mode;
            c.config.theme = if c.dark_mode {
                ThemePreference::Dark
            } else {
                ThemePreference::Light
            };
            c.save_config();
            if let Some(ui) = ui_weak.upgrade() {
                c.sync_ui(&ui);
            }
        });
    }

    {
        let ctrl = Rc::clone(&ctrl);
        let ui_weak = ui.as_weak();
        ui.on_toggle_language_clicked(move || {
            let mut c = ctrl.borrow_mut();
            c.zh = !c.zh;
            c.config.language = if c.zh {
                LanguagePreference::ZhCn
            } else {
                LanguagePreference::EnUs
            };
            c.save_config();
            if let Some(ui) = ui_weak.upgrade() {
                c.sync_ui(&ui);
            }
        });
    }

    {
        let ui_weak = ui.as_weak();
        ui.on_dismiss_toast(move || {
            if let Some(ui) = ui_weak.upgrade() {
                ui.set_toast_visible(false);
            }
        });
    }

    ui.run().expect("Slint event loop failed");
}
