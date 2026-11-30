// ============================================================
//  Dependencies
// ============================================================

// Standard
use std::fs;
use std::hint::black_box;
use std::path::PathBuf;

// Internal
use bevy_hui::{
    HuiPlugin,
    prelude::{AssetLoadAdaptor, HtmlNode, HtmlTemplate, VerboseHtmlError, parse_template},
};

// External
use bevy::asset::{Asset, AssetApp, AssetPath, AssetPlugin, Handle};
use bevy::{input::InputPlugin, prelude::*, text::TextPlugin, ui::UiPlugin};

use criterion::{
    BatchSize, BenchmarkGroup, Criterion, Throughput, criterion_group, criterion_main,
    measurement::WallTime,
};

// ============================================================
//  Constants
// ============================================================

// Template instancing settings
const TEMPLATE_INSTANCES: u64 = 40;
const TEMPLATE_TEXT_ROWS: u64 = 20;
const TEMPLATE_TEXT_VALS: &str = "Static row: unchanged text.";

// Bevy instancing options
const FRAME_UPDATES_PER_ITERATION: u64 = 100;

// ============================================================
//   Benchmarks
// ============================================================

// Defines benchmark harness.
criterion_main!(benches);

// Defines benchmark group to be executed by the harness.
criterion_group!(benches, bench_templates);

/// Benchmarks main function
fn bench_templates(criterion: &mut Criterion) {
    // Read the template file
    let (template_path, template_data) = load_template_file("static_rows.html");

    // Template loading
    let mut bench_group = criterion.benchmark_group("template_loading");
    bench_group.throughput(Throughput::Bytes(template_data.len() as u64));
    bench_template_parse_data(&mut bench_group, template_data.as_ref());
    bench_template_parse_file(&mut bench_group, template_path);
    bench_group.finish();

    // Template spawning
    const TOTAL_TEXT_ROWS: u64 = TEMPLATE_INSTANCES * (TEMPLATE_TEXT_ROWS + 1);

    let mut bench_group = criterion.benchmark_group("ui_node_spawning");
    bench_group.throughput(Throughput::Elements(TOTAL_TEXT_ROWS));
    bench_template_bevy_spawn(&mut bench_group, template_data.as_ref());
    bench_analogue_bevy_spawn_minimal(&mut bench_group);
    bench_group.finish();

    // Template update data
    let (_, static_template_data) = load_template_file("static_rows.html");
    let (_, root_expression_template_data) = load_template_file("root_expression_rows.html");

    let mut frame_group = criterion.benchmark_group("per_frame_updates");
    frame_group.throughput(Throughput::Elements(FRAME_UPDATES_PER_ITERATION));
    bench_analogue_bevy_spawn_optimal(&mut frame_group);
    bench_template_frame_updates(
        &mut frame_group,
        static_template_data.as_ref(),
        "static_template_roots",
        false,
    );
    bench_template_frame_updates(
        &mut frame_group,
        root_expression_template_data.as_ref(),
        "ignored_root_expressions",
        true,
    );
    frame_group.finish();
}

/// Reads the template data (as bytes) and parses it as [`HtmlTemplate`].
fn bench_template_parse_data(bench_group: &mut BenchmarkGroup<'_, WallTime>, data: &[u8]) {
    bench_group.bench_function("data_read_and_parse", |bench| {
        bench.iter(|| black_box(parse_bytes(&data)));
    });
}

/// Reads the template file (as bytes) and parses it as [`HtmlTemplate`].
fn bench_template_parse_file(bench_group: &mut BenchmarkGroup<'_, WallTime>, path: PathBuf) {
    bench_group.bench_function("file_read_and_parse", |bench| {
        bench.iter(|| {
            black_box(parse_bytes(
                fs::read(&path)
                    .expect("Could not read benchmark template")
                    .as_ref(),
            ))
        });
    });
}

/// Spawns the template ui
fn bench_template_bevy_spawn(bench_group: &mut BenchmarkGroup<'_, WallTime>, data: &[u8]) {
    bench_group.bench_function("template_bevy_spawn", |batch| {
        batch.iter_batched(
            || BenchApp::new_optimal().with_hui_plugin(parse_bytes(data)),
            |mut app| {
                for _ in 0..TEMPLATE_INSTANCES {
                    app.inner
                        .world_mut()
                        .spawn(HtmlNode(app.templ.clone().unwrap()));
                }
                app.inner.update();
                black_box(app.inner.world().entities().len());
            },
            BatchSize::SmallInput,
        );
    });
}

/// Measures repeated app updates after template construction has completed.
fn bench_template_frame_updates(
    bench_group: &mut BenchmarkGroup<'_, WallTime>,
    data: &[u8],
    benchmark_name: &str,
    expect_ignored_root_expression: bool,
) {
    bench_group.bench_function(benchmark_name, |bench| {
        bench.iter_batched(
            || {
                let template = parse_bytes(data);
                if expect_ignored_root_expression {
                    assert_eq!(
                        template.properties.get("root_width").map(String::as_str),
                        Some("240px")
                    );
                    assert!(
                        template.root[0]
                            .uncompiled
                            .iter()
                            .any(|expression| expression.ident == "width"
                                && expression.key == "root_width")
                    );
                }
                let mut app = BenchApp::new_optimal().with_hui_plugin(template);
                let roots: Vec<_> = (0..TEMPLATE_INSTANCES)
                    .map(|_| {
                        app.inner
                            .world_mut()
                            .spawn(HtmlNode(app.templ.clone().unwrap()))
                            .id()
                    })
                    .collect();

                app.inner.update();

                if expect_ignored_root_expression {
                    for root in roots {
                        let node = app
                            .inner
                            .world()
                            .get::<Node>(root)
                            .expect("template root should have a Bevy UI Node");

                        assert_eq!(
                            node.width,
                            Val::Auto,
                            "root expression unexpectedly compiled"
                        );
                    }
                }

                app
            },
            |mut app| {
                for _ in 0..FRAME_UPDATES_PER_ITERATION {
                    app.inner.update();
                }
                black_box(app.inner.world().entities().len());
            },
            BatchSize::SmallInput,
        );
    });
}

/// Spawns the analogous bevy UI (with default plugins)
fn bench_analogue_bevy_spawn_optimal(bench_group: &mut BenchmarkGroup<'_, WallTime>) {
    bench_group.bench_function("bench_analogue_bevy_spawn_optimal", |bench| {
        bench.iter_batched(
            || {
                let mut app = BenchApp::new_optimal();
                let world = app.inner.world_mut();
                let value = (
                    Node::default(),
                    Text::new(TEMPLATE_TEXT_VALS),
                    TextFont::default(),
                    TextColor::default(),
                );

                for _ in 0..TEMPLATE_INSTANCES {
                    let root = world.spawn(Node::default()).id();
                    for _ in 0..TEMPLATE_TEXT_ROWS {
                        let child = world.spawn(value.clone()).id();
                        world.entity_mut(root).add_child(child);
                    }
                }

                app.inner.update();
                app
            },
            |mut app| {
                (0..FRAME_UPDATES_PER_ITERATION).for_each(|_| app.inner.update());
                black_box(app.inner.world().entities().len());
            },
            BatchSize::SmallInput,
        );
    });
}

/// Spawns the analogous bevy UI (with minimal init)
fn bench_analogue_bevy_spawn_minimal(bench_group: &mut BenchmarkGroup<'_, WallTime>) {
    bench_group.bench_function("bench_analogue_bevy_spawn_minimal", |bench| {
        bench.iter_batched(
            || {
                let mut app = BenchApp::new_minimal();
                let world = app.inner.world_mut();
                let value = (
                    Node::default(),
                    Text::new(TEMPLATE_TEXT_VALS),
                    TextFont::default(),
                    TextColor::default(),
                );

                for _ in 0..TEMPLATE_INSTANCES {
                    let root = world.spawn(Node::default()).id();
                    for _ in 0..TEMPLATE_TEXT_ROWS {
                        let child = world.spawn(value.clone()).id();
                        world.entity_mut(root).add_child(child);
                    }
                }

                app.inner.update();
                app
            },
            |mut app| {
                (0..FRAME_UPDATES_PER_ITERATION).for_each(|_| app.inner.update());
                black_box(app.inner.world().entities().len());
            },
            BatchSize::SmallInput,
        );
    });
}

// ============================================================
//  Helpers
// ============================================================

struct BenchApp {
    inner: App,
    templ: Option<Handle<HtmlTemplate>>,
}

struct NoAssetLoads;

impl BenchApp {
    /// Creates a new [`BenchApp`] without rendering pipeline
    pub fn new_minimal() -> Self {
        let mut inner = App::new();
        inner.add_plugins((MinimalPlugins, AssetPlugin::default()));
        inner.init_asset::<TextureAtlasLayout>();

        Self { inner, templ: None }
    }

    /// Creates a new [`BenchApp`] with rendering pipeline
    pub fn new_optimal() -> Self {
        let mut inner = App::new();
        inner.add_plugins((
            MinimalPlugins,
            AssetPlugin::default(),
            InputPlugin,
            TextPlugin,
            UiPlugin,
        ));
        inner.init_asset::<TextureAtlasLayout>();
        inner.init_asset::<Image>();

        Self { inner, templ: None }
    }

    /// Adds the HUI plugin to the list of plugins
    pub fn with_hui_plugin(mut self, template: HtmlTemplate) -> Self {
        self.inner.add_plugins(HuiPlugin);
        self.templ = Some(
            self.inner
                .world_mut()
                .resource_mut::<Assets<HtmlTemplate>>()
                .add(template),
        );

        self
    }
}

impl AssetLoadAdaptor for NoAssetLoads {
    fn load<'a, A: Asset>(&mut self, _path: impl Into<AssetPath<'a>>) -> Handle<A> {
        Handle::default()
    }
}

/// bench file
fn load_template_file(path: &str) -> (PathBuf, Vec<u8>) {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("benches/assets/")
        .join(path);
    let data = fs::read(&path).expect("Could not read benchmark template");

    (path, data)
}

/// Parses the bytes of a template
fn parse_bytes(bytes: &[u8]) -> HtmlTemplate {
    match parse_template::<VerboseHtmlError>(bytes, &mut NoAssetLoads) {
        Ok((&[], template)) => template,
        Ok((_, _)) => panic!("The benchmark template has a trailing input."),
        Err(e) => panic!("The benchmark template must be parsable, but an error occurred: {e}"),
    }
}
