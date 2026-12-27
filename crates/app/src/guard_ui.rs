use super::*;
use frcm_core::{
    guard::{self, GuardBook, Policy},
    SystemEnvView,
};
use frcm_win_backend::resident::{Resident, Signal};
use std::time::Duration;

#[derive(Default)]
pub(super) struct State {
    pub book: GuardBook,
    pub tray: Option<Resident>,
    recheck: bool,
    retry: slint::Timer,
}

pub(super) struct Info {
    history: Result<(frcm_core::management::History, u64), String>,
    outdated: bool,
    book: Result<GuardBook, String>,
    login: Result<frcm_win_backend::login::LoginState, String>,
}
impl Info {
    pub(super) fn rules_changed(&self, book: &GuardBook) -> bool {
        !self
            .book
            .as_ref()
            .is_ok_and(|current| current.rules == book.rules)
    }
}
pub(super) fn info(dir: &std::path::Path, report: &ScanReport) -> Info {
    let mut store = frcm_win_backend::login::store(dir.to_owned());
    Info {
        history: manage::scan(&mut store, report),
        outdated: store.needs_upgrade(),
        book: frcm_win_backend::login::store(dir.to_owned())
            .guard_book()
            .map_err(|e| e.to_string()),
        login: frcm_win_backend::login::status(dir).map_err(|e| e.to_string()),
    }
}
pub(super) struct Notice {
    reply: Option<Box<manage::govern::Reply>>,
    preview: Option<Box<frcm_core::mutation::batch::Preview>>,
    text: String,
    alert: bool,
    refresh: bool,
    sample: Option<(bool, Vec<String>)>,
}

fn tr(zh: bool, cn: &str, en: &str) -> String {
    if zh {
        cn.into()
    } else {
        en.into()
    }
}
pub(super) fn state(key: &str, zh: bool) -> String {
    let (cn, en) = match key {
        "allowed" => ("临时放行", "Allowed temporarily"),
        "expired" => ("放行到期", "Pass expired"),
        "new_app_menu" => ("软件新增菜单", "New app menu"),
        "watch_app" => ("关注软件", "Watching app"),
        "unwatch_app" => ("不再关注软件", "Unwatched app"),
        "batch_undo" => ("撤销批量操作", "Batch undone"),
        "protected" => ("已保护", "Protected"),
        "reblocked" => ("已重新禁用", "Blocked again"),
        "missing" => ("注册项暂时不存在", "Registration missing"),
        "review" => ("身份变化，待核对", "Identity changed, review required"),
        "returned" => ("已重新启用", "Enabled again"),
        "failed" => ("处理失败", "Failed"),
        "cooldown" => (
            "频繁恢复，已暂停 5 分钟",
            "Repeated change, paused for 5 min",
        ),
        "new_related" => ("发现相似新项目", "New related menu"),
        "removed" => ("已解除", "Removed"),
        "disarmed" => ("手动恢复，已解除", "Disarmed on restore"),
        _ => ("已设置规则", "Rule saved"),
    };
    tr(zh, cn, en)
}

pub(super) fn execute(
    dir: &std::path::Path,
    cmd: &str,
    arg: &str,
    zh: bool,
) -> Result<Notice, String> {
    let mut snaps = frcm_win_backend::login::store(dir.to_owned());
    let mut reg = WinRegistryStore::new();
    let env = WinSystemEnv::new();
    let err = |e: frcm_core::MutationError| e.to_string();
    let mut note = Notice {
        text: String::new(),
        alert: false,
        refresh: false,
        sample: None,
        reply: None,
        preview: None,
    };
    let mut changed = false;
    match cmd {
        "source" | "location" => {
            let report = fresh_report();
            let path = report
                .entries
                .iter()
                .find(|e| e.id == arg)
                .and_then(|e| e.target_path.as_deref())
                .ok_or("无可验证的文件 / No local file")?;
            if cmd == "location" {
                let binary =
                    frcm_win_backend::source::local_binary(path).map_err(|e| e.to_string())?;
                let dir = binary.parent().ok_or("Missing directory")?;
                open_folder_in_explorer(dir).map_err(err)?;
                note.text = dir.display().to_string();
            } else {
                let (product, signer) =
                    frcm_win_backend::source::inspect(path).map_err(|e| e.to_string())?;
                note.text = format!(
                    "{} · {} {} · {}",
                    product,
                    tr(zh, "签名人线索（未验证）", "Embedded signer (unverified)"),
                    signer.as_deref().unwrap_or("—"),
                    path
                );
            }
        }
        "govern" => {
            let result = manage::govern::work(&mut snaps, &mut reg, arg)?;
            note.refresh = result.refresh();
            note.text = if note.refresh {
                tr(zh, "规则已保存", "Rules saved")
            } else {
                tr(zh, "已完成，请核对结果", "Done. Review results.")
            };
            note.reply = Some(Box::new(result));
        }
        "manage" => {
            note.preview = manage::work(&mut snaps, &mut reg, arg)?;
            note.refresh = note.preview.is_none();
            note.text = if note.refresh {
                tr(zh, "已保存", "Saved")
            } else {
                tr(zh, "请核对预览", "Review preview")
            };
        }
        "auto" | "notify" => {
            let p = if cmd == "auto" {
                Policy::Auto
            } else {
                Policy::Notify
            };
            guard::set(&reg, &mut snaps, &fresh_report(), arg, p).map_err(err)?;
            note.text = state("armed", zh);
            note.refresh = true;
        }
        "remove_restore" | "remove_keep" => {
            changed = guard::remove_pass(
                &mut reg,
                &mut snaps,
                &fresh_report(),
                arg,
                cmd == "remove_restore",
            )
            .map_err(err)?;
            note.text = state("removed", zh);
            note.refresh = true;
        }
        "remove" => {
            guard::remove(&mut snaps, arg).map_err(err)?;
            note.text = state("removed", zh);
            note.refresh = true;
        }
        "check" | "watch" | "startup" | "closing" => {
            snaps.check_pending(None).map_err(err)?;
            if snaps.needs_upgrade() {
                note.text = tr(zh, "请更新登录守护", "Update sign-in guard");
                return Ok(note);
            }
            let b = snaps.guard_book().map_err(err)?;
            if (b.rules.is_empty() && b.watching.is_empty())
                || (cmd == "closing" && !b.rules.iter().any(|r| r.until == Some(0)))
            {
                note.text = tr(zh, "暂无规则", "No rules");
                return Ok(note);
            }
            let result = guard::run(
                &mut reg,
                &mut snaps,
                &fresh_report(),
                guard::now(),
                match cmd {
                    "startup" => guard::Run::Startup,
                    "closing" => guard::Run::Closing,
                    _ => guard::Run::Normal,
                },
            )
            .map_err(err)?;
            changed = result.disabled > 0;
            note.alert = changed || result.alerts > 0 || !result.failures.is_empty();
            note.refresh = result.updated || cmd != "watch";
            note.text = if zh {
                format!(
                    "重新禁用 {} 项 · 新提醒 {} 项",
                    result.disabled, result.alerts
                )
            } else {
                format!(
                    "Blocked again: {} · New alerts: {}",
                    result.disabled, result.alerts
                )
            };
            if let Some(f) = result.failures.first() {
                note.text.push_str(&format!(" · {f}"))
            }
        }
        "library" => {
            let report = fresh_report();
            let e = report
                .entries
                .iter()
                .find(|e| e.id == arg)
                .ok_or("Entry missing")?;
            MutationEngine::new(&mut reg, &mut snaps)
                .hide_library(e)
                .map_err(err)?;
            note.text = tr(zh, "已兼容隐藏库菜单", "Library Location hidden");
            changed = true;
            note.refresh = true;
        }
        "login" => {
            frcm_win_backend::login::set(dir, arg == "on").map_err(|e| e.to_string())?;
            note.text = if arg == "on" {
                tr(zh, "已开启登录启动", "Sign-in startup enabled")
            } else {
                tr(
                    zh,
                    "已关闭登录启动，运行中的副本将在退出后清理",
                    "Startup disabled. A running copy is removed on exit.",
                )
            };
            note.refresh = true;
        }
        "explorer" | "arke_all" | "arke_folder" | "forget" => {
            let cache = cmd != "explorer";
            let backup = if cmd == "forget" {
                Some(env.forget_arke_label(arg)?)
            } else {
                None
            };
            let labels = env.menu_labels(if cmd == "forget" { "arke_all" } else { cmd })?;
            let desc = if cache {
                tr(zh, "Arke 缓存", "Arke cache")
            } else {
                tr(zh, "桌面实际菜单", "Live desktop menu")
            };
            note.text = format!("{} · {} {}", desc, labels.len(), backup.unwrap_or_default());
            note.sample = Some((cache, labels));
        }
        _ => return Err("Unknown guard action".into()),
    }
    if changed {
        notify_shell_assoc_changed()
    }
    Ok(note)
}

impl Controller {
    pub(super) fn guard_info(&mut self, ui: &AppWindow, info: Info) {
        ui.set_guard_outdated(info.outdated);
        match info.history {
            Ok((h, bytes)) => {
                self.desk.history = h;
                self.desk.bytes = bytes;
            }
            Err(e) => self.show_toast(ui, e, true, false),
        }
        match info.login {
            Ok(status) => {
                use frcm_win_backend::login::LoginState;
                ui.set_guard_login(status != LoginState::Off);
                match status {
                    LoginState::Legacy => ui.set_guard_status(
                        tr(
                            self.zh,
                            "旧版登录项仍会弹 UAC。请关闭再重新开启以升级。",
                            "Legacy startup still prompts for UAC. Turn it off, then on again.",
                        )
                        .into(),
                    ),
                    LoginState::Incomplete => ui.set_guard_status(
                        tr(
                            self.zh,
                            "任务或副本缺失，请关闭后重新开启。",
                            "Task or program missing. Turn startup off and on again.",
                        )
                        .into(),
                    ),
                    _ => {}
                }
            }
            Err(e) => ui.set_guard_status(e.into()),
        }
        match info.book {
            Ok(book) => self.guard.book = book,
            Err(e) => {
                self.guard.book = GuardBook::default();
                ui.set_guard_status(e.into());
            }
        }
        self.guard.retry.stop();
        {
            let pending = self.guard.book.delay(guard::now());
            if let Some(wait) = pending {
                let weak = ui.as_weak();
                self.guard.retry.start(
                    slint::TimerMode::SingleShot,
                    Duration::from_secs(wait.max(1)),
                    move || {
                        if let Some(ui) = weak.upgrade() {
                            ui.invoke_guard_action("watch".into(), "".into());
                        }
                    },
                );
            }
        }
    }
    pub(super) fn sync_guard(&self, ui: &AppWindow) {
        let zh = self.zh;
        if let Some(tray) = &self.guard.tray {
            tray.set_language(zh);
        }
        let rules = self
            .guard
            .book
            .rules
            .iter()
            .map(|r| {
                let count = if zh {
                    format!("已拦截 {} 次", r.count)
                } else {
                    format!("Blocks: {}", r.count)
                };
                let mut info = format!(
                    "{} · {} · {}",
                    if r.policy == Policy::Auto {
                        tr(zh, "自动禁用", "Auto-block")
                    } else {
                        tr(zh, "仅提醒", "Notify")
                    },
                    state(&r.state, zh),
                    count
                );
                if !r.related.is_empty() {
                    info.push_str(&format!(
                        "\n{} {}",
                        state("new_related", zh),
                        r.related.join(", ")
                    ))
                }
                GuardRow {
                    id: r.id.as_str().into(),
                    title: r.name.as_str().into(),
                    automatic: r.policy == Policy::Auto,
                    attention: r.state != "protected" || !r.related.is_empty(),
                    detail: info.into(),
                }
            })
            .collect::<Vec<_>>();
        ui.set_guard_rules(ModelRc::new(VecModel::from(rules)));
        let events = self
            .guard
            .book
            .events
            .iter()
            .take(20)
            .map(|e| {
                let when = frcm_core::snapshot::timestamp(
                    e.time,
                    frcm_core::snapshot::local_offset(e.time),
                );
                let name = self
                    .guard
                    .book
                    .rules
                    .iter()
                    .find(|r| r.id == e.id)
                    .map_or(e.id.as_str(), |r| r.name.as_str());
                SharedString::from(format!(
                    "{when} · {} · {name} {}",
                    state(&e.state, zh),
                    e.snapshot.as_deref().unwrap_or_default()
                ))
            })
            .collect::<Vec<_>>();
        ui.set_guard_events(ModelRc::new(VecModel::from(events)));
        ui.set_guard_tray(self.guard.tray.is_some());
    }
    pub(super) fn guard_result(
        &mut self,
        ui: &AppWindow,
        cmd: String,
        res: Result<Notice, String>,
    ) {
        ui.set_guard_busy(false);
        let silent = matches!(cmd.as_str(), "startup" | "watch");
        let (text, alert, error) = match res {
            Ok(note) => {
                if cmd == "source" && ui.get_active_nav() == 10 {
                    ui.set_desk_summary(note.text.clone().into())
                }
                if let Some(reply) = note.reply {
                    if ui.get_active_nav() == 15 {
                        self.desk.tools.receive(reply);
                        self.sync_desk(ui);
                    }
                }
                if note.preview.is_some()
                    && matches!(ui.get_active_nav(), 10 | 15)
                    && self
                        .desk
                        .selected
                        .iter()
                        .eq(note.preview.as_ref().unwrap().selected.iter())
                {
                    self.desk.preview = note.preview;
                    self.sync_desk(ui)
                }
                if let Some((cache, labels)) = note.sample {
                    self.desk.tools.observe(&cmd, cache, &labels);
                    self.desk.observations = Some((cache, labels.clone()));
                    self.sync_desk(ui);
                    ui.set_cache_view(cache);
                    ui.set_observed_rows(ModelRc::new(VecModel::from(
                        labels
                            .into_iter()
                            .map(SharedString::from)
                            .collect::<Vec<_>>(),
                    )));
                }
                if note.refresh {
                    self.rescan()
                }
                (note.text, note.alert, false)
            }
            Err(err) => {
                self.rescan();
                (err, true, true)
            }
        };
        if !silent || alert || ui.get_guard_status().is_empty() {
            ui.set_guard_status(text.clone().into());
        }
        if !silent || alert {
            self.show_toast(ui, text, error, false)
        }
        if alert && !ui.window().is_visible() {
            if let Some(t) = &self.guard.tray {
                t.alert()
            }
        }
        if std::mem::take(&mut self.guard.recheck) {
            self.guard_job(ui, "watch", "")
        }
    }
    pub(super) fn guard_job(&mut self, ui: &AppWindow, cmd: &str, arg: &str) {
        if ui.get_guard_busy() {
            if cmd == "watch" {
                self.guard.recheck = true
            }
            return;
        }
        let job = WorkerJob::Guard(cmd.into(), arg.into(), self.zh);
        let Some(tx) = self.refresh_tx.clone() else {
            return;
        };
        ui.set_guard_busy(true);
        if matches!(cmd, "explorer" | "arke_folder" | "arke_all" | "forget") {
            ui.set_observed_rows(ModelRc::default());
        }
        if cmd == "explorer" {
            self.show_toast(
                ui,
                tr(
                    self.zh,
                    "请在 3 秒内打开桌面经典菜单",
                    "Open the desktop classic menu within 3 seconds",
                ),
                false,
                false,
            );
            // Do not hold the mutation lock or a worker sender during the countdown.
            let weak = ui.as_weak();
            slint::Timer::single_shot(Duration::from_secs(3), move || {
                if let Some(ui) = weak.upgrade() {
                    ui.invoke_guard_action("capture".into(), "".into());
                }
            });
        } else if tx.send(job).is_err() {
            ui.set_guard_busy(false);
        }
    }

    pub(super) fn start_tray(&mut self, ui: &AppWindow) -> Result<(), String> {
        let weak = ui.as_weak();
        let tray = Resident::start(self.zh, move |signal| {
            let _ = weak.upgrade_in_event_loop(move |ui| {
                let cmd = match signal {
                    Signal::Open => "open",
                    Signal::Settings => "settings",
                    Signal::CheckNow => "check",
                    Signal::Check => "watch",
                    Signal::Exit => "exit",
                    Signal::Lost => "lost",
                };
                ui.invoke_guard_action(cmd.into(), "".into());
            });
        })
        .map_err(|e| e.to_string())?;
        self.guard.tray = Some(tray);
        ui.set_guard_tray(true);
        Ok(())
    }
}

pub(super) fn bind(ctrl: &Rc<RefCell<Controller>>, ui: &AppWindow) -> bool {
    let weak = ui.as_weak();
    let state = Rc::clone(ctrl);
    ui.on_guard_action(move |cmd, arg| {
        let Some(ui) = weak.upgrade() else { return };
        let mut c = state.borrow_mut();
        match cmd.as_str() {
            "exit" => {
                let _ = ui.hide();
                let _ = slint::quit_event_loop();
            }
            "open" | "settings" | "lost" => {
                if cmd == "lost" {
                    c.guard.tray.take();
                    ui.set_guard_tray(false);
                    c.show_toast(
                        &ui,
                        tr(
                            c.zh,
                            "监听已停止，请重新开启托盘",
                            "Watcher stopped. Re-enable the tray.",
                        ),
                        true,
                        false,
                    );
                }
                drop(c);
                if cmd == "settings" {
                    // Reuse the sidebar path. Never discard an open editor.
                    ui.set_active_nav(8);
                    ui.set_settings_tab(3);
                    ui.invoke_nav_changed(8);
                }
                if ui.show().is_ok() {
                    ui.window().set_minimized(false);
                    apply_win11_frameless_style();
                    frcm_win_backend::resident::activate_main_window();
                }
            }
            "tray" => {
                let next = c.guard.tray.is_none();
                if !next && ui.get_guard_login() {
                    return;
                }
                if next {
                    if let Err(e) = c.start_tray(&ui) {
                        ui.set_guard_status(e.into());
                        return;
                    }
                }
                let old = c.config.guard_tray;
                c.config.guard_tray = next;
                if let Err(e) = c.config.save(&c.data_dir) {
                    c.config.guard_tray = old;
                    if next {
                        c.guard.tray.take();
                    }
                    ui.set_guard_status(e.to_string().into());
                } else if !next {
                    c.guard.tray.take();
                }
                ui.set_guard_tray(c.guard.tray.is_some());
                if ui.get_guard_tray() {
                    c.guard_job(&ui, "check", "")
                }
            }
            "login" => {
                if ui.get_guard_login() || c.guard.tray.is_some() {
                    c.guard_job(
                        &ui,
                        "login",
                        if ui.get_guard_login() { "off" } else { "on" },
                    )
                }
            }
            "capture" => {
                if let Some(tx) = &c.refresh_tx {
                    let _ = tx.send(WorkerJob::Guard("explorer".into(), String::new(), c.zh));
                }
            }
            _ => c.guard_job(&ui, cmd.as_str(), arg.as_str()),
        }
    });
    ui.window().on_close_requested({
        let weak = ui.as_weak();
        move || {
            if !weak.upgrade().is_some_and(|ui| ui.get_guard_tray()) {
                let _ = slint::quit_event_loop();
            }
            slint::CloseRequestResponse::HideWindow
        }
    });
    let mut c = ctrl.borrow_mut();
    let login = std::env::args_os()
        .nth(1)
        .is_some_and(|s| s == "--guard-login");
    if (c.config.guard_tray || login) && c.guard.tray.is_none() {
        if let Err(e) = c.start_tray(ui) {
            ui.set_guard_status(e.into());
        }
    }
    c.guard_job(ui, "startup", "");
    login && c.guard.tray.is_some()
}
