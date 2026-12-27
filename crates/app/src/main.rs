#![cfg_attr(all(windows, not(test)), windows_subsystem = "windows")]

mod guard_ui;
mod manage;
pub(crate) mod mcp_http;
mod middle_scroll;
mod ui_state;

use frcm_core::{
    builtin_templates, export_preset, find_template, installed_template_ids, preview_preset_import,
    resolve_portable_data_dir, template_install_state, AppConfig, ContextMenuScanner,
    CustomMenuPosition, CustomMenuSpec, DensityMode, FileSnapshotStore, ItemStatus,
    LanguagePreference, MenuEntry, MenuKind, MenuScope, MutationEngine, MutationOutcome,
    PresetBundle, ProtectionLevel, ScanReport, SnapshotRecord, SnapshotStore, SortMode,
    TemplateInstallState, ThemePreference, MCP_SERVER_NAME, PRESET_SCHEMA_VERSION,
};
use frcm_win_backend::{
    apply_win11_frameless_style, browse_file_dialog, collect_probe_targets, copy_text_to_clipboard,
    detect_windows_dark_theme, detect_windows_prefers_chinese, detect_windows_reduced_motion,
    extract_icons_for_entries, generate_secure_token_hex, is_process_elevated,
    notify_shell_assoc_changed, open_folder_in_explorer, open_in_regedit, open_url_in_browser,
    probe_com_metadata_in_current_process, restart_explorer, save_file_dialog, ComProbeResult,
    ComTitleProbeTarget, IconPayload, WinRegistryStore, WinRegistryView, WinSendToStore,
    WinSystemEnv,
};
use mcp_http::{McpHttpServer, McpMutationNotice};
use slint::{
    Color, ComponentHandle, Image, Model, ModelRc, Rgba8Pixel, SharedPixelBuffer, SharedString,
    VecModel,
};
use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::io::{Read, Write};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::rc::Rc;
use std::sync::{mpsc, Arc, Mutex};
use ui_state::{
    badge_initials_from_text, badge_rgb, effective_display_name, filter_entries, filter_history,
    kind_label, scope_label, source_label, status_label, NavCategory, QuickFilter,
};

slint::include_modules!();

const PROBE_ARG: &str = "--internal-probe-titles";

const GITHUB_REPO_URL: &str = "https://github.com/EnderBull/fuck-right-click-menu";

struct Controller {
    guard: guard_ui::State,
    desk: manage::Desk,
    confirm_undo: Option<(String, std::time::Instant)>,
    toggle_confirm: Option<(String, std::time::Instant)>,
    data_dir: PathBuf,
    backups_dir: PathBuf,
    scripts_dir: PathBuf,
    mutation_lock: Arc<Mutex<()>>,
    config: AppConfig,
    refresh_tx: Option<mpsc::Sender<WorkerJob>>,
    pending: bool,
    generation: u64,
    report: ScanReport,
    snapshots_cache: Vec<SnapshotRecord>,
    probed_titles: BTreeMap<String, String>,
    probed_icons: BTreeMap<String, String>,
    entry_icons: HashMap<String, Image>,
    nav: NavCategory,
    filter: QuickFilter,
    query: String,
    grid_cols: usize,
    zh: bool,
    dark_mode: bool,
    selected_id: String,
    retired: Vec<std::thread::JoinHandle<()>>,
    mcp_server: Option<McpHttpServer>,
    mcp_paused: bool,
    access: frcm_core::mcp::Access,
    mcp_error: String,
    loaded_preset: Option<(String, PresetBundle)>,
    toast_timer: slint::Timer,
    // Persistent Slint models so in-place updates preserve ToggleSwitch animations
    flat_model: Rc<VecModel<MenuItemData>>,
    grid_model: Rc<VecModel<GridRowData>>,
}

impl Controller {
    fn new(
        installed_profile: Option<PathBuf>,
        update_dir: Option<PathBuf>,
        portable: Option<PathBuf>,
    ) -> Self {
        let exe_dir = portable
            .or_else(|| std::env::current_exe().ok())
            .and_then(|p| p.parent().map(PathBuf::from))
            .unwrap_or_else(|| PathBuf::from("."));
        let local_appdata = std::env::var_os("LOCALAPPDATA").map(PathBuf::from);
        let installed = installed_profile.is_some();
        let upgrading = update_dir.is_some();
        let data_dir = installed_profile.or(update_dir).unwrap_or_else(|| {
            resolve_portable_data_dir(&exe_dir, local_appdata.as_deref()).data_dir
        });
        let mut config = AppConfig::load_or_default(&data_dir);
        // Scheduled startup must not open an elevated HTTP endpoint using
        // the token or enabled flag from a portable configuration file.
        // Keep the persisted preference and token intact for manual launches.
        if !installed
            && !upgrading
            && config.ensure_mcp_token(generate_secure_token_hex)
            && (config.mcp_auth_token.is_empty() || config.save(&data_dir).is_err())
        {
            config.mcp_enabled = false;
            config.mcp_auth_token.clear();
        }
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

        Self::from_settings(data_dir, config, installed || upgrading, dark_mode, zh)
    }

    fn from_settings(
        data_dir: PathBuf,
        config: AppConfig,
        installed: bool,
        dark_mode: bool,
        zh: bool,
    ) -> Self {
        let backups_dir = data_dir.join("backups");
        let scripts_dir = data_dir.join("scripts");
        let mutation_lock = Arc::new(Mutex::new(()));
        Self {
            data_dir,
            backups_dir,
            scripts_dir,
            mutation_lock,
            config,
            guard: Default::default(),
            desk: Default::default(),
            confirm_undo: None,
            toggle_confirm: None,
            pending: false,
            generation: 0,
            refresh_tx: None,
            report: ScanReport::default(),
            snapshots_cache: Vec::new(),
            probed_titles: BTreeMap::new(),
            probed_icons: BTreeMap::new(),
            entry_icons: HashMap::new(),
            nav: NavCategory::All,
            filter: QuickFilter::All,
            query: String::new(),
            grid_cols: 3,
            zh,
            dark_mode,
            selected_id: String::new(),
            retired: Vec::new(),
            mcp_server: None,
            mcp_paused: installed,
            access: Default::default(),
            mcp_error: String::new(),
            loaded_preset: None,
            toast_timer: slint::Timer::default(),
            flat_model: Rc::new(VecModel::default()),
            grid_model: Rc::new(VecModel::default()),
        }
    }

    fn submit(
        &mut self,
        ui: &AppWindow,
        kind: ChangeKind,
        apply: impl FnOnce(&mut GuiEngine<'_>) -> Result<MutationOutcome, frcm_core::MutationError>
            + Send
            + 'static,
    ) {
        if self.pending {
            self.show_toast(
                ui,
                if self.zh {
                    "请等待上次修改完成"
                } else {
                    "A change is still in progress"
                }
                .into(),
                false,
                false,
            );
            return;
        }
        self.pending = self
            .refresh_tx
            .as_ref()
            .is_some_and(|tx| tx.send(WorkerJob::Change(kind, Box::new(apply))).is_ok());
        if !self.pending {
            self.show_toast(
                ui,
                "后台任务不可用 / Worker unavailable".into(),
                true,
                false,
            );
        }
    }

    fn rescan(&mut self) {
        self.generation += 1;
        if let Some(tx) = &self.refresh_tx {
            let _ = tx.send(WorkerJob::Refresh(self.generation));
        }
    }

    fn confirm_restore(&mut self, ui: &AppWindow, id: &str) -> Option<bool> {
        let record = self
            .snapshots_cache
            .iter()
            .find(|r| r.id == id && r.undoable(&self.guard.book))?;
        let guarded = !record.quick_undo(&self.guard.book);
        if guarded
            && !self
                .confirm_undo
                .take()
                .is_some_and(|(s, t)| s == id && t.elapsed().as_secs() < 10)
        {
            self.confirm_undo = Some((id.into(), std::time::Instant::now()));
            self.show_toast(
                ui,
                if self.zh {
                    "撤销会更改或解除关联保护。10 秒内再次点击确认"
                } else {
                    "Undo changes or removes protection. Click again within 10 s."
                }
                .into(),
                true,
                false,
            );
            return None;
        }
        Some(guarded)
    }
    fn snapshot_stats(&self) -> (i32, bool) {
        let total = self.snapshots_cache.len() as i32;
        let has_undoable = self
            .snapshots_cache
            .iter()
            .any(|r| r.quick_undo(&self.guard.book));
        (total, has_undoable)
    }

    fn to_item_data(&self, entry: &MenuEntry) -> MenuItemData {
        let (r, g, b) = badge_rgb(entry);
        let shown_name = effective_display_name(entry, &self.probed_titles, self.zh);
        let can_toggle = entry.can_toggle();
        let can_edit = entry.kind == MenuKind::ClassicShell
            && entry.protection != ProtectionLevel::SystemCritical;
        let can_delete = !entry.shared_block_read_only()
            && matches!(
                entry.kind,
                MenuKind::ClassicShell | MenuKind::ClassicCom | MenuKind::SendTo
            );
        let command_or_target = entry
            .command
            .clone()
            .or_else(|| entry.target_path.clone())
            .or_else(|| entry.clsid.clone())
            .unwrap_or_default();

        MenuItemData {
            id: SharedString::from(entry.id.as_str()),
            display_name: SharedString::from(shown_name.as_str()),
            source_app: SharedString::from(source_label(entry, self.zh)),
            scope_label: SharedString::from(
                match entry
                    .item_type_filter
                    .as_deref()
                    .and_then(|s| s.split(", ").next())
                {
                    Some("AllFilesystemObjects") => {
                        if self.zh {
                            "文件和文件夹"
                        } else {
                            "Files & folders"
                        }
                    }
                    Some(base) if base.starts_with("SystemFileAssociations\\") => {
                        base.rsplit('\\').next().unwrap_or(base)
                    }
                    _ => scope_label(entry.scope, self.zh),
                },
            ),
            kind_label: SharedString::from(kind_label(entry.kind, entry.is_dead_entry, self.zh)),
            status_label: SharedString::from(status_label(entry, self.zh)),
            enabled: entry.status.is_enabled(),
            is_dead: entry.is_dead_entry,
            can_guard: entry.protection != ProtectionLevel::SystemCritical
                && !entry.is_dead_entry
                && matches!(
                    entry.kind,
                    MenuKind::ClassicCom | MenuKind::Win11ModernCom | MenuKind::ClassicShell
                )
                && (entry.command.is_some() || entry.clsid.is_some()),
            guard_mode: self
                .guard
                .book
                .rules
                .iter()
                .find(|r| r.id == entry.id)
                .map_or(0, |r| {
                    if r.until.is_some() {
                        3
                    } else if r.policy == frcm_core::guard::Policy::Auto {
                        2
                    } else {
                        1
                    }
                }),
            library_menu: entry.id == "classic_com:folder:{3dad6c5d-2167-4cae-9914-f99e41c12cfa}",
            is_protected: entry.protection == ProtectionLevel::SystemCritical,
            protection_reason: SharedString::from(
                frcm_core::protection::localized_protection_reason(
                    entry.protection_reason.as_deref().unwrap_or_default(),
                    self.zh,
                ),
            ),
            registry_path: SharedString::from(entry.registry_path.as_str()),
            command_or_target: SharedString::from(command_or_target.as_str()),
            item_type_filter: SharedString::from(entry.item_type_filter.as_deref().unwrap_or("")),
            badge_text: SharedString::from(badge_initials_from_text(
                &shown_name,
                entry.is_dead_entry,
                entry.protection == ProtectionLevel::SystemCritical,
            )),
            badge_color: Color::from_rgb_u8(r, g, b),
            has_icon: self.entry_icons.contains_key(&entry.id),
            icon_image: self.entry_icons.get(&entry.id).cloned().unwrap_or_default(),
            can_toggle,
            can_edit,
            can_delete,
            extended_shift_only: entry.extended_shift_only,
            raw_key_name: SharedString::from(entry.raw_name.as_str()),
            is_history: false,
            before_text: SharedString::default(),
            after_text: SharedString::default(),
            timestamp_text: SharedString::default(),
            reg_backup_file: SharedString::default(),
        }
    }

    fn to_history_item_data(&self, rec: &SnapshotRecord) -> MenuItemData {
        let (before, after) = rec.resolved_before_after(self.zh);
        let ts = rec.format_timestamp(frcm_core::snapshot::local_offset(rec.created_unix_secs));
        let short_ts = ts.get(5..).unwrap_or(&ts);
        let active = rec.undoable(&self.guard.book);
        let expired = rec.expired(&self.guard.book);
        let diff_preview = format!("{before} → {after}");
        let title = if !self.zh {
            format!("Snapshot {}", rec.id)
        } else if !rec.target_name.is_empty() {
            format!("{} · {}", rec.target_name, rec.action)
        } else {
            rec.action.clone()
        };
        let title = if rec.guarded(&self.guard.book) {
            format!("{} · {title}", if self.zh { "守护关联" } else { "Guarded" })
        } else {
            title
        };
        let (badge_r, badge_g, badge_b) = if active {
            (0, 103, 192)
        } else {
            (100, 116, 139)
        };

        MenuItemData {
            id: SharedString::from(rec.id.as_str()),
            display_name: SharedString::from(title.as_str()),
            source_app: SharedString::from(diff_preview.as_str()),
            scope_label: SharedString::from(short_ts),
            kind_label: SharedString::from(if rec.pending() {
                if self.zh {
                    "待恢复"
                } else {
                    "Pending"
                }
            } else if expired {
                if self.zh {
                    "规则恢复记录已过期"
                } else {
                    "Rule recovery expired"
                }
            } else if rec.archive_only() {
                if self.zh {
                    "仅供核对"
                } else {
                    "Archive"
                }
            } else if active {
                if self.zh {
                    "可回滚"
                } else {
                    "Undoable"
                }
            } else if self.zh {
                "已回滚"
            } else {
                "Rolled Back"
            }),
            status_label: SharedString::from(if rec.pending() {
                if self.zh {
                    "未完成，请继续恢复"
                } else {
                    "Resume recovery"
                }
            } else if expired || rec.archive_only() {
                if self.zh {
                    "不可自动回放"
                } else {
                    "Manual review"
                }
            } else if active {
                if self.zh {
                    "生效中（关闭即回滚）"
                } else {
                    "Active (Toggle to Undo)"
                }
            } else if self.zh {
                "已还原"
            } else {
                "Reverted"
            }),
            enabled: active,
            can_guard: false,
            guard_mode: 0,
            library_menu: false,
            is_dead: false,
            is_protected: false,
            protection_reason: SharedString::default(),
            registry_path: SharedString::from(rec.touched_paths_summary()),
            command_or_target: SharedString::default(),
            item_type_filter: SharedString::default(),
            badge_text: SharedString::from(if expired || rec.archive_only() {
                "—"
            } else if !self.zh {
                if active {
                    "A"
                } else {
                    "R"
                }
            } else if active {
                "改"
            } else {
                "还"
            }),
            badge_color: Color::from_rgb_u8(badge_r, badge_g, badge_b),
            has_icon: false,
            icon_image: Image::default(),
            can_toggle: active,
            can_edit: false,
            can_delete: false,
            extended_shift_only: false,
            raw_key_name: SharedString::from(rec.id.as_str()),
            is_history: true,
            before_text: SharedString::from(before),
            after_text: SharedString::from(after),
            timestamp_text: SharedString::from(ts),
            reg_backup_file: SharedString::from(rec.reg_backup_file.as_deref().unwrap_or("")),
        }
    }

    fn build_current_items(&self) -> Vec<MenuItemData> {
        if self.nav == NavCategory::History {
            let filtered = filter_history(
                &self.snapshots_cache,
                self.filter,
                &self.query,
                self.config.sort,
                self.zh,
            );
            filtered
                .iter()
                .map(|r| self.to_history_item_data(r))
                .collect()
        } else {
            let filtered = filter_entries(
                &self.report.entries,
                &self.probed_titles,
                self.nav,
                self.filter,
                &self.query,
                self.config.sort,
                self.zh,
            );
            filtered.iter().map(|e| self.to_item_data(e)).collect()
        }
    }

    fn pack_grid_rows(&self, ui_items: &[MenuItemData]) -> Vec<GridRowData> {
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
        rows
    }

    fn update_models_smoothly(&self, ui_items: Vec<MenuItemData>) {
        let rows = self.pack_grid_rows(&ui_items);

        // If exact item IDs match in order, patch row-by-row so Slint preserves all widget animations
        let flat_same_ids = self.flat_model.row_count() == ui_items.len()
            && ui_items.iter().enumerate().all(|(i, item)| {
                self.flat_model
                    .row_data(i)
                    .is_some_and(|old| old.id == item.id)
            });

        if flat_same_ids {
            for (i, item) in ui_items.into_iter().enumerate() {
                if self.flat_model.row_data(i).as_ref() != Some(&item) {
                    self.flat_model.set_row_data(i, item);
                }
            }
        } else {
            self.flat_model.set_vec(ui_items);
        }

        let grid_same_layout = self.grid_model.row_count() == rows.len()
            && rows.iter().enumerate().all(|(i, r)| {
                self.grid_model
                    .row_data(i)
                    .is_some_and(|old| old.cols == r.cols && old.c0.id == r.c0.id)
            });

        if grid_same_layout {
            for (i, r) in rows.into_iter().enumerate() {
                if self.grid_model.row_data(i).as_ref() != Some(&r) {
                    self.grid_model.set_row_data(i, r);
                }
            }
        } else {
            self.grid_model.set_vec(rows);
        }
    }

    /// Patches a single toggled entry directly inside the persistent VecModels so
    /// Slint's `ToggleSwitch` glide animation plays smoothly without widget recreation.
    fn patch_single_item_in_place(&self, ui: &AppWindow, updated: &MenuItemData) {
        for i in 0..self.flat_model.row_count() {
            if let Some(old) = self.flat_model.row_data(i) {
                if old.id == updated.id {
                    self.flat_model.set_row_data(i, updated.clone());
                    break;
                }
            }
        }
        for i in 0..self.grid_model.row_count() {
            if let Some(mut row) = self.grid_model.row_data(i) {
                let mut changed = false;
                if row.c0.id == updated.id {
                    row.c0 = updated.clone();
                    changed = true;
                } else if row.has_c1 && row.c1.id == updated.id {
                    row.c1 = updated.clone();
                    changed = true;
                } else if row.has_c2 && row.c2.id == updated.id {
                    row.c2 = updated.clone();
                    changed = true;
                }
                if changed {
                    self.grid_model.set_row_data(i, row);
                    break;
                }
            }
        }
        if self.selected_id == updated.id.as_str() {
            ui.set_selected_item(updated.clone());
        }
    }

    fn sync_meta_counts(&self, ui: &AppWindow) {
        ui.global::<Theme>().set_dark_mode(self.dark_mode);
        ui.global::<I18n>().set_zh(self.zh);

        ui.set_win11_classic_enabled(self.report.summary.win11_classic_menu_enabled);
        ui.set_density_mode(self.config.density.as_index());
        ui.set_sort_mode(self.config.sort.as_index());
        ui.set_theme_pref(self.config.theme.as_index());
        ui.set_gpu_rendering(self.config.gpu_rendering);
        ui.set_lang_pref(self.config.language.as_index());
        ui.set_data_dir_display(SharedString::from(self.data_dir.to_string_lossy().as_ref()));
        ui.set_active_section_title(SharedString::from(self.nav.title(self.zh)));

        // Sync MCP settings status & ready-to-paste client JSON config (with Bearer auth header)
        let port = self.config.mcp_port;
        let endpoint = format!("http://127.0.0.1:{port}/mcp");
        let token = self.config.mcp_auth_token.as_str();
        let snippet = format!(
            "{{\n  \"mcpServers\": {{\n    \"{MCP_SERVER_NAME}\": {{\n      \"url\": \"{endpoint}\",\n      \"headers\": {{\n        \"Authorization\": \"Bearer {token}\"\n      }}\n    }}\n  }}\n}}"
        );
        ui.set_mcp_enabled(self.config.mcp_enabled && !self.mcp_paused);
        ui.set_mcp_running(self.mcp_server.is_some());
        ui.set_mcp_port_text(SharedString::from(port.to_string()));
        ui.set_mcp_endpoint_url(SharedString::from(endpoint));
        ui.set_mcp_config_snippet(SharedString::from(snippet));
        let status = if self.mcp_paused && self.config.mcp_enabled {
            if self.zh {
                "登录或升级后 MCP 已暂停。需要时请手动开启。"
            } else {
                "MCP paused after sign-in or update. Start manually if needed."
            }
        } else {
            self.mcp_error.as_str()
        };
        ui.set_mcp_status_error(SharedString::from(status));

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
                    && e.protection == ProtectionLevel::ThirdParty
                    && matches!(e.kind, MenuKind::ClassicShell | MenuKind::ClassicCom)
            })
            .count() as i32;
        ui.set_dead_count(dead_count);

        let (snap_count, has_undoable) = self.snapshot_stats();
        ui.set_snapshot_count(snap_count);
        ui.set_has_undoable_snapshot(has_undoable);

        self.sync_hub_ui(ui);
    }

    fn sync_hub_ui(&self, ui: &AppWindow) {
        let installed_ids = installed_template_ids(&self.report);
        ui.set_count_installed_templates(installed_ids.len() as i32);

        let tpl_items: Vec<TemplateItemData> = builtin_templates()
            .into_iter()
            .map(|t| {
                let st = template_install_state(&t, &self.report);
                let state_kind = match st {
                    TemplateInstallState::NotInstalled => 0,
                    TemplateInstallState::Partial => 1,
                    TemplateInstallState::Installed => 2,
                };
                let scopes_prefix = if self.zh {
                    "生效位置："
                } else {
                    "Scopes: "
                };
                TemplateItemData {
                    id: SharedString::from(t.id.as_str()),
                    title: SharedString::from(t.display_name(self.zh)),
                    description: SharedString::from(t.description(self.zh)),
                    category_label: SharedString::from(t.category.label(self.zh)),
                    scopes_label: SharedString::from(format!(
                        "{scopes_prefix}{}",
                        t.scopes_summary(self.zh)
                    )),
                    state_kind,
                    shift_only: t.shift_only_by_default,
                }
            })
            .collect();
        ui.set_template_items(ModelRc::new(VecModel::from(tpl_items)));

        let exported = export_preset(&self.report, env!("CARGO_PKG_VERSION"));
        let style_txt = if exported.win11_classic_menu == Some(true) {
            if self.zh {
                "经典右键菜单"
            } else {
                "Classic Menu"
            }
        } else if self.zh {
            "Win11 新版现代菜单"
        } else {
            "Win11 Modern Menu"
        };
        let export_summary = if self.zh {
            format!(
                "当前可导出：已禁用规则 {} 项 · 已装实用模板 {} 个 · 自定义菜单 {} 项 · Win11 风格：{}",
                exported.disabled_rules.len(),
                exported.installed_templates.len(),
                exported.custom_menus.len(),
                style_txt
            )
        } else {
            format!(
                "Ready to export: {} disabled rules · {} templates · {} custom items · Style: {}",
                exported.disabled_rules.len(),
                exported.installed_templates.len(),
                exported.custom_menus.len(),
                style_txt
            )
        };
        ui.set_preset_export_summary(SharedString::from(export_summary));

        if let Some((ref source_name, ref bundle)) = self.loaded_preset {
            let plan = preview_preset_import(bundle, &self.report);
            let total_changes = plan.total_changes();
            ui.set_preset_loaded(true);
            ui.set_preset_source_name(SharedString::from(source_name.as_str()));
            ui.set_preset_change_count(total_changes as i32);

            let preview_summary = if self.zh {
                format!(
                    "预计执行 {} 项变更（禁用 {} · 装模板 {} · 新增自定义 {}{}）｜ 已满足 {} · 本机缺失跳过 {} · 系统保护拦截 {}",
                    total_changes,
                    plan.to_disable.len(),
                    plan.to_install_templates.len(),
                    plan.to_create_custom.len(),
                    if plan.win11_style_change.is_some() {
                        " · 切换 Win11 风格"
                    } else {
                        ""
                    },
                    plan.already_satisfied.len(),
                    plan.skipped_missing.len(),
                    plan.blocked_critical.len()
                )
            } else {
                format!(
                    "{} planned changes ({} disable · {} templates · {} custom{}) | {} satisfied · {} missing · {} protected",
                    total_changes,
                    plan.to_disable.len(),
                    plan.to_install_templates.len(),
                    plan.to_create_custom.len(),
                    if plan.win11_style_change.is_some() {
                        " · Win11 style"
                    } else {
                        ""
                    },
                    plan.already_satisfied.len(),
                    plan.skipped_missing.len(),
                    plan.blocked_critical.len()
                )
            };
            ui.set_preset_preview_summary(SharedString::from(preview_summary));

            let mut rows = Vec::new();
            if let Some(classic) = plan.win11_style_change {
                rows.push(PresetPreviewRowData {
                    badge: SharedString::from(if self.zh { "风格切换" } else { "Style" }),
                    badge_kind: 0,
                    label: SharedString::from(if self.zh {
                        "Windows 11 右键菜单风格"
                    } else {
                        "Windows 11 Context Menu Style"
                    }),
                    detail: SharedString::from(if classic {
                        if self.zh {
                            "切换为经典完整右键菜单（需重启资源管理器）"
                        } else {
                            "Switch to Classic context menu (Explorer restart required)"
                        }
                    } else if self.zh {
                        "恢复为 Win11 默认新版现代菜单（需重启资源管理器）"
                    } else {
                        "Restore default Win11 Modern menu (Explorer restart required)"
                    }),
                });
            }
            for item in &plan.to_disable {
                rows.push(PresetPreviewRowData {
                    badge: SharedString::from(if self.zh { "待禁用" } else { "Disable" }),
                    badge_kind: 0,
                    label: SharedString::from(item.label.as_str()),
                    detail: SharedString::from(item.detail.as_str()),
                });
            }
            for tpl_id in &plan.to_install_templates {
                if let Some(tpl) = find_template(tpl_id) {
                    rows.push(PresetPreviewRowData {
                        badge: SharedString::from(if self.zh { "装模板" } else { "Template" }),
                        badge_kind: 0,
                        label: SharedString::from(tpl.display_name(self.zh)),
                        detail: SharedString::from(tpl.scopes_summary(self.zh)),
                    });
                }
            }
            for spec in &plan.to_create_custom {
                rows.push(PresetPreviewRowData {
                    badge: SharedString::from(if self.zh { "新增项" } else { "Create" }),
                    badge_kind: 0,
                    label: SharedString::from(spec.display_name.as_str()),
                    detail: SharedString::from(format!(
                        "{} · {}",
                        scope_label(spec.scope, self.zh),
                        spec.command
                    )),
                });
            }
            for item in &plan.blocked_critical {
                rows.push(PresetPreviewRowData {
                    badge: SharedString::from(if self.zh { "系统保护" } else { "Blocked" }),
                    badge_kind: 2,
                    label: SharedString::from(item.label.as_str()),
                    detail: SharedString::from(item.detail.as_str()),
                });
            }
            for item in &plan.skipped_missing {
                rows.push(PresetPreviewRowData {
                    badge: SharedString::from(if self.zh { "缺失跳过" } else { "Skipped" }),
                    badge_kind: 1,
                    label: SharedString::from(item.label.as_str()),
                    detail: SharedString::from(item.detail.as_str()),
                });
            }
            for item in &plan.already_satisfied {
                rows.push(PresetPreviewRowData {
                    badge: SharedString::from(if self.zh { "已一致" } else { "Matched" }),
                    badge_kind: 1,
                    label: SharedString::from(item.label.as_str()),
                    detail: SharedString::from(item.detail.as_str()),
                });
            }
            ui.set_preset_preview_rows(ModelRc::new(VecModel::from(rows)));
        } else {
            ui.set_preset_loaded(false);
            ui.set_preset_source_name(SharedString::default());
            ui.set_preset_preview_summary(SharedString::default());
            ui.set_preset_change_count(0);
            ui.set_preset_preview_rows(ModelRc::new(VecModel::<PresetPreviewRowData>::default()));
        }
    }

    fn sync_ui(&self, ui: &AppWindow) {
        self.sync_guard(ui);
        self.sync_meta_counts(ui);
        if ui.get_active_nav() >= 10 {
            self.sync_desk(ui);
            return;
        }

        let ui_items = self.build_current_items();
        ui.set_filtered_count(ui_items.len() as i32);

        if !self.selected_id.is_empty() {
            if let Some(found) = ui_items
                .iter()
                .find(|item| item.id == self.selected_id.as_str())
            {
                ui.set_selected_item(found.clone());
            } else if self.nav == NavCategory::History {
                if let Some(rec) = self
                    .snapshots_cache
                    .iter()
                    .find(|r| r.id == self.selected_id)
                {
                    ui.set_selected_item(self.to_history_item_data(rec));
                } else {
                    ui.set_drawer_open(false);
                }
            } else if let Some(entry) = self
                .report
                .entries
                .iter()
                .find(|e| e.id == self.selected_id)
            {
                ui.set_selected_item(self.to_item_data(entry));
            } else {
                ui.set_drawer_open(false);
            }
        }

        self.update_models_smoothly(ui_items);
    }

    fn show_toast(&self, ui: &AppWindow, msg: String, is_error: bool, show_restart: bool) {
        ui.set_toast_message(SharedString::from(msg));
        ui.set_toast_is_error(is_error);
        ui.set_toast_show_restart(show_restart);
        ui.set_toast_visible(true);
        let ui_weak = ui.as_weak();
        self.toast_timer.start(
            slint::TimerMode::SingleShot,
            std::time::Duration::from_secs(5),
            move || {
                if let Some(ui) = ui_weak.upgrade() {
                    ui.set_toast_visible(false);
                }
            },
        );
    }

    fn save_config(&self) {
        let _ = self.config.save(&self.data_dir);
    }

    fn apply_mcp_server_state(
        &mut self,
        notices: Arc<Mutex<VecDeque<McpMutationNotice>>>,
        ui_weak: slint::Weak<AppWindow>,
    ) {
        if self.mcp_paused || !self.config.mcp_enabled {
            if let Some(mut srv) = self.mcp_server.take() {
                self.retired.extend(srv.retire());
            }
            self.mcp_error.clear();
            return;
        }
        let target_port = self.config.mcp_port;
        let target_token = self.config.mcp_auth_token.clone();
        if let Some(ref srv) = self.mcp_server {
            if srv.port() == target_port && target_token.len() == 64 {
                srv.rotate(target_token);
                self.mcp_error.clear();
                return;
            }
        }
        if let Some(mut old) = self.mcp_server.take() {
            self.retired.extend(old.retire());
        }
        match McpHttpServer::start(
            target_port,
            target_token,
            self.access,
            self.backups_dir.clone(),
            self.scripts_dir.clone(),
            Arc::clone(&self.mutation_lock),
            move |notice| {
                if let Ok(mut q) = notices.lock() {
                    q.push_back(notice);
                }
                let _ = ui_weak.upgrade_in_event_loop(|ui| {
                    ui.invoke_mcp_mutation_ready();
                });
            },
        ) {
            Ok(srv) => {
                self.mcp_server = Some(srv);
                self.mcp_error.clear();
            }
            Err(err) => {
                self.mcp_error = err;
            }
        }
    }
}

type GuiEngine<'a> = MutationEngine<'a, WinRegistryStore, FileSnapshotStore>;
type ApplyChange =
    Box<dyn FnOnce(&mut GuiEngine<'_>) -> Result<MutationOutcome, frcm_core::MutationError> + Send>;
enum ChangeKind {
    Editor,
    Delete,
    Other,
}
fn fresh_report() -> ScanReport {
    ContextMenuScanner::new(&WinRegistryView::new(), &WinSystemEnv::new()).scan_all()
}
fn stale() -> frcm_core::MutationError {
    frcm_core::MutationError::UnsupportedAction {
        reason: "目标已改变，请重新扫描 / Target changed, please refresh".into(),
    }
}
enum WorkerJob {
    Shutdown,
    Guard(String, String, bool),
    Change(ChangeKind, ApplyChange),
    Refresh(u64),
    ToggleEntry {
        revision: String,
        entry: Box<MenuEntry>,
        target_enable: bool,
    },
    RollbackSnapshot {
        confirmed: bool,
        snapshot_id: String,
    },
}

enum WorkerResult {
    Guard(String, Result<guard_ui::Notice, String>),
    Changed(ChangeKind, Result<MutationOutcome, String>),
    Refreshed(u64, ScanReport, Vec<SnapshotRecord>, guard_ui::Info),
    ToggleDone {
        display_name: String,
        result: Result<MutationOutcome, String>,
        snapshots: Option<Vec<SnapshotRecord>>,
        fallback_report: Option<ScanReport>,
    },
    RollbackDone {
        result: Result<SnapshotRecord, String>,
        snapshots: Vec<SnapshotRecord>,
        report: ScanReport,
    },
}

/// Spawns a single FIFO background worker thread so registry writes, snapshot I/O,
/// `SHChangeNotify`, and rescans never block Slint's UI render/animation frames.
/// Returns both the sender and `JoinHandle` so shutdown drains in-flight mutations cleanly.
fn spawn_mutation_worker(
    backups_dir: PathBuf,
    scripts_dir: PathBuf,
    mutation_lock: Arc<Mutex<()>>,
    results: Arc<Mutex<VecDeque<WorkerResult>>>,
    ui_weak: slint::Weak<AppWindow>,
) -> (mpsc::Sender<WorkerJob>, std::thread::JoinHandle<()>) {
    let (tx, rx) = mpsc::channel::<WorkerJob>();
    let handle = std::thread::spawn(move || {
        while let Ok(job) = rx.recv() {
            let outcome = match job {
                WorkerJob::Shutdown => {
                    if let Ok(_lock) = mutation_lock.lock() {
                        let _ = guard_ui::execute(&backups_dir, "closing", "", true);
                    }
                    break;
                }
                WorkerJob::Guard(cmd, arg, zh) => {
                    let result = match mutation_lock.lock() {
                        Ok(_lock) => guard_ui::execute(&backups_dir, &cmd, &arg, zh),
                        Err(_) => Err("Worker lock poisoned".into()),
                    };
                    WorkerResult::Guard(cmd, result)
                }
                WorkerJob::Change(kind, apply) => {
                    let res = {
                        let _guard = mutation_lock.lock().expect("mutation lock poisoned");
                        let mut store = WinRegistryStore::new();
                        let mut snaps = frcm_win_backend::login::store(backups_dir.clone());
                        let mut sendto = WinSendToStore::new();
                        let mut engine = MutationEngine::new(&mut store, &mut snaps)
                            .with_sendto(&mut sendto)
                            .with_scripts_dir(scripts_dir.clone());
                        apply(&mut engine).map_err(|e| e.to_string())
                    };
                    if res.is_ok() {
                        notify_shell_assoc_changed();
                    }
                    WorkerResult::Changed(kind, res)
                }
                WorkerJob::Refresh(generation) => {
                    let _guard = mutation_lock.lock().unwrap_or_else(|p| p.into_inner());
                    let report =
                        ContextMenuScanner::new(&WinRegistryView::new(), &WinSystemEnv::new())
                            .scan_all();
                    let list = frcm_win_backend::login::store(backups_dir.clone())
                        .list()
                        .unwrap_or_default();
                    let info = guard_ui::info(&backups_dir, &report);
                    WorkerResult::Refreshed(generation, report, list, info)
                }
                WorkerJob::ToggleEntry {
                    revision,
                    entry,
                    target_enable,
                } => {
                    let res = {
                        let _guard = mutation_lock.lock().unwrap_or_else(|p| p.into_inner());
                        let mut store = WinRegistryStore::new();
                        let mut snaps = frcm_win_backend::login::store(backups_dir.clone());
                        let mut sendto = WinSendToStore::new();
                        let report = fresh_report();
                        let fresh = snaps.guard_book().and_then(|b| {
                            frcm_core::management::revision(&(
                                frcm_core::management::peers(&report, &entry),
                                b.rules,
                            ))
                        });
                        let mut engine = MutationEngine::new(&mut store, &mut snaps)
                            .with_sendto(&mut sendto)
                            .with_scripts_dir(scripts_dir.clone());
                        match report.entries.into_iter().find(|now| {
                            now.id == entry.id && fresh.as_ref().is_ok_and(|v| v == &revision)
                        }) {
                            Some(current) if target_enable => engine.enable_entry(&current),
                            Some(current) => engine.disable_entry(&current),
                            None => Err(stale()),
                        }
                    };
                    match res {
                        Ok(out) => {
                            notify_shell_assoc_changed();
                            let list = frcm_win_backend::login::store(backups_dir.clone())
                                .list()
                                .unwrap_or_default();
                            WorkerResult::ToggleDone {
                                display_name: entry.display_name,
                                result: Ok(out),
                                snapshots: Some(list),
                                fallback_report: None,
                            }
                        }
                        Err(err) => {
                            let reg = WinRegistryView::new();
                            let env = WinSystemEnv::new();
                            let report = ContextMenuScanner::new(&reg, &env).scan_all();
                            WorkerResult::ToggleDone {
                                display_name: entry.display_name,
                                result: Err(err.to_string()),
                                snapshots: None,
                                fallback_report: Some(report),
                            }
                        }
                    }
                }
                WorkerJob::RollbackSnapshot {
                    snapshot_id,
                    confirmed,
                } => {
                    let res = {
                        let _guard = mutation_lock.lock().unwrap_or_else(|p| p.into_inner());
                        let mut store = WinRegistryStore::new();
                        let mut snaps = frcm_win_backend::login::store(backups_dir.clone());
                        let mut sendto = WinSendToStore::new();
                        let allow_legacy = matches!(
                            frcm_win_backend::login::status(&backups_dir),
                            Ok(frcm_win_backend::login::LoginState::Off
                                | frcm_win_backend::login::LoginState::Legacy)
                        );
                        let snaps_check = snaps
                            .guard_book()
                            .and_then(|b| snaps.load(&snapshot_id).map(|r| r.quick_undo(&b)))
                            .unwrap_or(false);
                        let mut engine = MutationEngine::new(&mut store, &mut snaps)
                            .with_sendto(&mut sendto)
                            .with_scripts_dir(scripts_dir.clone());
                        let safe = confirmed || snaps_check;
                        if !safe {
                            Err(frcm_core::MutationError::UnsupportedAction {
                                reason: "请重新确认保护状态 / Confirm guard changes".into(),
                            })
                        } else if allow_legacy {
                            engine.rollback_from_gui(&snapshot_id)
                        } else {
                            engine.rollback_snapshot(&snapshot_id)
                        }
                        .map_err(|e| e.to_string())
                    };
                    if res.is_ok() {
                        notify_shell_assoc_changed();
                    }
                    let reg = WinRegistryView::new();
                    let env = WinSystemEnv::new();
                    let report = ContextMenuScanner::new(&reg, &env).scan_all();
                    let list = frcm_win_backend::login::store(backups_dir.clone())
                        .list()
                        .unwrap_or_default();
                    WorkerResult::RollbackDone {
                        result: res,
                        snapshots: list,
                        report,
                    }
                }
            };

            if let Ok(mut queue) = results.lock() {
                queue.push_back(outcome);
            }
            let _ = ui_weak.upgrade_in_event_loop(|ui| {
                ui.invoke_worker_result_ready();
            });
        }
    });
    (tx, handle)
}

/// Runs the isolated child-process COM title & icon prober without initializing Slint UI.
fn run_internal_title_probe_worker() {
    let mut input = String::new();
    if std::io::stdin().read_to_string(&mut input).is_err() {
        return;
    }
    let Ok(targets) = serde_json::from_str::<Vec<ComTitleProbeTarget>>(&input) else {
        return;
    };
    let probed = probe_com_metadata_in_current_process(&targets);
    if let Ok(json) = serde_json::to_string(&probed) {
        let _ = std::io::stdout().write_all(json.as_bytes());
    }
}

/// Spawns a short-lived isolated child process (`current_exe --internal-probe-titles`) on a
/// background thread so COM DLL bugs can never crash or freeze the main GUI.
fn spawn_async_title_probe(
    targets: Vec<ComTitleProbeTarget>,
    slot: Arc<Mutex<Option<BTreeMap<String, ComProbeResult>>>>,
    ui_weak: slint::Weak<AppWindow>,
) {
    if targets.is_empty() || is_process_elevated() {
        return;
    }
    let Ok(exe_path) = std::env::current_exe() else {
        return;
    };
    let Ok(payload) = serde_json::to_string(&targets) else {
        return;
    };

    std::thread::spawn(move || {
        let mut cmd = Command::new(exe_path);
        cmd.arg(PROBE_ARG)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            cmd.creation_flags(CREATE_NO_WINDOW);
        }

        let Ok(mut child) = cmd.spawn() else {
            return;
        };
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(6);
        if let Some(mut stdin) = child.stdin.take() {
            std::thread::spawn(move || {
                let _ = stdin.write_all(payload.as_bytes());
            });
        }
        // Drain stdout on a helper thread so we can enforce a hard 6s timeout on misbehaving COM DLLs
        let stdout_pipe = child.stdout.take();
        let reader_handle = std::thread::spawn(move || {
            let mut out_bytes = Vec::new();
            if let Some(pipe) = stdout_pipe {
                let _ = pipe.take(2 * 1024 * 1024).read_to_end(&mut out_bytes);
            }
            out_bytes
        });

        let exited_ok = loop {
            match child.try_wait() {
                Ok(Some(status)) => break status.success(),
                Ok(None) => {
                    if std::time::Instant::now() >= deadline {
                        if child.kill().is_ok() {
                            let _ = child.wait();
                        }
                        break false;
                    }
                    std::thread::sleep(std::time::Duration::from_millis(40));
                }
                Err(_) => {
                    if child.kill().is_ok() {
                        let _ = child.wait();
                    }
                    break false;
                }
            }
        };
        while !reader_handle.is_finished() {
            if std::time::Instant::now() >= deadline {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        let stdout_bytes = reader_handle.join().unwrap_or_default();
        if !exited_ok {
            return;
        }
        let Ok(probed) = serde_json::from_slice::<BTreeMap<String, ComProbeResult>>(&stdout_bytes)
        else {
            return;
        };
        if probed.is_empty() {
            return;
        }

        if let Ok(mut guard) = slot.lock() {
            *guard = Some(probed);
        }
        let _ = ui_weak.upgrade_in_event_loop(|ui| {
            ui.invoke_probed_titles_ready();
        });
    });
}

/// Extracts authentic Win32 & MSIX application icons on a background thread so
/// the first frame renders instantaneously with zero startup lag.
fn spawn_async_icon_extraction(
    entries: Vec<MenuEntry>,
    probed_icons: BTreeMap<String, String>,
    slot: Arc<Mutex<Vec<BTreeMap<String, IconPayload>>>>,
    ui_weak: slint::Weak<AppWindow>,
) {
    if entries.is_empty() {
        return;
    }
    std::thread::spawn(move || {
        let extracted = extract_icons_for_entries(&entries, &probed_icons);
        if extracted.is_empty() {
            return;
        }
        if let Ok(mut guard) = slot.lock() {
            guard.push(extracted);
        }
        let _ = ui_weak.upgrade_in_event_loop(|ui| {
            ui.invoke_icons_ready();
        });
    });
}

fn payload_to_slint_image(payload: IconPayload) -> Option<Image> {
    match payload {
        IconPayload::ImagePath(path) => Image::load_from_path(&path).ok(),
        IconPayload::Rgba {
            width,
            height,
            rgba,
        } => {
            if rgba.len() == (width as usize) * (height as usize) * 4 {
                let buf = SharedPixelBuffer::<Rgba8Pixel>::clone_from_slice(&rgba, width, height);
                Some(Image::from_rgba8(buf))
            } else {
                None
            }
        }
    }
}

// Work areas and window positions are physical pixels. Slint's layout
// constraints are logical pixels and must follow the window's scale.
fn sync_work_area(ui: &AppWindow) -> Option<frcm_win_backend::work_area::WorkArea> {
    let window = ui.window();
    let pos = window.position();
    let area = frcm_win_backend::work_area::at(pos.x, pos.y)?;
    let scale = window.scale_factor();
    if !scale.is_finite() || scale <= 0.0 {
        return None;
    }
    ui.set_work_width(area.width as f32 / scale);
    ui.set_work_height(area.height as f32 / scale);
    Some(area)
}

fn fit_initial_window(ui: &AppWindow) {
    let window = ui.window();
    if window.is_maximized() || window.is_minimized() {
        return;
    }
    let Some(area) = sync_work_area(ui) else {
        return;
    };
    let pos = window.position();
    let size = window.size();
    if size.width == 0 || size.height == 0 {
        return;
    }
    let fit = area.fit(pos.x, pos.y, size.width, size.height);
    if (fit.width, fit.height) != (size.width, size.height) {
        window.set_size(slint::PhysicalSize::new(fit.width, fit.height));
    }
    if (fit.left, fit.top) != (pos.x, pos.y) {
        window.set_position(slint::PhysicalPosition::new(fit.left, fit.top));
    }
}

fn main() {
    if std::env::args().any(|a| a == PROBE_ARG) {
        run_internal_title_probe_worker();
        return;
    }

    use frcm_win_backend::login::update;
    let update::Startup {
        lease: _lease,
        handoff,
        portable,
        update_dir,
    } = match update::begin(detect_windows_prefers_chinese()) {
        Ok(Some(start)) => start,
        Ok(None) => return,
        Err(e) => {
            if update::interactive() {
                update::report_error(&e)
            }
            return;
        }
    };
    let profile = match frcm_win_backend::login::startup_profile() {
        Ok(dir) => dir,
        Err(e) => {
            eprintln!("Sign-in guard: {e}");
            return;
        }
    };
    let mut controller = Controller::new(profile, update_dir, portable);
    // Select before creating any Slint window. The software backend uses a
    // different anti-aliased glyph rasterizer; preserve all layout metrics.
    if std::env::var_os("SLINT_BACKEND").is_none() && !controller.config.gpu_rendering {
        if let Err(e) = slint::BackendSelector::new()
            .backend_name("winit".into())
            .renderer_name("software".into())
            .select()
        {
            eprintln!("Software renderer unavailable: {e}");
        }
    }
    let ui = AppWindow::new().expect("Failed to initialize Slint UI window");
    sync_work_area(&ui);
    middle_scroll::bind(&ui);
    ui.global::<Theme>()
        .set_reduced_motion(detect_windows_reduced_motion());
    ui.set_is_admin(is_process_elevated());
    ui.set_app_version(SharedString::from(format!(
        "v{}",
        env!("CARGO_PKG_VERSION")
    )));
    ui.set_github_repo_url(SharedString::from(GITHUB_REPO_URL));

    if let Some(update) = handoff {
        // No guard writes, worker jobs or network endpoint before the parent
        // has accepted a working window and (when requested) tray icon.
        if ((controller.config.guard_tray || update.has_sign_in())
            && controller.start_tray(&ui).is_err())
            || ui.show().is_err()
            || update.ready().is_err()
        {
            return;
        }
        // Keep the existing preferences untouched and leave MCP paused for this session.
    }

    let mcp_notices: Arc<Mutex<VecDeque<McpMutationNotice>>> =
        Arc::new(Mutex::new(VecDeque::new()));

    let ctrl = Rc::new(RefCell::new(controller));
    {
        let mut c = ctrl.borrow_mut();
        // Auto-start local HTTP MCP server if previously enabled by user
        if c.config.mcp_enabled && !c.mcp_paused {
            c.apply_mcp_server_state(Arc::clone(&mcp_notices), ui.as_weak());
        }
        // Bind persistent models ONCE so future updates animate smoothly in place
        ui.set_flat_items(ModelRc::from(c.flat_model.clone()));
        ui.set_grid_rows(ModelRc::from(c.grid_model.clone()));
        c.sync_ui(&ui);
    }

    let icon_slot: Arc<Mutex<Vec<BTreeMap<String, IconPayload>>>> =
        Arc::new(Mutex::new(Vec::new()));
    {
        let ctrl = Rc::clone(&ctrl);
        let slot = Arc::clone(&icon_slot);
        let ui_weak = ui.as_weak();
        ui.on_icons_ready(move || {
            let batches: Vec<BTreeMap<String, IconPayload>> = slot
                .lock()
                .map(|mut v| std::mem::take(&mut *v))
                .unwrap_or_default();
            if batches.is_empty() {
                return;
            }
            let mut c = ctrl.borrow_mut();
            let mut added = false;
            for batch in batches {
                for (id, payload) in batch {
                    if let Some(img) = payload_to_slint_image(payload) {
                        c.entry_icons.insert(id, img);
                        added = true;
                    }
                }
            }
            if added {
                if let Some(ui) = ui_weak.upgrade() {
                    c.sync_ui(&ui);
                }
            }
        });
    }

    let probed_slot: Arc<Mutex<Option<BTreeMap<String, ComProbeResult>>>> =
        Arc::new(Mutex::new(None));
    {
        let ctrl = Rc::clone(&ctrl);
        let slot = Arc::clone(&probed_slot);
        let icon_slot = Arc::clone(&icon_slot);
        let ui_weak = ui.as_weak();
        ui.on_probed_titles_ready(move || {
            let probed = slot.lock().ok().and_then(|mut g| g.take());
            if let Some(map) = probed {
                let mut new_icon_entries = Vec::new();
                let probed_icons_snapshot = {
                    let mut c = ctrl.borrow_mut();
                    let mut got_new_icons = false;
                    for (clsid, meta) in map {
                        if let Some(title) = meta.title {
                            c.probed_titles.insert(clsid.clone(), title);
                        }
                        if let Some(icon) = meta.icon {
                            c.probed_icons.insert(clsid, icon);
                            got_new_icons = true;
                        }
                    }
                    if got_new_icons {
                        new_icon_entries = c
                            .report
                            .entries
                            .iter()
                            .filter(|e| {
                                e.clsid
                                    .as_deref()
                                    .is_some_and(|cl| c.probed_icons.contains_key(cl))
                            })
                            .cloned()
                            .collect();
                    }
                    if let Some(ui) = ui_weak.upgrade() {
                        c.sync_ui(&ui);
                    }
                    c.probed_icons.clone()
                };
                if !new_icon_entries.is_empty() {
                    spawn_async_icon_extraction(
                        new_icon_entries,
                        probed_icons_snapshot,
                        Arc::clone(&icon_slot),
                        ui_weak.clone(),
                    );
                }
            }
        });
    }

    // Background FIFO worker for zero-jank optimistic toggle & rollback animations
    let worker_results: Arc<Mutex<VecDeque<WorkerResult>>> = Arc::new(Mutex::new(VecDeque::new()));
    let (worker_tx, worker_handle) = spawn_mutation_worker(
        ctrl.borrow().backups_dir.clone(),
        ctrl.borrow().scripts_dir.clone(),
        Arc::clone(&ctrl.borrow().mutation_lock),
        Arc::clone(&worker_results),
        ui.as_weak(),
    );
    {
        let ctrl = Rc::clone(&ctrl);
        let results = Arc::clone(&worker_results);
        let icons = Arc::clone(&icon_slot);
        let titles = Arc::clone(&probed_slot);
        let ui_weak = ui.as_weak();
        ui.on_worker_result_ready(move || {
            let drained: Vec<WorkerResult> = results
                .lock()
                .map(|mut q| q.drain(..).collect())
                .unwrap_or_default();
            if drained.is_empty() {
                return;
            }
            let Some(ui) = ui_weak.upgrade() else {
                return;
            };
            let mut c = ctrl.borrow_mut();
            for item in drained {
                match item {
                    WorkerResult::Changed(kind, res) => {
                        c.pending = false;
                        c.rescan();
                        match res {
                            Ok(out) => {
                                match kind {
                                    ChangeKind::Editor => {
                                        ui.set_editor_open(false);
                                        ui.set_editor_error(SharedString::default());
                                    }
                                    ChangeKind::Delete => {
                                        c.selected_id.clear();
                                        ui.set_drawer_open(false);
                                    }
                                    ChangeKind::Other => {}
                                }
                                let msg = if c.zh {
                                    format!("已备份并{}（快照 {}）", out.action, out.snapshot_id)
                                } else {
                                    format!(
                                        "Updated {} item(s) · Snapshot {}",
                                        out.affected_count, out.snapshot_id
                                    )
                                };
                                c.show_toast(&ui, msg, false, out.requires_explorer_restart);
                            }
                            Err(err) => {
                                if matches!(kind, ChangeKind::Editor) {
                                    ui.set_editor_error(err.clone().into());
                                }
                                c.show_toast(&ui, err, true, false);
                            }
                        }
                    }
                    WorkerResult::Guard(cmd, res) => c.guard_result(&ui, cmd, res),
                    WorkerResult::Refreshed(generation, report, list, info) => {
                        if generation != c.generation {
                            continue;
                        }
                        ui.set_cleanup_armed(false);
                        c.desk.armed.clear();
                        if c.report.entries != report.entries || info.rules_changed(&c.guard.book) {
                            c.desk.unselect();
                        }
                        c.guard_info(&ui, info);
                        c.report = report;
                        c.snapshots_cache = list;
                        c.sync_ui(&ui);
                        spawn_async_icon_extraction(
                            c.report.entries.clone(),
                            c.probed_icons.clone(),
                            Arc::clone(&icons),
                            ui_weak.clone(),
                        );
                        spawn_async_title_probe(
                            collect_probe_targets(&c.report.entries),
                            Arc::clone(&titles),
                            ui_weak.clone(),
                        );
                    }
                    WorkerResult::ToggleDone {
                        display_name,
                        result,
                        snapshots,
                        fallback_report,
                    } => match result {
                        Ok(out) => {
                            if let Some(list) = snapshots {
                                c.snapshots_cache = list;
                            }
                            c.rescan();
                            c.sync_meta_counts(&ui);
                            if c.nav == NavCategory::History {
                                c.sync_ui(&ui);
                            }
                            let msg = if c.zh {
                                format!("已自动备份并{}（快照 {}）", out.action, out.snapshot_id)
                            } else {
                                format!(
                                    "Saved snapshot {} — updated {}",
                                    out.snapshot_id, display_name
                                )
                            };
                            c.show_toast(&ui, msg, false, out.requires_explorer_restart);
                        }
                        Err(err) => {
                            if let Some(report) = fallback_report {
                                ui.set_cleanup_armed(false);
                                c.desk.unselect();
                                c.report = report;
                            }
                            c.sync_ui(&ui);
                            c.show_toast(&ui, err, true, false);
                        }
                    },
                    WorkerResult::RollbackDone {
                        result,
                        snapshots,
                        report,
                    } => {
                        ui.set_cleanup_armed(false);
                        c.desk.unselect();
                        c.report = report;
                        c.snapshots_cache = snapshots;
                        match result {
                            Ok(rec) => {
                                c.rescan();
                                c.sync_meta_counts(&ui);
                                if c.nav == NavCategory::History {
                                    let updated = c.to_history_item_data(&rec);
                                    c.patch_single_item_in_place(&ui, &updated);
                                } else {
                                    c.sync_ui(&ui);
                                }
                                let msg = if c.zh {
                                    format!("已回滚记录：{}（{}）", rec.action, rec.id)
                                } else {
                                    format!("Rolled back snapshot {}", rec.id)
                                };
                                c.show_toast(&ui, msg, false, true);
                            }
                            Err(err) => {
                                c.sync_ui(&ui);
                                c.show_toast(&ui, err, true, false);
                            }
                        }
                    }
                }
            }
        });
    }

    ctrl.borrow_mut().refresh_tx = Some(worker_tx.clone());
    let _inbox_timer = manage::bind(&ctrl, &ui);
    let start_hidden = guard_ui::bind(&ctrl, &ui);
    ctrl.borrow_mut().rescan();

    // Navigation & Filter & Search & Density & Sort
    {
        let ctrl = Rc::clone(&ctrl);
        let ui_weak = ui.as_weak();
        ui.on_nav_changed(move |idx| {
            let mut c = ctrl.borrow_mut();
            c.desk_reset();
            c.nav = NavCategory::from_index(idx);
            if c.nav == NavCategory::History {
                c.rescan();
            }
            if let Some(ui) = ui_weak.upgrade() {
                ui.set_drawer_open(false);
                c.selected_id.clear();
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
            c.desk.unselect();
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
            c.grid_cols = cols.clamp(1, 3) as usize;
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
                if c.nav == NavCategory::History {
                    if let Some(rec) = c
                        .snapshots_cache
                        .iter()
                        .find(|r| r.id == c.selected_id)
                        .cloned()
                    {
                        ui.set_selected_id(id);
                        ui.set_selected_item(c.to_history_item_data(&rec));
                        ui.set_delete_armed(false);
                        ui.set_drawer_open(true);
                    }
                } else if let Some(entry) = c
                    .report
                    .entries
                    .iter()
                    .find(|e| e.id == c.selected_id)
                    .cloned()
                {
                    ui.set_selected_id(id);
                    ui.set_selected_item(c.to_item_data(&entry));
                    ui.set_delete_armed(false);
                    ui.set_drawer_open(true);
                }
            }
        });
    }

    // Toggle Enable / Disable (or Rollback in History view) — 0ms optimistic UI + async worker
    {
        let ctrl = Rc::clone(&ctrl);
        let worker_tx = worker_tx.clone();
        let ui_weak = ui.as_weak();
        ui.on_item_toggled(move |id| {
            let mut c = ctrl.borrow_mut();
            let Some(ui) = ui_weak.upgrade() else {
                return;
            };

            if c.nav == NavCategory::History {
                let Some(confirmed) = c.confirm_restore(&ui, id.as_str()) else {
                    return;
                };
                if let Some(rec) = c
                    .snapshots_cache
                    .iter_mut()
                    .find(|r| r.id == id.as_str() && !r.rolled_back && r.expected.is_some())
                {
                    rec.rolled_back = true;
                    let rec_clone = rec.clone();
                    let updated = c.to_history_item_data(&rec_clone);
                    c.patch_single_item_in_place(&ui, &updated);
                    let _ = worker_tx.send(WorkerJob::RollbackSnapshot {
                        confirmed,
                        snapshot_id: id.to_string(),
                    });
                }
                return;
            }

            let Some(mut entry) = c
                .report
                .entries
                .iter()
                .find(|e| e.id == id.as_str())
                .cloned()
            else {
                return;
            };
            if !entry.can_toggle() {
                return;
            }

            let peers = frcm_core::management::peers(&c.report, &entry);
            if peers
                .iter()
                .any(|e| e.protection == ProtectionLevel::SystemCritical)
            {
                c.show_toast(
                    &ui,
                    "共用开关含系统关键项 / Protected switch".into(),
                    true,
                    false,
                );
                return;
            }
            let affected = peers.len();
            let disarm =
                !entry.status.is_enabled() && c.guard.book.rules.iter().any(|r| r.covers(&entry));
            let Ok(rev) = frcm_core::management::revision(&(&peers, &c.guard.book.rules)) else {
                return;
            };
            if (affected > 1 || disarm)
                && !c
                    .toggle_confirm
                    .take()
                    .is_some_and(|(k, t)| k == rev && t.elapsed().as_secs() < 10)
            {
                c.toggle_confirm = Some((rev, std::time::Instant::now()));
                let msg = if c.zh {
                    format!(
                        "影响 {affected} 个入口{}。10 秒内再次点击确认",
                        if disarm { "，并解除保护" } else { "" }
                    )
                } else {
                    format!(
                        "Affects {affected} entries{}. Click again within 10 s.",
                        if disarm {
                            " and removes protection"
                        } else {
                            ""
                        }
                    )
                };
                c.show_toast(&ui, msg, true, false);
                c.sync_ui(&ui);
                return;
            }
            // Store authentic friendly name inside the snapshot record
            entry.display_name = effective_display_name(&entry, &c.probed_titles, c.zh);
            let target_enable = !entry.status.is_enabled();
            let optimistic_status = if target_enable {
                ItemStatus::Enabled
            } else {
                match entry.kind {
                    MenuKind::ClassicShell => ItemStatus::DisabledByLegacyFlag,
                    MenuKind::ClassicCom | MenuKind::Win11ModernCom => {
                        ItemStatus::DisabledByBlockedClsid
                    }
                    MenuKind::ShellNew | MenuKind::SendTo => ItemStatus::DisabledHidden,
                }
            };

            // Apply optimistic state immediately (<0.2ms) so ToggleSwitch glides at full 60/120fps
            let shared_clsid =
                if matches!(entry.kind, MenuKind::ClassicCom | MenuKind::Win11ModernCom) {
                    entry.clsid.clone()
                } else {
                    None
                };

            let mut patched_entries: Vec<MenuEntry> = Vec::new();
            for item in &mut c.report.entries {
                let matched = item.id == entry.id
                    || shared_clsid.as_deref().is_some_and(|clsid| {
                        item.clsid.as_deref() == Some(clsid)
                            && matches!(item.kind, MenuKind::ClassicCom | MenuKind::Win11ModernCom)
                    });
                if matched && item.protection != ProtectionLevel::SystemCritical {
                    item.status = optimistic_status;
                    if item.kind == MenuKind::ShellNew {
                        const SUFFIX: &str = ".frcm_disabled";
                        let lower = item.registry_path.to_ascii_lowercase();
                        if target_enable && lower.ends_with(SUFFIX) {
                            let new_len = item.registry_path.len() - SUFFIX.len();
                            item.registry_path.truncate(new_len);
                        } else if !target_enable && !lower.ends_with(SUFFIX) {
                            item.registry_path.push_str(SUFFIX);
                        }
                    }
                    patched_entries.push(item.clone());
                }
            }
            for pe in &patched_entries {
                let updated = c.to_item_data(pe);
                c.patch_single_item_in_place(&ui, &updated);
            }

            let _ = worker_tx.send(WorkerJob::ToggleEntry {
                entry: Box::new(entry),
                revision: rev,
                target_enable,
            });
        });
    }

    // Rollback specific snapshot from History detail drawer (also async & non-blocking)
    {
        let ctrl = Rc::clone(&ctrl);
        let worker_tx = worker_tx.clone();
        let ui_weak = ui.as_weak();
        ui.on_rollback_snapshot_clicked(move |id| {
            let mut c = ctrl.borrow_mut();
            let Some(ui) = ui_weak.upgrade() else {
                return;
            };
            let Some(confirmed) = c.confirm_restore(&ui, id.as_str()) else {
                return;
            };
            if let Some(rec) = c
                .snapshots_cache
                .iter_mut()
                .find(|r| r.id == id.as_str() && !r.rolled_back && r.expected.is_some())
            {
                rec.rolled_back = true;
                let rec_clone = rec.clone();
                let updated = c.to_history_item_data(&rec_clone);
                c.patch_single_item_in_place(&ui, &updated);
                let _ = worker_tx.send(WorkerJob::RollbackSnapshot {
                    confirmed,
                    snapshot_id: id.to_string(),
                });
            }
        });
    }

    // Delete single entry (after 2-step confirmation)
    {
        let ctrl = Rc::clone(&ctrl);
        let ui_weak = ui.as_weak();
        ui.on_item_deleted(move |id| {
            let mut c = ctrl.borrow_mut();
            let Some(ui) = ui_weak.upgrade() else { return };
            let Some(entry) = c
                .report
                .entries
                .iter()
                .find(|e| e.id == id.as_str())
                .cloned()
            else {
                return;
            };
            c.submit(&ui, ChangeKind::Delete, move |engine| {
                if !fresh_report().entries.contains(&entry) {
                    return Err(stale());
                }
                engine.delete_entry(&entry)
            });
        });
    }

    // Batch Clean Dead Entries
    {
        let ctrl = Rc::clone(&ctrl);
        let ui_weak = ui.as_weak();
        ui.on_clean_dead_clicked(move || {
            let mut c = ctrl.borrow_mut();
            let Some(ui) = ui_weak.upgrade() else { return };
            let entries = c.report.entries.clone();
            c.submit(&ui, ChangeKind::Other, move |engine| {
                let verified: Vec<_> = fresh_report()
                    .entries
                    .into_iter()
                    .filter(|e| entries.contains(e))
                    .collect();
                engine.clean_dead_entries(&verified)
            });
        });
    }

    // Win11 Classic / Modern Style Switch
    {
        let ctrl = Rc::clone(&ctrl);
        let ui_weak = ui.as_weak();
        ui.on_toggle_win11_style(move || {
            let mut c = ctrl.borrow_mut();
            let target_classic = !c.report.summary.win11_classic_menu_enabled;
            let Some(ui) = ui_weak.upgrade() else { return };
            c.submit(&ui, ChangeKind::Other, move |engine| {
                engine.set_win11_classic_menu(target_classic)
            });
        });
    }

    // Undo Latest Snapshot
    {
        let ctrl = Rc::clone(&ctrl);
        let ui_weak = ui.as_weak();
        ui.on_undo_latest_clicked(move || {
            let c = ctrl.borrow();
            if let Some(rec) = c
                .snapshots_cache
                .iter()
                .find(|r| r.quick_undo(&c.guard.book))
            {
                if let Some(tx) = &c.refresh_tx {
                    let _ = tx.send(WorkerJob::RollbackSnapshot {
                        snapshot_id: rec.id.clone(),
                        confirmed: false,
                    });
                }
            } else if let Some(ui) = ui_weak.upgrade() {
                c.show_toast(
                    &ui,
                    "没有可撤销的记录 / Nothing to undo".into(),
                    false,
                    false,
                );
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

    {
        let ctrl = Rc::clone(&ctrl);
        ui.on_rescan_clicked(move || ctrl.borrow_mut().rescan());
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
                            "已请求重启，请核对菜单".to_string()
                        } else {
                            "Restart requested. Verify the menu.".to_string()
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
                            "已打开注册表编辑器，请复制路径手动定位".to_string()
                        } else {
                            "Opened Registry Editor. Copy the path to navigate.".to_string()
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

    // Theme, Language, Data Dir, MCP & About callbacks in Settings Panel
    {
        let ctrl = Rc::clone(&ctrl);
        let weak = ui.as_weak();
        ui.on_gpu_rendering_changed(move |gpu| {
            let Some(ui) = weak.upgrade() else { return };
            let mut c = ctrl.borrow_mut();
            if c.config.gpu_rendering == gpu {
                return;
            }
            let mut updated = c.config.clone();
            updated.gpu_rendering = gpu;
            if let Err(e) = updated.save(&c.data_dir) {
                c.show_toast(&ui, e.to_string(), true, false);
                return;
            }
            c.config = updated;
            ui.set_gpu_rendering(gpu);
            let msg = if c.zh {
                "完全退出程序并重新打开后生效"
            } else {
                "Exit the app completely and reopen it to apply"
            };
            c.show_toast(&ui, msg.into(), false, false);
        });
    }
    {
        let ctrl = Rc::clone(&ctrl);
        let ui_weak = ui.as_weak();
        ui.on_theme_pref_changed(move |idx| {
            let mut c = ctrl.borrow_mut();
            c.config.theme = ThemePreference::from_index(idx);
            c.dark_mode = match c.config.theme {
                ThemePreference::System => detect_windows_dark_theme(),
                ThemePreference::Light => false,
                ThemePreference::Dark => true,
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
        ui.on_lang_pref_changed(move |idx| {
            let mut c = ctrl.borrow_mut();
            c.config.language = LanguagePreference::from_index(idx);
            c.desk.unselect();
            c.zh = match c.config.language {
                LanguagePreference::Auto => detect_windows_prefers_chinese(),
                LanguagePreference::ZhCn => true,
                LanguagePreference::EnUs => false,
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
        ui.on_open_data_dir_clicked(move || {
            let c = ctrl.borrow();
            if let Err(err) = open_folder_in_explorer(&c.data_dir) {
                if let Some(ui) = ui_weak.upgrade() {
                    c.show_toast(&ui, err.to_string(), true, false);
                }
            }
        });
    }

    {
        let ctrl = Rc::clone(&ctrl);
        let notices = Arc::clone(&mcp_notices);
        let ui_weak = ui.as_weak();
        ui.on_mcp_toggle_clicked(move || {
            let mut c = ctrl.borrow_mut();
            let mut updated = c.config.clone();
            updated.mcp_enabled = c.mcp_paused || !updated.mcp_enabled;
            if updated.mcp_enabled {
                updated.ensure_mcp_token(generate_secure_token_hex);
                if updated.mcp_auth_token.len() != 64 {
                    if let Some(ui) = ui_weak.upgrade() {
                        c.show_toast(
                            &ui,
                            "令牌生成失败 / Token generation failed".into(),
                            true,
                            false,
                        )
                    }
                    return;
                }
            }
            if updated.save(&c.data_dir).is_err() {
                if let Some(ui) = ui_weak.upgrade() {
                    c.show_toast(
                        &ui,
                        "设置保存失败 / Cannot save settings".into(),
                        true,
                        false,
                    )
                }
                return;
            }
            c.config = updated;
            c.mcp_paused = false;
            c.apply_mcp_server_state(Arc::clone(&notices), ui_weak.clone());
            if let Some(ui) = ui_weak.upgrade() {
                c.sync_meta_counts(&ui);
                if !c.mcp_error.is_empty() {
                    c.show_toast(&ui, c.mcp_error.clone(), true, false);
                } else {
                    let msg = if c.config.mcp_enabled {
                        if c.zh {
                            format!(
                                "本地 MCP 服务已启动：http://127.0.0.1:{}/mcp",
                                c.config.mcp_port
                            )
                        } else {
                            format!(
                                "MCP server listening on http://127.0.0.1:{}/mcp",
                                c.config.mcp_port
                            )
                        }
                    } else if c.zh {
                        "本地 MCP 服务已停止".to_string()
                    } else {
                        "Local MCP server stopped".to_string()
                    };
                    c.show_toast(&ui, msg, false, false);
                }
            }
        });
    }

    {
        let ctrl = Rc::clone(&ctrl);
        let notices = Arc::clone(&mcp_notices);
        let ui_weak = ui.as_weak();
        ui.on_mcp_apply_port_clicked(move |port_str| {
            let mut c = ctrl.borrow_mut();
            let Some(ui) = ui_weak.upgrade() else {
                return;
            };
            match port_str.trim().parse::<u16>() {
                Ok(p) if p >= 1024 => {
                    let mut updated = c.config.clone();
                    updated.mcp_port = p;
                    if updated.save(&c.data_dir).is_err() {
                        c.show_toast(
                            &ui,
                            "设置保存失败 / Cannot save settings".into(),
                            true,
                            false,
                        );
                        return;
                    }
                    c.config = updated;
                    c.apply_mcp_server_state(Arc::clone(&notices), ui_weak.clone());
                    c.sync_meta_counts(&ui);
                    if !c.mcp_error.is_empty() {
                        c.show_toast(&ui, c.mcp_error.clone(), true, false);
                    } else {
                        let msg = if c.zh {
                            format!("已更新 MCP 监听端口为 {p}")
                        } else {
                            format!("Updated MCP port to {p}")
                        };
                        c.show_toast(&ui, msg, false, false);
                    }
                }
                _ => {
                    let err = if c.zh {
                        "请输入有效端口号（1024–65535）".to_string()
                    } else {
                        "Please enter a valid port number (1024–65535)".to_string()
                    };
                    c.mcp_error = err.clone();
                    c.sync_meta_counts(&ui);
                    c.show_toast(&ui, err, true, false);
                }
            }
        });
    }

    {
        let ctrl = Rc::clone(&ctrl);
        let notices = Arc::clone(&mcp_notices);
        let ui_weak = ui.as_weak();
        ui.on_mcp_rotate_token_clicked(move || {
            let mut c = ctrl.borrow_mut();
            let mut updated = c.config.clone();
            updated.mcp_auth_token = generate_secure_token_hex();
            if updated.mcp_auth_token.len() != 64 || updated.save(&c.data_dir).is_err() {
                if let Some(ui) = ui_weak.upgrade() {
                    c.show_toast(
                        &ui,
                        "令牌更新失败 / Token rotation failed".into(),
                        true,
                        false,
                    )
                }
                return;
            }
            c.config = updated;
            c.apply_mcp_server_state(Arc::clone(&notices), ui_weak.clone());
            if let Some(ui) = ui_weak.upgrade() {
                c.sync_meta_counts(&ui);
                if !c.mcp_error.is_empty() {
                    c.show_toast(&ui, c.mcp_error.clone(), true, false);
                    return;
                }
                let msg = if c.zh {
                    "已重置 MCP 安全访问令牌，请重新复制客户端配置 JSON".to_string()
                } else {
                    "Rotated MCP Bearer token — copy the updated JSON snippet to your client"
                        .to_string()
                };
                c.show_toast(&ui, msg, false, false);
            }
        });
    }

    {
        let ctrl = Rc::clone(&ctrl);
        let notices = Arc::clone(&mcp_notices);
        let ui_weak = ui.as_weak();
        ui.on_mcp_mutation_ready(move || {
            let drained: Vec<McpMutationNotice> = notices
                .lock()
                .map(|mut q| q.drain(..).collect())
                .unwrap_or_default();
            if drained.is_empty() {
                return;
            }
            let Some(ui) = ui_weak.upgrade() else {
                return;
            };
            {
                let mut c = ctrl.borrow_mut();
                c.rescan();
                c.sync_ui(&ui);
                if let Some(last) = drained.last() {
                    let msg = if c.zh {
                        format!("AI (MCP) 已执行：{}", last.action)
                    } else {
                        "MCP changes saved. Refreshing menus…".to_string()
                    };
                    c.show_toast(
                        &ui,
                        msg,
                        false,
                        drained.iter().any(|n| n.requires_explorer_restart),
                    );
                }
            }
        });
    }

    {
        let ctrl = Rc::clone(&ctrl);
        let ui_weak = ui.as_weak();
        ui.on_open_github_clicked(move || {
            let c = ctrl.borrow();
            if let Err(err) = open_url_in_browser(GITHUB_REPO_URL) {
                if let Some(ui) = ui_weak.upgrade() {
                    c.show_toast(&ui, err.to_string(), true, false);
                }
            }
        });
    }

    // Legacy quick toggles kept wired for completeness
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
            c.desk.unselect();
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
        let ctrl = Rc::clone(&ctrl);
        let ui_weak = ui.as_weak();
        ui.on_dismiss_toast(move || {
            ctrl.borrow().toast_timer.stop();
            if let Some(ui) = ui_weak.upgrade() {
                ui.set_toast_visible(false);
            }
        });
    }

    // Frameless window controls (native Slint WindowMoveArea + resize-border-width handle drag & live resize)
    {
        let ui_weak = ui.as_weak();
        ui.on_window_size_changed(move || {
            if let Some(ui) = ui_weak.upgrade() {
                ui.set_is_maximized(ui.window().is_maximized());
                sync_work_area(&ui);
            }
        });
    }
    {
        let ui_weak = ui.as_weak();
        ui.on_window_minimize_clicked(move || {
            if let Some(ui) = ui_weak.upgrade() {
                ui.window().set_minimized(true);
            }
        });
    }
    {
        let ui_weak = ui.as_weak();
        ui.on_window_toggle_maximize_clicked(move || {
            if let Some(ui) = ui_weak.upgrade() {
                let next = !ui.window().is_maximized();
                ui.window().set_maximized(next);
                ui.set_is_maximized(next);
            }
        });
    }
    {
        let ui_weak = ui.as_weak();
        ui.on_window_close_clicked(move || {
            if let Some(ui) = ui_weak.upgrade() {
                let _ = ui.hide();
                if !ui.get_guard_tray() {
                    let _ = slint::quit_event_loop();
                }
            }
        });
    }

    // Phase 4 Custom Menu & SendTo Visual Editor callbacks
    {
        let ctrl = Rc::clone(&ctrl);
        let ui_weak = ui.as_weak();
        ui.on_open_create_editor_clicked(move || {
            let c = ctrl.borrow();
            if let Some(ui) = ui_weak.upgrade() {
                ui.set_sort_menu_open(false);
                ui.set_drawer_open(false);
                ui.set_editor_is_edit(false);
                ui.set_editor_edit_id(SharedString::default());
                ui.set_editor_tab(if c.nav == NavCategory::SendTo { 1 } else { 0 });
                let default_scope = match c.nav {
                    NavCategory::FolderAndBg => 1,
                    NavCategory::Desktop => 3,
                    _ => 0,
                };
                ui.set_editor_scope(default_scope);
                ui.set_editor_name(SharedString::default());
                ui.set_editor_command(SharedString::default());
                ui.set_editor_icon(SharedString::default());
                ui.set_editor_position(0);
                ui.set_editor_shift_only(false);
                ui.set_editor_sendto_target(SharedString::default());
                ui.set_editor_sendto_args(SharedString::default());
                ui.set_editor_error(SharedString::default());
                ui.set_editor_open(true);
            }
        });
    }

    {
        let ctrl = Rc::clone(&ctrl);
        let ui_weak = ui.as_weak();
        ui.on_open_edit_editor_clicked(move |id| {
            let c = ctrl.borrow();
            let Some(entry) = c
                .report
                .entries
                .iter()
                .find(|e| e.id == id.as_str() && e.kind == MenuKind::ClassicShell)
                .cloned()
            else {
                return;
            };
            if let Some(ui) = ui_weak.upgrade() {
                let shown_name = effective_display_name(&entry, &c.probed_titles, c.zh);
                let scope_idx = match entry.scope {
                    MenuScope::Directory | MenuScope::Folder | MenuScope::Drive => 1,
                    MenuScope::DirectoryBackground => 2,
                    MenuScope::DesktopBackground => 3,
                    _ => 0,
                };
                ui.set_drawer_open(false);
                ui.set_editor_is_edit(true);
                ui.set_editor_tab(0);
                ui.set_editor_edit_id(id);
                ui.set_editor_scope(scope_idx);
                ui.set_editor_name(SharedString::from(shown_name));
                ui.set_editor_command(SharedString::from(entry.command.as_deref().unwrap_or("")));
                ui.set_editor_icon(SharedString::from(
                    entry.icon_location.as_deref().unwrap_or(""),
                ));
                ui.set_editor_position(
                    CustomMenuPosition::from_reg_value(entry.position.as_deref()).as_index(),
                );
                ui.set_editor_shift_only(entry.extended_shift_only);
                ui.set_editor_error(SharedString::default());
                ui.set_editor_open(true);
            }
        });
    }

    {
        let ctrl = Rc::clone(&ctrl);
        let ui_weak = ui.as_weak();
        ui.on_editor_browse_program_clicked(move || {
            let zh = ctrl.borrow().zh;
            let title = if zh {
                "选择要关联的可执行程序"
            } else {
                "Select Target Executable"
            };
            let filters = if zh {
                [
                    ("可执行程序 (*.exe;*.bat;*.cmd)", "*.exe;*.bat;*.cmd"),
                    ("所有文件 (*.*)", "*.*"),
                ]
            } else {
                [
                    ("Executables (*.exe;*.bat;*.cmd)", "*.exe;*.bat;*.cmd"),
                    ("All Files (*.*)", "*.*"),
                ]
            };
            if let Some(path) = browse_file_dialog(title, &filters) {
                if let Some(ui) = ui_weak.upgrade() {
                    let arg = if ui.get_editor_scope() >= 2 {
                        "%V"
                    } else {
                        "%1"
                    };
                    ui.set_editor_command(SharedString::from(format!("\"{path}\" \"{arg}\"")));
                    if ui.get_editor_icon().trim().is_empty() {
                        ui.set_editor_icon(SharedString::from(format!("{path},0")));
                    }
                    if ui.get_editor_name().trim().is_empty() {
                        if let Some(stem) = std::path::Path::new(&path)
                            .file_stem()
                            .and_then(|s| s.to_str())
                        {
                            ui.set_editor_name(SharedString::from(stem));
                        }
                    }
                }
            }
        });
    }

    {
        let ctrl = Rc::clone(&ctrl);
        let ui_weak = ui.as_weak();
        ui.on_editor_browse_icon_clicked(move || {
            let zh = ctrl.borrow().zh;
            let title = if zh {
                "选择图标文件或程序"
            } else {
                "Select Icon or Executable"
            };
            let filters = if zh {
                [
                    ("图标与程序 (*.ico;*.exe;*.dll)", "*.ico;*.exe;*.dll"),
                    ("所有文件 (*.*)", "*.*"),
                ]
            } else {
                [
                    ("Icons & Binaries (*.ico;*.exe;*.dll)", "*.ico;*.exe;*.dll"),
                    ("All Files (*.*)", "*.*"),
                ]
            };
            if let Some(path) = browse_file_dialog(title, &filters) {
                if let Some(ui) = ui_weak.upgrade() {
                    let lower = path.to_ascii_lowercase();
                    let val = if lower.ends_with(".ico") {
                        path
                    } else {
                        format!("{path},0")
                    };
                    ui.set_editor_icon(SharedString::from(val));
                }
            }
        });
    }

    {
        let ctrl = Rc::clone(&ctrl);
        let ui_weak = ui.as_weak();
        ui.on_editor_browse_sendto_clicked(move || {
            let zh = ctrl.borrow().zh;
            let title = if zh {
                "选择「发送到」目标程序"
            } else {
                "Select SendTo Target Executable"
            };
            let filters = if zh {
                [
                    ("可执行程序 (*.exe;*.bat;*.cmd)", "*.exe;*.bat;*.cmd"),
                    ("所有文件 (*.*)", "*.*"),
                ]
            } else {
                [
                    ("Executables (*.exe;*.bat;*.cmd)", "*.exe;*.bat;*.cmd"),
                    ("All Files (*.*)", "*.*"),
                ]
            };
            if let Some(path) = browse_file_dialog(title, &filters) {
                if let Some(ui) = ui_weak.upgrade() {
                    ui.set_editor_sendto_target(SharedString::from(path.as_str()));
                    if ui.get_editor_name().trim().is_empty() {
                        if let Some(stem) = std::path::Path::new(&path)
                            .file_stem()
                            .and_then(|s| s.to_str())
                        {
                            ui.set_editor_name(SharedString::from(stem));
                        }
                    }
                }
            }
        });
    }

    {
        let ctrl = Rc::clone(&ctrl);
        let ui_weak = ui.as_weak();
        ui.on_editor_submit_clicked(move || {
            let Some(ui) = ui_weak.upgrade() else {
                return;
            };
            let mut c = ctrl.borrow_mut();
            let tab = ui.get_editor_tab();
            let is_edit = ui.get_editor_is_edit();

            if tab == 1 && !is_edit {
                let name = ui.get_editor_name().to_string();
                let target = ui.get_editor_sendto_target().to_string();
                let args = ui.get_editor_sendto_args().to_string();
                c.submit(&ui, ChangeKind::Editor, move |engine| {
                    engine.add_sendto_shortcut(&name, &target, &args)
                });
                return;
            }
            let scope = match ui.get_editor_scope() {
                1 => MenuScope::Directory,
                2 => MenuScope::DirectoryBackground,
                3 => MenuScope::DesktopBackground,
                _ => MenuScope::AllFiles,
            };
            let icon_raw = ui.get_editor_icon().to_string();
            let spec = CustomMenuSpec {
                scope,
                display_name: ui.get_editor_name().to_string(),
                command: ui.get_editor_command().to_string(),
                icon_location: (!icon_raw.trim().is_empty()).then_some(icon_raw),
                extended_shift_only: ui.get_editor_shift_only(),
                position: CustomMenuPosition::from_index(ui.get_editor_position()),
            };

            if is_edit {
                let id = ui.get_editor_edit_id().to_string();
                let entry = c.report.entries.iter().find(|e| e.id == id).cloned();
                c.submit(&ui, ChangeKind::Editor, move |engine| {
                    let entry = entry.ok_or_else(stale)?;
                    if !fresh_report().entries.contains(&entry) {
                        return Err(stale());
                    }
                    engine.update_custom_shell_entry(&entry, &spec)
                });
            } else {
                c.submit(&ui, ChangeKind::Editor, move |engine| {
                    engine.create_custom_shell_entry(&spec)
                });
            }
        });
    }

    // Phase 5 Practical Templates Library & Portable JSON Preset callbacks
    {
        let ctrl = Rc::clone(&ctrl);
        let ui_weak = ui.as_weak();
        ui.on_template_action_clicked(move |tpl_id, install| {
            let Some(ui) = ui_weak.upgrade() else {
                return;
            };
            let Some(tpl) = find_template(tpl_id.as_str()) else {
                return;
            };
            let mut c = ctrl.borrow_mut();
            let zh = c.zh;
            c.submit(&ui, ChangeKind::Other, move |engine| {
                if install {
                    engine.install_template(&tpl, &WinSystemEnv::new(), zh)
                } else {
                    engine.uninstall_template(&tpl, zh)
                }
            });
        });
    }

    {
        let ctrl = Rc::clone(&ctrl);
        let ui_weak = ui.as_weak();
        ui.on_preset_export_clicked(move || {
            let Some(ui) = ui_weak.upgrade() else {
                return;
            };
            let c = ctrl.borrow();
            let title = if c.zh {
                "导出右键菜单方案预设 (JSON)"
            } else {
                "Export Context Menu Preset (JSON)"
            };
            let filters = if c.zh {
                [
                    ("JSON 方案文件 (*.json)", "*.json"),
                    ("所有文件 (*.*)", "*.*"),
                ]
            } else {
                [
                    ("JSON Preset (*.json)", "*.json"),
                    ("All Files (*.*)", "*.*"),
                ]
            };
            if let Some(path) = save_file_dialog(title, "frcm-preset.json", "json", &filters) {
                let bundle = export_preset(&c.report, env!("CARGO_PKG_VERSION"));
                match serde_json::to_string_pretty(&bundle) {
                    Ok(json) => match std::fs::write(&path, json) {
                        Ok(()) => {
                            let msg = if c.zh {
                                format!("已成功导出方案至：{path}")
                            } else {
                                format!("Exported preset to {path}")
                            };
                            c.show_toast(&ui, msg, false, false);
                        }
                        Err(err) => c.show_toast(&ui, format!("写入文件失败: {err}"), true, false),
                    },
                    Err(err) => c.show_toast(&ui, format!("序列化方案失败: {err}"), true, false),
                }
            }
        });
    }

    {
        let ctrl = Rc::clone(&ctrl);
        let ui_weak = ui.as_weak();
        ui.on_preset_copy_json_clicked(move || {
            let Some(ui) = ui_weak.upgrade() else {
                return;
            };
            let c = ctrl.borrow();
            let bundle = export_preset(&c.report, env!("CARGO_PKG_VERSION"));
            match serde_json::to_string_pretty(&bundle) {
                Ok(json) => match copy_text_to_clipboard(&json) {
                    Ok(()) => {
                        let msg = if c.zh {
                            "已将当前方案 JSON 复制到剪贴板".to_string()
                        } else {
                            "Copied preset JSON to clipboard".to_string()
                        };
                        c.show_toast(&ui, msg, false, false);
                    }
                    Err(err) => c.show_toast(&ui, err.to_string(), true, false),
                },
                Err(err) => c.show_toast(&ui, err.to_string(), true, false),
            }
        });
    }

    {
        let ctrl = Rc::clone(&ctrl);
        let ui_weak = ui.as_weak();
        ui.on_preset_choose_import_clicked(move || {
            let Some(ui) = ui_weak.upgrade() else {
                return;
            };
            let zh = ctrl.borrow().zh;
            let title = if zh {
                "选择要导入的方案预设文件 (JSON)"
            } else {
                "Select Preset JSON File to Import"
            };
            let filters = if zh {
                [
                    ("JSON 方案文件 (*.json)", "*.json"),
                    ("所有文件 (*.*)", "*.*"),
                ]
            } else {
                [
                    ("JSON Preset (*.json)", "*.json"),
                    ("All Files (*.*)", "*.*"),
                ]
            };
            let Some(path) = browse_file_dialog(title, &filters) else {
                return;
            };
            let mut c = ctrl.borrow_mut();
            if std::fs::metadata(&path).map_or(true, |m| m.len() > 2 * 1024 * 1024) {
                c.show_toast(
                    &ui,
                    "预设不可读或超过 2 MiB / Invalid preset size".into(),
                    true,
                    false,
                );
                return;
            }
            let raw = match std::fs::File::open(&path).and_then(|file| {
                let mut raw = String::new();
                file.take(2 * 1024 * 1024 + 1).read_to_string(&mut raw)?;
                if raw.len() > 2 * 1024 * 1024 {
                    return Err(std::io::Error::other("Preset exceeds 2 MiB"));
                }
                Ok(raw)
            }) {
                Ok(s) => s,
                Err(err) => {
                    c.show_toast(&ui, format!("读取方案文件失败: {err}"), true, false);
                    return;
                }
            };
            let bundle: PresetBundle = match serde_json::from_str(&raw) {
                Ok(b) => b,
                Err(err) => {
                    c.show_toast(&ui, format!("方案 JSON 格式无效: {err}"), true, false);
                    return;
                }
            };
            if bundle.schema_version != PRESET_SCHEMA_VERSION {
                let msg = if c.zh {
                    format!(
                        "不支持的方案版本 v{}（当前支持 v{}）",
                        bundle.schema_version, PRESET_SCHEMA_VERSION
                    )
                } else {
                    format!(
                        "Unsupported preset schema v{} (expected v{})",
                        bundle.schema_version, PRESET_SCHEMA_VERSION
                    )
                };
                c.show_toast(&ui, msg, true, false);
                return;
            }
            if let Err(e) = bundle.validate() {
                c.show_toast(&ui, e, true, false);
                return;
            }
            let file_label = std::path::Path::new(&path)
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or(&path)
                .to_string();
            c.loaded_preset = Some((file_label, bundle));
            c.sync_hub_ui(&ui);
            let msg = if c.zh {
                "已载入方案并生成差异预览，请核对后点击应用".to_string()
            } else {
                "Loaded preset diff preview — review before applying".to_string()
            };
            c.show_toast(&ui, msg, false, false);
        });
    }

    {
        let ctrl = Rc::clone(&ctrl);
        let ui_weak = ui.as_weak();
        ui.on_preset_clear_preview_clicked(move || {
            let mut c = ctrl.borrow_mut();
            c.loaded_preset = None;
            if let Some(ui) = ui_weak.upgrade() {
                c.sync_hub_ui(&ui);
            }
        });
    }

    {
        let ctrl = Rc::clone(&ctrl);
        let ui_weak = ui.as_weak();
        ui.on_preset_apply_clicked(move || {
            let Some(ui) = ui_weak.upgrade() else {
                return;
            };
            let mut c = ctrl.borrow_mut();
            let Some((_, ref bundle)) = c.loaded_preset else {
                return;
            };
            let plan = preview_preset_import(bundle, &c.report);
            if plan.total_changes() == 0 {
                let msg = if c.zh {
                    "本机已与该方案一致，无需执行任何修改".to_string()
                } else {
                    "This machine already matches the preset".to_string()
                };
                c.show_toast(&ui, msg, false, false);
                return;
            }
            let zh = c.zh;
            let report = c.report.clone();
            c.submit(&ui, ChangeKind::Other, move |engine| {
                if report != fresh_report() {
                    return Err(stale());
                }
                engine.apply_preset_plan(&plan, &report, &WinSystemEnv::new(), zh)
            });
        });
    }

    // Apply Win11 native rounded corners & subtle DWM drop shadow once the window is visible
    {
        let ui_weak = ui.as_weak();
        slint::Timer::single_shot(std::time::Duration::from_millis(60), move || {
            if let Some(ui) = ui_weak.upgrade() {
                fit_initial_window(&ui);
                apply_win11_frameless_style();
            }
        });
    }

    if !start_hidden {
        ui.show().expect("Show window");
    }
    slint::run_event_loop_until_quit().expect("Slint event loop failed");

    // Graceful shutdown (P1 #8): stop MCP immediately and drain any in-flight FIFO worker writes
    let mut state = ctrl.borrow_mut();
    state.guard.tray.take();
    if let Some(mut srv) = state.mcp_server.take() {
        state.retired.extend(srv.retire());
    }
    for thread in state.retired.drain(..) {
        thread.join().expect("HTTP shutdown failed");
    }
    state.refresh_tx.take();
    drop(state);
    // Slint can keep a visible window and its callback senders alive after
    // the event loop exits. An explicit FIFO sentinel drains already queued
    // jobs without waiting on those additional Sender handles.
    let _ = worker_tx.send(WorkerJob::Shutdown);
    drop(worker_tx);
    drop(ui);
    worker_handle.join().expect("Worker failed");
}
