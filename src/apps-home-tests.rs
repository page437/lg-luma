//! The app grid as Home: every app as a card, in four sizes, without widgets or a dock.
use crate::{
    model::{App, AppSorting, Inventory, Preferences, TileShape, TileSize},
    renderer::Draw,
    state::{Direction, Page, Rect, State, Target},
    view,
};

fn state(count: usize, size: TileSize) -> State {
    shaped(count, size, TileShape::Wide)
}

fn shaped(count: usize, size: TileSize, shape: TileShape) -> State {
    let mut state = State::new(Preferences {
        tile_size: size,
        tile_shape: shape,
        show_drawer_app_names: true,
        favorites: Some(vec![]),
        reduced_motion: true,
        ..Default::default()
    });
    state.use_apps_home();
    state.set_inventory(
        Inventory {
            apps: (0..count)
                .map(|i| App::new(&format!("test.app{i:03}"), &format!("App {i:03}")))
                .collect(),
            inputs: vec![],
        },
        None,
    );
    state
}

#[test]
fn every_size_has_its_columns_inside_the_screen_margins() {
    for (size, columns) in TileSize::ALL.into_iter().zip([6, 8, 10, 12]) {
        let grid = state(60, size).grid();
        assert_eq!(grid.columns, columns);
        let right = 84. + (columns - 1) as f32 * grid.pitch_x + grid.width;
        assert!((right - 1836.).abs() < 0.5, "{size:?}: {right}");
        assert!(grid.pitch_y > grid.height + grid.name_top + grid.name_size);
    }
}

#[test]
fn small_cards_show_56_apps_at_once() {
    for size in [TileSize::Small, TileSize::Tiny] {
        let state = state(56, size);
        let grid = state.grid();
        let rows = 56_usize.div_ceil(grid.columns);
        assert!(state.drawer_grid_top() + rows as f32 * grid.pitch_y <= 1080.);
    }
}

#[test]
fn remote_moves_by_row_in_every_size() {
    for size in TileSize::ALL {
        let mut state = state(60, size);
        let columns = state.grid().columns;
        let ids: Vec<_> = state
            .drawer_apps()
            .iter()
            .map(|app| app.id.clone())
            .collect();
        assert_eq!(state.page, Page::Apps);
        state.focus = Target::App(ids[1].clone());
        let _ = state.direction(Direction::Down, &[]);
        assert_eq!(
            state.focus,
            Target::App(ids[1 + columns].clone()),
            "{size:?}"
        );
        let _ = state.direction(Direction::Up, &[]);
        assert_eq!(state.focus, Target::App(ids[1].clone()), "{size:?}");
    }
}

#[test]
fn scene_has_a_card_and_a_name_for_every_app_and_no_dock() {
    let state = state(20, TileSize::Small);
    assert!(state.dock_apps().is_empty());
    let assets = view::Assets {
        root: Default::default(),
        version: "test".into(),
        metrics: Default::default(),
        artwork: crate::app_artwork::Service::new(false),
    };
    let scene = view::scene(&state, &assets, time::OffsetDateTime::UNIX_EPOCH);
    for i in 0..20 {
        let name = format!("App {i:03}");
        let shown = scene
            .draw
            .iter()
            .filter(|draw| matches!(draw, Draw::Text(text, ..) if text.as_str() == name))
            .count();
        assert_eq!(shown, 1, "{name}");
    }
    let cards: Vec<Rect> = scene
        .controls
        .iter()
        .filter(|hit| matches!(hit.target, Target::App(_)))
        .map(|hit| hit.rect)
        .collect();
    assert_eq!(cards.len(), 20);
}

#[test]
fn every_shape_keeps_its_proportions_and_fits_the_screen() {
    for size in TileSize::ALL {
        for shape in TileShape::ALL {
            let grid = shaped(60, size, shape).grid();
            assert!((grid.height / grid.width - shape.aspect()).abs() < 0.001);
            let right = 84. + (grid.columns - 1) as f32 * grid.pitch_x + grid.width;
            assert!((right - 1836.).abs() < 0.5, "{size:?} {shape:?}");
            assert!(shape.radius(grid.width.min(grid.height)) * 2. <= grid.width + 0.01);
        }
    }
    assert_eq!(TileShape::Circle.radius(100.), 50.);
    let lg = shaped(60, TileSize::Small, TileShape::Lg).grid();
    assert!((lg.width - 111.).abs() < 0.5 && (lg.pitch_x - 126.).abs() < 0.5);
}

#[test]
fn small_cards_of_every_shape_show_58_apps_at_once() {
    for shape in TileShape::ALL {
        let state = shaped(58, TileSize::Small, shape);
        let grid = state.grid();
        let rows = 58_usize.div_ceil(grid.columns);
        let bottom = state.drawer_grid_top() + rows as f32 * grid.pitch_y;
        assert!(bottom <= 1080., "{shape:?}: {bottom}");
    }
}

#[test]
fn app_options_offer_no_favorites_without_a_dock() {
    let mut state = state(12, TileSize::Small);
    let id = "test.app003".to_string();
    state.preferences.favorites = Some(vec![id.clone()]);
    state.overlay = Some(crate::state::Overlay::Options {
        id: id.clone(),
        restore: Target::App(id),
    });
    state.focus = Target::OpenApp;
    let scene = super::scene(&state);
    let targets: Vec<_> = scene.controls.iter().map(|c| c.target.clone()).collect();
    assert!(targets.contains(&Target::OpenApp) && targets.contains(&Target::Option(1)));
    assert!(!targets.contains(&Target::Option(0)) && !targets.contains(&Target::MoveApp));
    let panel = scene.modal.unwrap();
    let last = scene.controls.last().unwrap().rect;
    assert!((panel.y + panel.h - last.y - last.h - 16.).abs() < 1.);
}

#[test]
fn order_follows_usage_or_the_alphabet_and_never_favorites() {
    let brands = [
        ("netflix", "Netflix"),
        ("com.apple.appletv", "Apple TV"),
        ("com.example.radio", "Radio"),
        ("com.example.chess", "Chess"),
    ];
    // None used to pin the built-in brands first; a list saved by an older version is ignored too.
    for favorites in [None, Some(vec!["netflix".to_string()])] {
        let mut state = State::new(Preferences {
            favorites,
            app_sorting: AppSorting::Usage,
            app_launch_counts: [("com.example.radio".to_string(), 3)].into(),
            reduced_motion: true,
            ..Default::default()
        });
        state.use_apps_home();
        state.set_inventory(
            Inventory {
                apps: brands.iter().map(|(id, name)| App::new(id, name)).collect(),
                inputs: vec![],
            },
            None,
        );
        let titles = |state: &State| -> Vec<String> {
            state
                .drawer_apps()
                .iter()
                .map(|app| app.title.clone())
                .collect()
        };
        assert_eq!(titles(&state), ["Radio", "Apple TV", "Chess", "Netflix"]);
        state.preferences.app_sorting = AppSorting::Alphabetical;
        assert_eq!(titles(&state), ["Apple TV", "Chess", "Netflix", "Radio"]);
        assert!(state.favorite_ids().is_empty());
    }
}

#[test]
fn the_webos_skin_is_chosen_in_general_and_draws_no_glass() {
    use crate::{
        model::Skin,
        state::{Effect, SKIN_SETTING, Subpage},
    };
    let mut state = state(30, TileSize::Small);
    let assets = view::Assets {
        root: Default::default(),
        version: String::new(),
        metrics: Default::default(),
        artwork: crate::app_artwork::Service::new(false),
    };
    let glass = |state: &State| {
        view::scene(state, &assets, time::OffsetDateTime::UNIX_EPOCH)
            .draw
            .iter()
            .filter(|draw| matches!(draw, Draw::Glass(..)))
            .count()
    };
    assert!(glass(&state) > 0);
    state.open(2);
    state.focus = Target::Setting(SKIN_SETTING);
    let _ = state.activate();
    assert_eq!(state.subpage, Some(Subpage::Skin));
    assert_eq!(state.focus, Target::Choice(0));
    state.focus = Target::Choice(1);
    assert!(state.activate().contains(&Effect::Save));
    assert_eq!(state.preferences.skin, Skin::Webos);
    assert_eq!(state.focus, Target::Setting(SKIN_SETTING));
    for section in 0..crate::state::SECTION_COUNT {
        state.section = section;
        assert_eq!(glass(&state), 0, "section {section}");
    }
    state.open(1);
    assert_eq!(glass(&state), 0);
}

#[test]
fn a_tile_edge_recolors_cards_without_adding_draws() {
    use crate::model::TileEdge;
    let mut state = shaped(40, TileSize::Small, TileShape::Rounded);
    let assets = view::Assets {
        root: Default::default(),
        version: "test".into(),
        metrics: Default::default(),
        artwork: crate::app_artwork::Service::new(false),
    };
    let edge_scene = |state: &State| view::scene(state, &assets, time::OffsetDateTime::UNIX_EPOCH);
    let plain = edge_scene(&state).draw.len();
    for edge in &TileEdge::ALL[1..] {
        state.preferences.tile_edge = *edge;
        let draw = edge_scene(&state).draw;
        assert_eq!(draw.len(), plain);
        let edges = draw
            .iter()
            .filter(|draw| {
                matches!(draw, Draw::Shape(_, _, width, color)
                    if (1.1..=2.).contains(width) && color[3] > 0.4)
            })
            .count();
        assert!(edges > 20, "{edge:?}: {edges}");
    }
}
