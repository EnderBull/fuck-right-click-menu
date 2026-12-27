use super::*;
use frcm_core::{guard::GuardBook, MenuScope};
use slint::platform::{
    software_renderer::{MinimalSoftwareWindow, RepaintBufferType},
    Platform, WindowAdapter,
};
use ui_state::tests::mock_entry;

fn sample(n: usize) -> ScanReport {
    let entries = (0..n)
        .map(|i| {
            let mut e = mock_entry("Convert", MenuScope::AllFiles, false);
            e.id = format!("file:{i}");
            e.target_path = Some(r"Apps\7-Zip\7z.exe".into());
            e.command = Some("convert".into());
            e.item_type_filter = Some(format!("SystemFileAssociations\\.x{i:03}"));
            e
        })
        .collect();
    ScanReport {
        entries,
        ..Default::default()
    }
}

#[test]
fn same_caption_groups_are_scoped_filtered_and_never_preselected() {
    let mut report = sample(143);
    report.entries[1].display_name = "Convert(&C)…".into();
    report.entries[2].command = None;
    let book = GuardBook::default();
    let profile = Some(gov::Profile::Light);
    let grouped = groups::collect(&report, &book, profile, "", true);
    assert_eq!(grouped.len(), 1);
    let g = &grouped[0];
    assert_eq!(g.entries.len(), 143);
    assert_eq!(g.switches, 142);
    assert!(!g.visible(&BTreeSet::new()));
    assert!(g.scopes.contains(".x000") && g.scopes.contains("143"));
    assert_eq!(g.selected(&BTreeSet::new()), 0);
    let subset = groups::collect(&report, &book, profile, "7zip .x00 -x002", false);
    assert_eq!(subset[0].entries.len(), 9);
    assert_eq!(subset[0].switches, 9);
    let single = groups::collect(&report, &book, profile, ".x002", false);
    assert!(single[0].visible(&BTreeSet::new()));
    assert!(!single[0].entries[0].selectable);
    assert_eq!(single[0].switches, 0);
}

#[test]
fn shared_switch_counts_include_unfiltered_peers_and_never_grant_access() {
    let mut report = sample(4);
    for entry in &mut report.entries[..3] {
        entry.kind = MenuKind::ClassicCom;
        entry.clsid = Some("{12345678-1234-1234-1234-ABCDEF123456}".into());
    }
    report.entries[0].scope = MenuScope::Directory;
    report.entries[0].item_type_filter = Some("Directory".into());
    report.entries[2].display_name = "Other".into();
    let book = GuardBook::default();
    let profile = Some(gov::Profile::Light);
    let list = groups::collect(&report, &book, profile, "", true);
    assert_eq!(
        (list[0].entries.len(), list[0].switches, list[0].shared),
        (3, 2, 1)
    );
    assert!(list[0].scopes.contains("文件夹"));
    assert_eq!(list[0].entries.iter().filter(|m| m.peers == 3).count(), 2);
    report.entries[2].protection = ProtectionLevel::SystemCritical;
    let list = groups::collect(&report, &book, profile, "", false);
    assert_eq!(list[0].switches, 1);
    assert_eq!(list[0].entries.iter().filter(|m| !m.selectable).count(), 2);
    report.entries[1].id = report.entries[0].id.clone();
    let apps = groups::collect(&report, &book, None, "", false);
    assert_eq!(apps[0].switches, 1);
}

#[test]
fn range_and_invert_only_touch_expanded_selectable_cards() {
    let mut report = sample(6);
    report.entries[1].protection = ProtectionLevel::SystemCritical;
    for e in &mut report.entries[3..] {
        e.target_path = Some(r"Apps\Git\git.exe".into())
    }
    let list = groups::collect(&report, &GuardBook::default(), None, "", true);
    let mut open = BTreeSet::from([list[0].key.clone()]);
    let mut chosen = BTreeSet::new();
    let mut anchor = String::new();
    let pick =
        |key, id, open: &BTreeSet<String>, chosen: &mut BTreeSet<String>, anchor: &mut String| {
            groups::choose(&list, open, chosen, anchor, key, id)
        };
    pick("row", "file:0", &open, &mut chosen, &mut anchor);
    pick("range", "file:5", &open, &mut chosen, &mut anchor);
    assert_eq!(chosen.len(), 1);
    open.insert(list[1].key.clone());
    pick("range", "file:4", &open, &mut chosen, &mut anchor);
    assert_eq!(chosen.len(), 4);
    assert!(!chosen.contains("file:1"));
    open.remove(&list[0].key);
    pick("invert", "", &open, &mut chosen, &mut anchor);
    assert_eq!(list[0].selected(&chosen), 2);
    assert_eq!(list[1].selected(&chosen), 1);
    assert!(chosen.contains("file:5"));
}

struct InMemory(Rc<MinimalSoftwareWindow>);
impl Platform for InMemory {
    fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, slint::PlatformError> {
        Ok(self.0.clone())
    }
}

// Dispatch only to the in-memory window. No operating system input or desktop capture.
fn click(window: &MinimalSoftwareWindow, x: f32, y: f32) {
    use slint::platform::{PointerEventButton, WindowEvent};
    let position = slint::LogicalPosition::new(x, y);
    let button = PointerEventButton::Left;
    window.dispatch_event(WindowEvent::PointerPressed { position, button });
    window.dispatch_event(WindowEvent::PointerReleased { position, button });
}
fn draw(window: &MinimalSoftwareWindow, tag: &str, width: u32, height: u32) {
    window.set_size(slint::PhysicalSize::new(width, height));
    let mut pixels = vec![slint::Rgb8Pixel::default(); (width * height) as usize];
    window.request_redraw();
    assert!(window.draw_if_needed(|r| {
        r.render(&mut pixels, width as usize);
    }));
    assert!(pixels.windows(2).any(|w| w[0] != w[1]), "Empty view {tag}");
}

#[test]
fn desktop_drawers_profiles_and_navigation_use_real_models_without_a_worker() {
    let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    slint::platform::set_platform(Box::new(InMemory(window.clone()))).unwrap();
    let ui = AppWindow::new().unwrap();
    ui.global::<Theme>().set_reduced_motion(true);
    ui.global::<I18n>().set_zh(true);
    ui.global::<Theme>().set_dark_mode(true);
    ui.show().unwrap();
    let top = ui.global::<Theme>().get_title_height();
    let mut c = Controller::from_settings(PathBuf::new(), AppConfig::default(), false, true, true);
    c.report = sample(7);
    c.report.entries[6].target_path = Some(r"Apps\Git\git.exe".into());
    c.report.entries[5].protection = ProtectionLevel::SystemCritical;
    ui.set_active_nav(10);
    c.sync_desk(&ui);
    assert_eq!(ui.get_desk_rows().row_count(), 2);
    let events = Rc::new(RefCell::new(Vec::<(String, String)>::new()));
    let sink = events.clone();
    ui.on_desk_action(move |k, id| sink.borrow_mut().push((k.to_string(), id.to_string())));
    draw(&window, "closed", 1180, 760);
    click(&window, 340., top + 71.);
    assert_eq!(
        &*events.borrow(),
        &[("fold".into(), "product:7-zip".into())]
    );
    let (k, id) = events.borrow_mut().pop().unwrap();
    c.desk_action(&ui, &k, &id);
    c.desk_action(&ui, "fold", "product:git");
    let rows = ui.get_desk_rows();
    assert_eq!(rows.row_count(), 5);
    assert_eq!(rows.row_data(1).unwrap().cards.row_count(), 3);
    assert_eq!(rows.row_data(4).unwrap().cards.row_count(), 1);
    assert!(c.desk.selected.is_empty());
    draw(&window, "opened", 1180, 760);
    click(&window, 340., top + 142.);
    click(&window, 492., top + 193.);
    assert_eq!(
        &*events.borrow(),
        &[
            ("row".into(), "file:0".into()),
            ("extra".into(), "file:0".into())
        ]
    );
    events.borrow_mut().clear();
    c.desk_action(&ui, "row", "file:0");
    c.desk_action(&ui, "range", "file:2");
    assert_eq!(c.desk.selected.len(), 3);
    draw(&window, "apps", 1180, 760);
    c.zh = false;
    ui.global::<I18n>().set_zh(false);
    ui.global::<Theme>().set_dark_mode(false);
    c.grid_cols = 2;
    c.sync_desk(&ui);
    assert!(rows
        .row_data(4)
        .unwrap()
        .detail
        .starts_with("1 entry · 1 switch"));
    draw(&window, "english", 880, 560);
    c.zh = true;
    c.grid_cols = 3;
    ui.global::<I18n>().set_zh(true);
    ui.global::<Theme>().set_dark_mode(true);
    c.desk_action(&ui, "fold", "product:7-zip");
    assert_eq!(rows.row_data(0).unwrap().picked, 3);
    assert!(ui.get_desk_actions().iter().any(|b| b.key == "reveal"));
    c.desk_action(&ui, "reveal", "");
    assert!(rows.row_data(0).unwrap().expanded);
    c.desk.preview = Some(Box::new(Preview {
        action: batch::Action::Disable,
        selected: c.desk.selected.iter().cloned().collect(),
        items: vec![],
        switches: 3,
        affected: 3,
        writes: 3,
        token: "sample".into(),
    }));
    c.sync_desk(&ui);
    c.desk_action(&ui, "back", "");
    assert_eq!(c.desk.selected.len(), 3);
    assert!(rows.row_data(0).unwrap().expanded);
    c.desk.unselect();
    assert!(c.desk.selected.is_empty() && c.desk.focus.is_empty() && c.desk.preview.is_none());
    c.grid_cols = 2;
    c.sync_desk(&ui);
    assert_eq!(rows.row_data(1).unwrap().cards.row_count(), 2);
    draw(&window, "narrow", 880, 560);
    c.grid_cols = 3;
    for page in 11..=15 {
        c.desk_reset();
        ui.set_active_nav(page);
        c.sync_desk(&ui);
        draw(&window, &format!("page{page}"), 1180, 760);
        match page {
            11 => {
                assert_eq!(ui.get_desk_meta().command, "accept");
                c.desk_action(&ui, "accept", "");
                assert_eq!(c.desk.armed, "accept");
                assert!(c.desk.history.baseline.is_none());
                c.desk_action(&ui, "last", "");
                assert!(c.desk.armed.is_empty());
            }
            12 | 13 => {
                if page == 12 {
                    c.guard.book.rules.push(serde_json::from_value(json!({
                        "id":"file:0","name":"Convert","policy":"auto","count":4,"state":"protected",
                        "kind":"ClassicShell","path":"test","raw":"Convert","owner":"sample","related":[],"known":[]
                    })).unwrap());
                    c.sync_desk(&ui);
                    let rule = rows.row_data(0).unwrap();
                    assert!(rule.detail.contains("7-Zip") && !rule.detail.contains("file:0"));
                    c.desk_action(&ui, "row", "file:0");
                    assert_eq!(ui.get_desk_more().row_count(), 4);
                    c.desk_action(&ui, "5", "");
                    assert_eq!(c.desk.armed, "5");
                    draw(&window, "guard", 1180, 760);
                    c.guard.book.rules.clear();
                }
                if page == 13 {
                    assert_eq!(rows.row_count(), 0);
                    c.desk_action(&ui, "browse", "");
                    assert_eq!(rows.row_count(), 7);
                }
                c.desk_action(&ui, if page == 12 { "stats" } else { "labels" }, "");
                assert_eq!(ui.get_active_nav(), 15);
                c.desk_action(&ui, "return_page", "");
                assert_eq!(ui.get_active_nav(), page);
            }
            14 => {
                assert!(!ui.get_desk_editing());
                c.snapshots_cache.push(serde_json::from_value(json!({
                    "id":"snap-1234","action":"Disable","created_unix_secs":1_700_000_000,"target_name":"Convert",
                    "origin":"manual","entry_ids":[],"operations":[],"rolled_back":false
                })).unwrap());
                c.desk
                    .history
                    .notes
                    .insert("snap-1234".into(), "Keep this backup".into());
                c.desk_action(&ui, "row", "snap-1234");
                assert!(ui.get_desk_editing());
                assert_eq!(ui.get_desk_note(), "Keep this backup");
                assert!(!rows.row_data(0).unwrap().detail.contains("snap-1234"));
                draw(&window, "notes", 1180, 760);
                c.desk_action(&ui, "guard", "");
                assert!(!ui.get_desk_editing());
                assert_eq!(rows.row_count(), 0);
            }
            _ => {}
        }
    }
    assert_eq!(rows.row_count(), 1);
    click(&window, 1125., top + 23.);
    assert_eq!(events.borrow_mut().pop(), Some(("tools".into(), "".into())));
    c.desk_action(&ui, "fold", "caption:convert");
    assert_eq!(rows.row_count(), 3);
    c.desk_action(&ui, "row", "file:0");
    assert_eq!(c.desk.selected.len(), 1);
    draw(&window, "daily", 1180, 760);
    c.desk_action(&ui, "light", "");
    assert!(c.desk.selected.is_empty() && c.desk.open.is_empty());
    c.desk_action(&ui, "tools", "");
    assert_eq!(rows.row_count(), 2);
    draw(&window, "tools", 1180, 760);
    click(&window, 330., top + 78.);
    assert_eq!(
        events.borrow_mut().pop(),
        Some(("tool".into(), "labels".into()))
    );
    c.desk_action(&ui, "tool", "labels");
    assert!(ui.get_desk_labels());
    c.desk_action(&ui, "tools", "");
    c.desk_action(&ui, "ai", "");
    assert!(!ui.get_desk_more().iter().any(|b| b.key == "disable_auto"));
    assert!(c.refresh_tx.is_none());
    // Scroll a real ListView with only one pointer move for each gesture.
    let scroll = Rc::new(middle_scroll::Middle::default());
    c.desk_reset();
    c.report = sample(143);
    c.desk_action(&ui, "fold", "caption:convert");
    assert_eq!(rows.row_count(), 49);
    draw(&window, "large", 1180, 760);
    let start = std::time::Instant::now();
    scroll.moved(&ui, slint::LogicalPosition::new(340., top - 1.));
    scroll.press(&ui, start);
    assert!(!ui.get_middle_active());
    let p = slint::LogicalPosition::new(340., top + 143.);
    scroll.moved(&ui, p);
    scroll.press(&ui, start);
    assert!(ui.get_middle_active());
    assert!(scroll.timer_running());
    draw(&window, "marker", 1180, 760);
    scroll.moved(&ui, slint::LogicalPosition::new(340., p.y + 50.));
    let frame = std::time::Duration::from_millis(50);
    for step in 1..=3 {
        scroll.tick(&ui, start + frame * step);
    }
    assert!(ui.get_middle_active());
    draw(&window, "scrolled", 1180, 760);
    events.borrow_mut().clear();
    click(&window, 340., top + 143.);
    let scrolled = events.borrow_mut().pop().unwrap();
    assert_eq!(scrolled.0, "row");
    assert_ne!(scrolled.1, "file:0");
    for step in 4..=6 {
        scroll.tick(&ui, start + frame * step);
    }
    draw(&window, "still_scrolling", 1180, 760);
    click(&window, p.x, p.y);
    let continued = events.borrow_mut().pop().unwrap();
    assert_eq!(continued.0, "row");
    assert_ne!(scrolled.1, continued.1);
    scroll.release(&ui, start + frame * 6);
    assert!(!ui.get_middle_active());
    assert!(!scroll.timer_running());
    scroll.tick(&ui, start + frame * 7);
    draw(&window, "stopped", 1180, 760);
    click(&window, p.x, p.y);
    assert_eq!(events.borrow_mut().pop().unwrap(), continued);
    let start = start + frame * 8;
    scroll.moved(&ui, p);
    scroll.press(&ui, start);
    scroll.release(&ui, start);
    assert!(ui.get_middle_active());
    assert!(scroll.timer_running());
    scroll.moved(&ui, slint::LogicalPosition::new(340., p.y + 100.));
    for step in 1..=3 {
        scroll.tick(&ui, start + std::time::Duration::from_millis(50 * step));
    }
    draw(&window, "autoscroll", 1180, 760);
    click(&window, 340., top + 143.);
    let auto = events.borrow_mut().pop().unwrap();
    assert_eq!(auto.0, "row");
    assert_ne!(auto.1, continued.1);

    // Simulate leaving through the bottom edge without touching the desktop.
    let leave = slint::winit_030::winit::event::WindowEvent::CursorLeft {
        device_id: slint::winit_030::winit::event::DeviceId::dummy(),
    };
    scroll.handle(&ui, &leave);
    assert!(ui.get_middle_active());
    scroll.tick_with_pointer(&ui, start + frame * 4, || Some((900, false)));
    draw(&window, "outside", 1180, 760);
    click(&window, p.x, p.y);
    let outside = events.borrow_mut().pop().unwrap();
    assert_eq!(outside.0, "row");
    assert_ne!(outside.1, auto.1);
    // Re-enter at the origin: pause, without consulting the outside sampler.
    scroll.moved(&ui, p);
    scroll.tick_with_pointer(&ui, start + frame * 5, || panic!("cursor inside"));
    draw(&window, "paused", 1180, 760);
    click(&window, p.x, p.y);
    assert_eq!(events.borrow_mut().pop().unwrap(), outside);
    scroll.press(&ui, start);
    assert!(!ui.get_middle_active());
    scroll.release(&ui, start);
    assert!(!ui.get_middle_active());
    scroll.press(&ui, start);
    scroll.release(&ui, start);
    scroll.handle(&ui, &leave);
    scroll.tick_with_pointer(&ui, start + frame, || Some((901, true)));
    assert!(!scroll.timer_running());
    scroll.tick_with_pointer(&ui, start + frame * 2, || panic!("inactive"));
    scroll.moved(&ui, p);
    scroll.press(&ui, start);
    scroll.handle(&ui, &leave);
    scroll.tick_with_pointer(&ui, start + frame, || Some((-32, true)));
    assert!(ui.get_middle_active());
    scroll.tick_with_pointer(&ui, start + frame * 2, || Some((-32, false)));
    assert!(!ui.get_middle_active());
    scroll.moved(&ui, p);
    scroll.press(&ui, start);
    scroll.release(&ui, start);
    ui.set_active_nav(10);
    scroll.tick(&ui, start);
    assert!(!ui.get_middle_active());
    scroll.press(&ui, start);
    scroll.release(&ui, start);
    scroll.handle(
        &ui,
        &slint::winit_030::winit::event::WindowEvent::Focused(false),
    );
    assert!(!ui.get_middle_active());

    assert!(!scroll.timer_running());

    // A mixed set of registrations to exercise bilingual chips, different scopes and disabled state.
    c.desk_reset();
    c.report = sample(12);
    for (i, e) in c.report.entries.iter_mut().enumerate() {
        let (app, verb, scope) = [
            ("7-Zip", "添加到压缩包", "*"),
            ("7-Zip", "解压到当前文件夹", ".zip"),
            ("7-Zip", "打开压缩包", ".7z"),
            ("Git", "在此处打开终端", "Directory"),
            ("Git", "打开图形界面", "Directory"),
            ("Git", "在此处打开终端", "Directory\\Background"),
            ("PowerToys", "批量重命名", "Directory"),
            ("PowerToys", "调整图片大小", "image"),
            ("PowerToys", "批量重命名", "*"),
            ("BandiView", "浏览图片", ".png"),
            ("BandiView", "浏览图片", ".jpg"),
            ("BandiView", "浏览图片", ".webp"),
        ][i];
        e.source_app = app.into();
        e.display_name = verb.into();
        e.target_path = Some(format!(r"Apps\{app}\menu.exe"));
        e.item_type_filter = Some(scope.into());
        if scope == "Directory" {
            e.scope = MenuScope::Directory;
        }
        if scope.ends_with("Background") {
            e.scope = MenuScope::DirectoryBackground;
        }
        if i == 1 || i == 4 {
            e.status = ItemStatus::DisabledByLegacyFlag;
        }
    }
    ui.set_count_all(12);
    ui.set_count_file(8);
    ui.set_count_folder(4);
    c.sync_desk(&ui);
    c.desk_action(&ui, "fold", "product:7-zip");
    c.desk_action(&ui, "fold", "product:git");
    assert_eq!(rows.row_count(), 6);
    draw(&window, "software", 1180, 760);
    c.desk_reset();
    ui.set_active_nav(15);
    c.sync_desk(&ui);
    c.desk_action(&ui, "fold", "caption:浏览图片");
    draw(&window, "cleanup", 1180, 760);
    assert_eq!(ui.get_desk_rows().row_data(0).unwrap().cards.row_count(), 0);
    c.grid_cols = 1;
    c.sync_desk(&ui);
    assert_eq!(ui.get_desk_rows().row_data(1).unwrap().cards.row_count(), 1);
    draw(&window, "small", 760, 520);
    ui.hide().unwrap();
}
