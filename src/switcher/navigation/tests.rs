use super::*;
use crate::{
    model::{InputMode, demo_inventory},
    platform::quick::{
        Command,
        Control::{Brightness, Picture, Sleep, Sound},
        Snapshot,
    },
    switcher::advanced::Section,
};

fn apps() -> Vec<App> {
    crate::recents::demo().into_iter().map(|e| e.app).collect()
}

#[test]
fn switcher_opens_with_the_saved_style_but_remote_previews_only_last_one_session() {
    let legacy: Preferences = serde_json::from_str("{}").unwrap();
    assert_eq!(Dock::new(&legacy).style, Style::TvOs);
    for (saved, value) in [
        (Style::TvOs, "tvos"),
        (Style::Wings, "wings"),
        (Style::CoverFlow, "cover_flow"),
    ] {
        let prefs: Preferences = serde_json::from_value(serde_json::json!({
            "switcher_style": value,
        }))
        .unwrap();
        let mut dock = Dock::new(&prefs);
        dock.set_history(Ok(apps()));
        assert_eq!(dock.style, saved);
        dock.key(Keycode::Right, false);
        dock.animate(1.);
        for (key, preview) in [
            (Keycode::Num3, Style::CoverFlow),
            (Keycode::Num2, Style::Wings),
        ] {
            dock.key(key, false);
            assert_eq!(dock.style, preview);
            dock.set_inputs(Ok(demo_inventory().inputs));
            dock.key(Keycode::Num1, false);
            assert_eq!(dock.style, preview);
            assert!(dock.close_picker());
            assert_eq!(dock.recents.selected, 1);
        }
        assert_eq!(Dock::new(&prefs).style, saved);
        assert_eq!(
            serde_json::to_value(&prefs).unwrap()["switcher_style"],
            value
        );
    }
}

#[test]
fn first_recent_launches_and_every_card_can_be_removed_including_the_last() {
    let prefs = Preferences::default();
    let mut dock = Dock::new(&prefs);
    assert!(dock.activate().is_none());
    dock.set_history(Ok(apps()));
    assert!(matches!(dock.activate(), Some(Action::Recent(id)) if id == "netflix"));
    while !dock.apps.is_empty() {
        let first = dock.apps[0].id.clone();
        assert!(matches!(dock.key(Keycode::Up,false), Some(Action::Close(id)) if id == first));
        // No optimistic changes on service failure or while waiting for confirmation.
        assert!(matches!(dock.activate(), Some(Action::Recent(id)) if id == first));
        dock.dismiss();
        dock.animate(0.5);
        assert_eq!(dock.apps[0].id, first);
        dock.animate(1.);
        assert!(dock.apps.iter().all(|app| app.id != first));
    }
    assert_eq!(dock.recents.status, "No recent apps");
    assert!(dock.activate().is_none());
    assert!(dock.key(Keycode::Up, false).is_none());
    assert!(dock.picker.is_none());
}

#[test]
fn up_and_down_browse_only_visible_inputs_without_leaking_into_app_removal() {
    let mut inputs = demo_inventory().inputs;
    let mut prefs = Preferences {
        reduced_motion: true,
        ..Default::default()
    };
    prefs
        .input_modes
        .insert(inputs[0].id.clone(), InputMode::Off);
    prefs
        .input_modes
        .insert(inputs[2].id.clone(), InputMode::On);
    inputs[0].signal = Some(true);
    inputs[1].signal = Some(false);
    let mut dock = Dock::new(&prefs);
    dock.set_history(Ok(apps()));
    dock.key(Keycode::Right, false);
    dock.key(Keycode::Right, true);
    dock.animate(1.);
    let before = dock.recents.position;
    let app = dock.apps[2].id.clone();
    assert!(dock.key(Keycode::Down, false).is_none());
    assert_eq!(dock.menu.focus, Focus::Inputs);
    assert!(dock.loading.is_some());
    assert!(dock.activate().is_none());
    assert!(!dock.animate_picker());
    assert_eq!(dock.picker_progress, 1.);
    assert!(dock.key(Keycode::Down, true).is_none());
    dock.set_inputs(Ok(inputs));
    assert_eq!(dock.picker.as_ref().unwrap().inputs.len(), 2);
    // Holding the opening Down must not skip the first visible input, even
    // when its inventory arrives in the middle of the hold.
    assert!(dock.key(Keycode::Down, true).is_none());
    assert!(matches!(dock.activate(), Some(Action::Input(i)) if i.port == "HDMI 2"));
    assert!(dock.key(Keycode::Down, false).is_none());
    assert!(matches!(dock.activate(), Some(Action::Input(i)) if i.port == "HDMI 3"));
    assert!(dock.key(Keycode::Down, true).is_none());
    assert_eq!(dock.menu.focus, Focus::Value(Brightness));
    assert!(dock.activate().is_none());
    assert!(dock.key(Keycode::Return, false).is_none());
    assert!(dock.key(Keycode::Up, false).is_none());
    assert_eq!(dock.menu.focus, Focus::Inputs);
    assert!(
        matches!(dock.key(Keycode::Return, false), Some(Action::Input(i)) if i.port == "HDMI 3")
    );
    assert!(dock.key(Keycode::Up, false).is_none());
    assert!(dock.key(Keycode::Up, true).is_none());
    assert!(dock.key(Keycode::Return, true).is_none());
    assert!(matches!(dock.activate(), Some(Action::Input(i)) if i.port == "HDMI 2"));
    assert!(dock.back());
    assert!(dock.visible_picker().is_none());
    assert_eq!(dock.recents.position, before);
    assert!(matches!(dock.activate(),Some(Action::Recent(id)) if id==app));
    assert!(!dock.animate_picker());
    assert_eq!(dock.picker_progress, 0.);
}

#[test]
fn signal_first_scrolling_and_hover_use_indices_after_filtering() {
    let mut prefs = Preferences::default();
    let mut inputs = vec![demo_inventory().inputs.remove(0); 10];
    for (i, input) in inputs.iter_mut().enumerate() {
        input.id = format!("source.{i}");
        input.signal = Some(i == 0 || i == 8);
    }
    prefs
        .input_modes
        .insert(inputs[0].id.clone(), InputMode::Off);
    let mut dock = Dock::new(&prefs);
    dock.open_quick();
    dock.set_inputs(Ok(inputs));
    let window = |dock: &Dock<'_>| {
        let p = dock.picker.as_ref().unwrap();
        (p.selected, p.first)
    };
    assert_eq!(VISIBLE_INPUTS, 4);
    assert_eq!(window(&dock), (7, 4));
    assert!(matches!(dock.activate(), Some(Action::Input(i)) if i.id == "source.8"));
    assert!(!dock.focus(2, false));
    assert!(!dock.focus(8, false));
    assert!(!dock.focus(3, false));
    assert!(dock.focus(4, false));
    assert_eq!(window(&dock), (4, 4));
    dock.step(-1);
    assert_eq!(window(&dock), (3, 3));
    assert!(dock.key(Keycode::Up, false).is_none());
    assert!(dock.key(Keycode::Up, true).is_none());
    assert!(dock.key(Keycode::Up, true).is_none());
    assert_eq!(window(&dock), (0, 0));
    assert!(matches!(dock.activate(), Some(Action::Input(i)) if i.id == "source.1"));
    for index in 1_usize..=8 {
        assert!(dock.key(Keycode::Down, index > 1).is_none());
        assert_eq!(
            window(&dock),
            (index, (index + 1).saturating_sub(VISIBLE_INPUTS))
        );
    }
    assert!(dock.key(Keycode::Down, true).is_none());
    assert_eq!(dock.menu.focus, Focus::Value(Brightness));
    assert!(dock.activate().is_none());
    assert!(dock.key(Keycode::Up, false).is_none());
    assert_eq!(window(&dock), (8, 5));
    assert!(matches!(dock.activate(), Some(Action::Input(i)) if i.id == "source.9"));
}

#[test]
fn horizontal_close_and_held_repeats_preserve_pointer_focus_and_scroll() {
    let prefs = Preferences::default();
    for key in [Keycode::Left, Keycode::Right] {
        let mut dock = Dock::new(&prefs);
        dock.set_history(Ok(apps()));
        dock.focus(2, true);
        dock.animate(1.);
        dock.focus(3, false);
        assert!(dock.key(Keycode::Down, false).is_none());
        dock.set_inputs(Ok(demo_inventory().inputs));
        assert_eq!(dock.menu.focus, Focus::Inputs);
        assert!(dock.key(key, true).is_none());
        assert!(dock.picker.is_some());
        assert!(dock.key(key, false).is_none());
        assert!(dock.picker.is_none());
        assert!(dock.key(key, true).is_none());
        assert!(dock.key(Keycode::Up, true).is_none());
        assert!(dock.key(Keycode::Down, true).is_none());
        assert!(dock.picker.is_none());
        assert_eq!(dock.recents.selected, 3);
        assert_eq!((dock.recents.position, dock.recents.target), (2., 2.));
        dock.key(key, false);
        assert_eq!(
            dock.recents.selected,
            if key == Keycode::Left { 2 } else { 4 }
        );
    }
}

#[test]
fn late_app_focus_animates_independently_behind_the_picker() {
    let prefs = Preferences::default();
    let mut dock = Dock::new(&prefs);
    dock.style = Style::Wings;
    dock.set_inputs(Ok(demo_inventory().inputs));
    dock.set_history(Ok(apps()));
    dock.focus_recent(2, true);
    dock.animate(0.25);
    let started = dock.focused_at;
    dock.step(1);
    assert_eq!(dock.focused_at, started);
    assert_eq!(dock.recents.position, 2. * Style::Wings.progress(0.25));
    dock.animate(1.);
    assert_eq!(dock.recents.position, 2.);
    assert!(matches!(dock.activate(), Some(Action::Input(i)) if i.port == "HDMI 2"));
    dock.close_picker();
    assert!(matches!(dock.activate(), Some(Action::Recent(id)) if id == "amazon"));
}

#[test]
fn fading_list_cannot_be_clicked_or_reused_after_reopening() {
    let prefs = Preferences::default();
    let mut dock = Dock::new(&prefs);
    dock.reveal = 1.;
    dock.set_history(Ok(apps()));
    dock.set_inputs(Ok(demo_inventory().inputs));
    assert!(!dock.animate_picker());
    assert!(dock.pointer_ready());
    assert!(dock.close_picker());
    assert!(dock.picker.is_none());
    assert!(dock.visible_picker().is_some());
    assert!(!dock.pointer_ready());
    assert!(matches!(dock.activate(), Some(Action::Recent(_))));

    // The first opening's unfinished read must never refill the new list.
    let (tx, rx) = mpsc::channel();
    dock.loading = Some(rx);
    dock.open_quick();
    assert!(!dock.pointer_ready());
    assert!(dock.visible_picker().unwrap().inputs.is_empty());
    tx.send(Ok(demo_inventory().inputs)).unwrap();
    assert!(!dock.poll_inputs());
    assert!(dock.loading.is_some());
    assert_eq!(dock.menu.focus, Focus::Inputs);
    assert!(dock.picker.as_ref().unwrap().inputs.is_empty());
    assert!(dock.activate().is_none());
    assert!(dock.key(Keycode::Return, false).is_none());
    assert!(dock.back());
    dock.picker_transition = Some((Instant::now() - std::time::Duration::from_secs(1), 1.));
    assert!(!dock.animate_picker());
    assert!(dock.visible_picker().is_none());
    assert!(dock.pointer_ready());
}

#[test]
fn missing_rows_and_late_history_never_select_a_hidden_or_placeholder_card() {
    let prefs = Preferences::default();
    for history in [Ok(vec![]), Err("missing".to_owned())] {
        let mut dock = Dock::new(&prefs);
        dock.set_history(history);
        dock.step(1);
        dock.animate(1.);
        assert!(dock.activate().is_none());
        for inputs in [Ok(vec![]), Err("missing".to_owned())] {
            assert!(dock.key(Keycode::Down, false).is_none());
            assert_eq!(dock.menu.focus, Focus::Inputs);
            dock.set_inputs(inputs);
            assert_eq!(dock.menu.focus, Focus::Value(Brightness));
            assert!(dock.activate().is_none());
            assert!(!dock.picker.as_ref().unwrap().status.is_empty());
            assert!(dock.key(Keycode::Up, false).is_none());
            assert_eq!(dock.menu.focus, Focus::Advanced);
            assert!(dock.back());
            assert!(dock.picker.is_none());
        }
        assert!(!dock.back());
    }
    let mut dock = Dock::new(&prefs);
    dock.set_inputs(Ok(demo_inventory().inputs));
    dock.step(1);
    dock.set_history(Ok(apps()));
    assert!(matches!(dock.activate(),Some(Action::Input(i)) if i.port=="HDMI 2"));
    assert!(dock.close_picker());
    assert!(matches!(dock.activate(),Some(Action::Recent(id)) if id=="netflix"));
}

#[test]
fn fresh_down_not_left_opens_quick_settings_even_after_removing_the_last_app() {
    let prefs = Preferences::default();
    let mut dock = Dock::new(&prefs);
    dock.set_history(Ok(apps()));
    dock.key(Keycode::Right, false);
    dock.key(Keycode::Left, false);
    for empty in [false, true] {
        if empty {
            dock.apps.truncate(1);
            dock.dismiss();
            dock.animate(1.);
        }
        for (key, repeat) in [
            (Keycode::Left, true),
            (Keycode::Left, false),
            (Keycode::Down, true),
        ] {
            assert!(dock.key(key, repeat).is_none());
            assert_eq!(dock.recents.selected, 0);
            assert!(dock.picker.is_none());
        }
        assert!(dock.key(Keycode::Down, false).is_none());
        assert!(dock.picker.is_some());
        assert_eq!(dock.menu.focus, Focus::Inputs);
        assert!(dock.key(Keycode::Return, false).is_none());
        dock.set_inputs(Ok(demo_inventory().inputs));
        assert!(matches!(dock.activate(), Some(Action::Input(_))));
        assert!(dock.back());
        assert!(dock.picker.is_none());
        if empty {
            assert!(dock.activate().is_none());
        } else {
            assert!(matches!(dock.activate(), Some(Action::Recent(id)) if id == "netflix"));
        }
    }
}

#[test]
fn hidden_inputs_fall_back_to_the_first_supported_adjustment_or_advanced() {
    let mut prefs = Preferences::default();
    let inputs = demo_inventory().inputs;
    for input in &inputs {
        prefs.input_modes.insert(input.id.clone(), InputMode::Off);
    }
    for (controls, expected) in [
        (vec![Sound, Sleep], Focus::Value(Sound)),
        (vec![], Focus::Advanced),
    ] {
        let mut dock = Dock::new(&prefs);
        dock.open_quick();
        dock.menu.values = Snapshot::demo_controls(&controls);
        dock.set_inputs(Ok(inputs.clone()));
        assert!(dock.picker.as_ref().unwrap().inputs.is_empty());
        assert_eq!(dock.menu.focus, expected);
        assert!(dock.activate().is_none());
        if expected != Focus::Advanced {
            assert!(dock.key(Keycode::Up, false).is_none());
            assert_eq!(dock.menu.focus, Focus::Advanced);
        }
        assert!(dock.key(Keycode::Return, false).is_none());
        assert_eq!(dock.menu.section(), Some(Section::Picture));
    }
}

#[test]
fn back_dismisses_direct_settings_even_before_inputs_arrive() {
    use crate::switcher::Destination;
    let prefs = Preferences::default();
    for destination in [Destination::Quick, Destination::Advanced] {
        let mut dock = Dock::new(&prefs);
        dock.open_settings(destination);
        assert!(!dock.back());
        assert!(dock.root.is_none());
        assert!(dock.picker.is_some(), "do not transition to the shelf");
    }
}

#[test]
fn outside_clicks_and_horizontal_back_respect_the_direct_entry_point() {
    use crate::switcher::Destination;
    let prefs = Preferences::default();
    for destination in [Destination::Quick, Destination::Advanced] {
        for pointer in [true, false] {
            let mut dock = Dock::new(&prefs);
            dock.open_settings(destination);
            dock.set_inputs(Ok(demo_inventory().inputs));
            if pointer {
                dock.pointer(1800., 500., false);
                assert_eq!(dock.root, Some(destination));
                assert!(dock.pointer(1800., 500., true).1.is_none());
            } else {
                assert!(dock.key(Keycode::Left, false).is_none());
            }
            assert!(dock.root.is_none());
        }
    }
}

#[test]
fn direct_quick_keeps_choices_and_nested_advanced_above_its_root() {
    use crate::switcher::Destination;
    let prefs = Preferences::default();
    let mut d = Dock::new(&prefs);
    d.open_settings(Destination::Quick);
    d.set_inputs(Ok(vec![]));
    d.key(Keycode::Down, false);
    d.key(Keycode::Return, false);
    assert!(d.menu.choice.is_some());
    assert!(d.back());
    assert!(d.menu.choice.is_none());
    d.key(Keycode::Up, false);
    d.key(Keycode::Up, false);
    d.key(Keycode::Return, false);
    assert_eq!(d.menu.section(), Some(Section::Picture));
    assert!(d.back());
    assert_eq!(d.menu.section(), None);
    assert_eq!(d.menu.focus, Focus::Advanced);
    assert!(!d.back());
}

#[test]
fn quick_controls_keep_modes_unmodified_until_ok_and_back_returns_one_level() {
    let prefs = Preferences {
        reduced_motion: true,
        ..Default::default()
    };
    let mut dock = Dock::new(&prefs);
    dock.set_history(Ok(apps()));
    assert!(dock.key(Keycode::Down, false).is_none());
    dock.set_inputs(Ok(vec![]));
    assert!(!dock.animate_picker());
    assert_eq!(dock.picker_progress, 1.);
    assert_eq!(dock.menu.focus, Focus::Value(Brightness));
    dock.key(Keycode::Left, true);
    assert_eq!(dock.menu.values.value(Brightness), Some("80"));
    assert!(dock.key(Keycode::Return, false).is_none());
    dock.key(Keycode::Right, false);
    dock.key(Keycode::Right, true);
    assert_eq!(dock.menu.values.value(Brightness), Some("86"));
    for c in [Picture, Sound, Sleep] {
        dock.key(Keycode::Down, false);
        assert_eq!(dock.menu.focus, Focus::Value(c));
        let before = dock.menu.index(c);
        dock.key(Keycode::Right, false);
        assert_eq!(dock.menu.choice, before);
        for i in 0..20 {
            assert!(dock.key(Keycode::Down, i > 0).is_none());
        }
        let last = dock.menu.values.choices(c).len() - 1;
        assert_eq!(dock.menu.choice, Some(last));
        assert!(last < dock.menu.first + crate::switcher::quick::OPTIONS);
        assert_eq!(dock.menu.index(c), before);
        assert!(dock.back());
        assert_eq!(dock.menu.focus, Focus::Value(c));
        assert!(dock.menu.choice.is_none());
        dock.key(Keycode::Return, false);
        dock.step(1);
        dock.key(Keycode::Return, true);
        assert_eq!(dock.menu.index(c), before);
        dock.key(Keycode::Return, false);
        assert_eq!(dock.menu.index(c), before.map(|i| i + 1));
    }
    dock.key(Keycode::Down, false);
    assert_eq!(dock.menu.focus, Focus::Bluetooth);
    assert!(dock.key(Keycode::Return, false).is_none());
    assert_eq!(dock.menu.section(), Some(Section::Bluetooth));
    assert!(dock.back());
    assert_eq!(dock.menu.focus, Focus::Bluetooth);
    dock.key(Keycode::Down, false);
    assert!(dock.key(Keycode::Return, true).is_none());
    assert!(matches!(
        dock.key(Keycode::Return, false),
        Some(Action::Tv(Command::ScreenOff))
    ));
    assert_eq!(dock.menu.focus, Focus::ScreenOff);
    assert!(dock.key(Keycode::Down, false).is_none());
    assert!(!dock.animate_picker());
    assert_eq!(dock.menu.expansion, 1.);
    assert_eq!(dock.menu.section(), Some(Section::Picture));
    assert!(dock.menu.panel.as_ref().unwrap().row.is_none());
    assert!(dock.back());
    assert!(dock.menu.panel.is_none());
    assert_eq!(dock.menu.focus, Focus::ScreenOff);
    assert!(dock.back());
    assert!(!dock.back());
    assert!(matches!(dock.activate(),Some(Action::Recent(id)) if id=="netflix"));
}

#[test]
fn down_expands_once_and_back_collapses_to_the_originating_control() {
    let prefs = Preferences::default();
    let mut d = Dock::new(&prefs);
    d.reveal = 1.;
    assert!(d.key(Keycode::Down, false).is_none());
    d.set_inputs(Ok(demo_inventory().inputs));
    d.picker_transition = None;
    d.animate_picker();
    assert!(d.key(Keycode::Down, false).is_none());
    assert!(matches!(d.activate(), Some(Action::Input(i)) if i.port == "HDMI 2"));
    for focus in [
        Focus::Value(Brightness),
        Focus::Value(Picture),
        Focus::Value(Sound),
        Focus::Value(Sleep),
        Focus::Bluetooth,
        Focus::ScreenOff,
    ] {
        assert!(d.key(Keycode::Down, true).is_none());
        assert_eq!(d.menu.focus, focus);
        assert!(d.activate().is_none());
        assert!(d.menu.panel.is_none());
    }
    for _ in 0..4 {
        assert!(d.key(Keycode::Down, true).is_none());
        assert_eq!(d.menu.section(), Some(Section::Picture));
    }
    assert!(!d.pointer_ready());
    let past = Instant::now() - std::time::Duration::from_secs(1);
    d.menu.resize = Some((past, 0.));
    assert!(!d.animate_picker());
    assert!(d.pointer_ready());
    assert_eq!(d.menu.expansion, 1.);
    d.key(Keycode::Down, false);
    d.key(Keycode::Down, true);
    assert_eq!(d.menu.section(), Some(Section::Network));
    assert!(d.menu.resize.is_none());
    assert!(d.back());
    assert_eq!(d.menu.focus, Focus::ScreenOff);
    assert!(!d.pointer_ready());
    d.menu.resize = Some((past, 1.));
    assert!(!d.animate_picker());
    assert_eq!(d.menu.expansion, 0.);
    assert!(d.pointer_ready());
    d.step(1); // One wheel step past Screen off also expands without OK.
    assert_eq!(d.menu.section(), Some(Section::Picture));
    assert!(d.back());
    assert!(!d.animate_picker());
    assert!(d.pointer_ready());
}

#[test]
fn up_while_loading_reaches_advanced_and_late_inputs_cannot_steal_focus() {
    let prefs = Preferences::default();
    let mut dock = Dock::new(&prefs);
    dock.set_history(Ok(apps()));
    assert!(dock.key(Keycode::Down, false).is_none());
    let (tx, rx) = mpsc::channel();
    dock.loading = Some(rx);
    assert!(dock.key(Keycode::Up, false).is_none());
    assert_eq!(dock.menu.focus, Focus::Advanced);
    assert!(dock.key(Keycode::Return, true).is_none());
    assert!(dock.menu.panel.is_none());
    assert!(dock.key(Keycode::Return, false).is_none());
    assert_eq!(dock.menu.section(), Some(Section::Picture));
    tx.send(Ok(demo_inventory().inputs)).unwrap();
    assert!(dock.poll_inputs());
    assert!(dock.loading.is_none());
    assert_eq!(dock.menu.section(), Some(Section::Picture));
    assert!(dock.activate().is_none());
    assert!(dock.back());
    assert_eq!(dock.menu.focus, Focus::Advanced);
    assert!(dock.activate().is_none());
    assert!(dock.back());
    assert!(matches!(dock.activate(), Some(Action::Recent(id)) if id == "netflix"));
}

#[test]
fn recent_row_excludes_only_exact_physical_port_ids() {
    assert_eq!(
        platform::physical_port("com.webos.app.hdmi1"),
        Some(("HDMI", 1))
    );
    assert_eq!(
        platform::physical_port("com.webos.app.externalinput.av2"),
        Some(("AV", 2))
    );
    for id in [
        "com.webos.app.hdmi01",
        "com.webos.app.hdmi0",
        "com.webos.app.hdmi1.tools",
        "com.webos.app.hdmi100",
        "com.webos.app.livetv",
    ] {
        assert!(platform::physical_port(id).is_none());
    }
}

#[test]
fn the_menu_beside_the_apps_opens_with_left_and_returns_with_right_or_back() {
    let prefs = Preferences::default();
    let mut d = Dock::new(&prefs);
    d.reveal = 1.;
    d.show_beside();
    assert!(!d.animate_picker(), "no transition: both are there at once");
    d.set_inputs(Ok(demo_inventory().inputs));
    d.set_history(Ok(apps()));
    // The menu is visible, but the apps answer.
    assert!(d.picker.is_none() && d.visible_picker().is_some());
    assert_eq!(d.menu.focus, Focus::Apps);
    assert!(matches!(d.activate(), Some(Action::Recent(id)) if id == "netflix"));
    d.key(Keycode::Right, false);
    d.key(Keycode::Left, false);
    assert_eq!(d.recents.selected, 0);
    assert!(d.picker.is_none(), "Left first returns to the first app");
    d.key(Keycode::Left, true);
    assert!(d.picker.is_none(), "holding Left stops there");
    for (enter, leave) in [(Keycode::Left, Some(Keycode::Right)), (Keycode::Down, None)] {
        d.key(enter, false);
        if enter == Keycode::Left {
            assert_eq!(d.menu.focus, Focus::ScreenOff);
            assert!(d.activate().is_none());
        } else {
            assert_eq!(d.menu.focus, Focus::Inputs);
            assert!(matches!(d.activate(), Some(Action::Input(_))));
        }
        d.key(Keycode::Left, false);
        assert!(d.picker.is_some(), "nothing is to the left of the menu");
        match leave {
            Some(key) => assert!(d.key(key, false).is_none()),
            None => assert!(d.back()),
        }
        assert_eq!(d.menu.focus, Focus::Apps);
        assert!(d.visible_picker().is_some());
        assert_eq!(d.picker_progress, 1.);
        d.key(Keycode::Right, true);
        assert_eq!(d.recents.selected, 0, "a held key does not run on");
    }
    // Back leaves the advanced panel for the apps too, from a category or a setting in it.
    for inside in [false, true] {
        d.key(Keycode::Down, false);
        d.key(Keycode::Up, false);
        d.key(Keycode::Return, false);
        assert_eq!(d.menu.section(), Some(Section::Picture));
        if inside {
            d.key(Keycode::Right, false);
            d.key(Keycode::Return, false);
            assert!(d.menu.panel.as_ref().unwrap().draft.is_some());
            assert!(d.back(), "first cancels the open choice");
            assert!(d.menu.panel.as_ref().unwrap().row.is_some());
            d.key(Keycode::Left, false);
            assert!(d.menu.panel.as_ref().unwrap().row.is_none());
            d.key(Keycode::Right, false);
        }
        assert!(d.back());
        assert!(d.picker.is_none() && d.menu.panel.is_none());
        assert_eq!(d.menu.focus, Focus::Apps);
        assert!(d.visible_picker().is_some());
    }
    assert!(!d.back(), "Back on the apps closes everything");
    assert!(d.root.is_none());
}

#[test]
fn the_menu_beside_the_apps_works_without_apps_or_inputs_and_late_replies_keep_the_focus() {
    let prefs = Preferences::default();
    let mut d = Dock::new(&prefs);
    d.show_beside();
    let (tx, rx) = mpsc::channel();
    d.loading = Some(rx);
    d.set_history(Ok(vec![]));
    tx.send(Ok(demo_inventory().inputs)).unwrap();
    assert!(d.poll_inputs());
    assert_eq!(d.menu.focus, Focus::Apps);
    assert!(d.picker.is_none());
    d.set_inputs(Ok(vec![]));
    d.key(Keycode::Left, false);
    assert_eq!(d.menu.focus, Focus::ScreenOff);
    // Right goes back to the apps and leaves the brightness alone.
    let brightness = d.menu.index(Brightness);
    d.key(Keycode::Right, false);
    assert_eq!(d.menu.focus, Focus::Apps);
    assert_eq!(d.menu.index(Brightness), brightness);
    d.key(Keycode::Down, false);
    assert_eq!(d.menu.focus, Focus::Value(Brightness));
    assert!(d.back());
    // A second press of a quick settings key enters the visible menu.
    d.open_settings(crate::switcher::Destination::Quick);
    assert!(d.picker.is_some());
    assert_eq!(d.root, Some(crate::switcher::Destination::Switcher));
}

#[test]
fn the_pointer_crosses_between_the_menu_and_the_apps_beside_it() {
    let prefs = Preferences {
        reduced_motion: true,
        ..Default::default()
    };
    let mut d = Dock::new(&prefs);
    d.reveal = 1.;
    d.show_beside();
    d.set_inputs(Ok(demo_inventory().inputs));
    d.set_history(Ok(apps()));
    d.animate(1.);
    let app = (1070..1862)
        .step_by(4)
        .map(|x| x as f32)
        .find(|x| d.hit(*x, 948.) == Some(1))
        .unwrap();
    assert!(d.pointer(300., 500., false).0);
    assert!(d.picker.is_some());
    assert!(matches!(d.menu.focus, Focus::Value(_)));
    assert!(d.pointer(app, 948., false).0);
    assert_eq!(d.menu.focus, Focus::Apps);
    assert_eq!(d.recents.selected, 1);
    assert!(d.pointer(300., 500., false).0);
    let (_, action) = d.pointer(app, 948., true);
    assert!(matches!(action, Some(Action::Recent(id)) if id == d.apps[1].id));
}

#[test]
fn the_apps_never_reach_the_menu_beside_them_and_the_clock_hides_over_the_launcher() {
    let prefs = Preferences {
        switcher_clock: true,
        ..Default::default()
    };
    for (over_home, count) in [(false, 1), (false, 40), (true, 1), (true, 40)] {
        for style in Style::ALL {
            let mut d = Dock::new(&prefs);
            d.style = style;
            d.over_home = over_home;
            d.reveal = 1.;
            d.show_beside();
            d.set_inputs(Ok(demo_inventory().inputs));
            let list = apps().into_iter().cycle().take(count).collect::<Vec<_>>();
            d.set_history(Ok(list));
            assert_eq!(d.clock(), !over_home);
            for index in [0, count / 2, count - 1] {
                d.focus_recent(index, true);
                d.animate(1.);
                assert_eq!(d.recents.selected, index, "every app stays reachable");
                assert!((0..1070).all(|x| d.hit(x as f32, 948.).is_none()));
                assert!((1070..1862).any(|x| d.hit(x as f32, 948.) == Some(index)));
            }
        }
    }
}

#[test]
fn another_up_at_the_top_of_the_advanced_panel_closes_it_again() {
    use crate::switcher::Destination;
    let prefs = Preferences::default();
    let mut d = Dock::new(&prefs);
    d.show_beside();
    d.set_inputs(Ok(demo_inventory().inputs));
    d.set_history(Ok(apps()));
    d.key(Keycode::Down, false);
    d.key(Keycode::Up, false);
    d.key(Keycode::Down, false);
    assert_eq!(d.menu.section(), Some(Section::Picture));
    d.key(Keycode::Down, false);
    assert_ne!(d.menu.section(), Some(Section::Picture));
    d.key(Keycode::Up, false);
    d.key(Keycode::Up, true);
    assert_eq!(
        d.menu.section(),
        Some(Section::Picture),
        "a hold stops there"
    );
    d.key(Keycode::Right, false);
    assert!(d.menu.panel.as_ref().unwrap().row.is_some());
    d.key(Keycode::Up, false);
    assert!(d.menu.panel.is_some(), "not from a setting inside");
    d.key(Keycode::Left, false);
    d.key(Keycode::Up, false);
    assert!(d.menu.panel.is_none());
    assert_eq!(d.menu.focus, Focus::Advanced);
    assert!(d.picker.is_some() && d.root.is_some());
    // Opened directly there is no smaller menu to return to.
    let mut d = Dock::new(&prefs);
    d.open_settings(Destination::Advanced);
    d.key(Keycode::Up, false);
    assert!(d.menu.panel.is_some() && d.root.is_some());
}

#[test]
fn beside_the_menu_the_row_ends_at_the_margin_without_a_cut_card() {
    let prefs = Preferences::default();
    for style in Style::ALL {
        for count in 1..=12 {
            let mut d = Dock::new(&prefs);
            d.style = style;
            d.reveal = 1.;
            d.show_beside();
            d.set_inputs(Ok(demo_inventory().inputs));
            let list = apps().into_iter().cycle().take(count).collect::<Vec<_>>();
            d.set_history(Ok(list));
            for index in 0..count {
                d.focus_recent(index, true);
                d.animate(1.);
                // As far from the right edge as the menu is from the left one.
                assert!(
                    (d.row_end() - 1860.).abs() < 0.01,
                    "{style:?} {index} of {count}: {}",
                    d.row_end()
                );
                assert!(
                    d.cards_are_whole(),
                    "{style:?}: cut off, {index} of {count}"
                );
            }
        }
    }
}
