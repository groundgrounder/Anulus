use anulus_diagram::theme::{
    self, ACCENT_HUES, Accent, CANVAS_BORDER_WIDTH, CANVAS_RADIUS, DiagramTheme,
    EDGE_CORNER_RADIUS, EDGE_WIDTH, EDGE_WIDTH_THICK,
};
use anulus_diagram::*;

fn render_any(source: &str, width: f64, theme: Theme) -> Scene {
    let options = LayoutOptions {
        width,
        theme,
        ..LayoutOptions::default()
    };
    let mut fonts = DeterministicMetrics;
    match parse_diagram(source).unwrap() {
        Diagram::Tree(tree) => layout(&tree, &options, &mut fonts).unwrap(),
        Diagram::Graph(graph) => layout_graph(&graph, &options, &mut fonts).unwrap().scene,
        Diagram::Sequence(seq) => layout_sequence(&seq, &options, &mut fonts).unwrap(),
        Diagram::State(state) => layout_state(&state, &options, &mut fonts).unwrap(),
        Diagram::Class(class) => layout_class(&class, &options, &mut fonts).unwrap(),
        Diagram::Er(er) => layout_er(&er, &options, &mut fonts).unwrap(),
        Diagram::Pie(pie) => layout_pie(&pie, &options, &mut fonts).unwrap(),
        Diagram::Timeline(timeline) => layout_timeline(&timeline, &options, &mut fonts).unwrap(),
        Diagram::Quadrant(quadrant) => layout_quadrant(&quadrant, &options, &mut fonts).unwrap(),
        Diagram::Gantt(gantt) => layout_gantt(&gantt, &options, &mut fonts).unwrap(),
        Diagram::GitGraph(git) => layout_git_graph(&git, &options, &mut fonts).unwrap(),
        Diagram::XyChart(xy) => layout_xy_chart(&xy, &options, &mut fonts).unwrap(),
        Diagram::Journey(journey) => layout_journey(&journey, &options, &mut fonts).unwrap(),
        Diagram::Kanban(kanban) => layout_kanban(&kanban, &options, &mut fonts).unwrap(),
        Diagram::Radar(radar) => layout_radar(&radar, &options, &mut fonts).unwrap(),
        Diagram::Sankey(sankey) => layout_sankey(&sankey, &options, &mut fonts).unwrap(),
        Diagram::Treemap(treemap) => layout_treemap(&treemap, &options, &mut fonts).unwrap(),
        Diagram::Packet(packet) => layout_packet(&packet, &options, &mut fonts).unwrap(),
        Diagram::Block(block) => layout_block(&block, &options, &mut fonts).unwrap(),
        Diagram::Requirement(req) => layout_requirement(&req, &options, &mut fonts).unwrap(),
        Diagram::Architecture(arch) => layout_architecture(&arch, &options, &mut fonts).unwrap(),
        Diagram::C4(c4) => layout_c4(&c4, &options, &mut fonts).unwrap(),
    }
}

fn assert_unified_canvas(scene: &Scene, expected: &DiagramTheme, kind: &str) {
    assert!(
        scene.primitives.len() >= 2,
        "{kind}: expected at least 2 canvas primitives"
    );
    match (&scene.primitives[0], &scene.primitives[1]) {
        (
            Primitive::RoundedRect {
                rect: outer,
                radius: outer_r,
                color: border,
            },
            Primitive::RoundedRect {
                rect: inner,
                radius: inner_r,
                color: bg,
            },
        ) => {
            assert_eq!(*outer_r, CANVAS_RADIUS, "{kind} outer radius");
            assert_eq!(
                *inner_r,
                CANVAS_RADIUS - CANVAS_BORDER_WIDTH,
                "{kind} inner radius"
            );
            assert_eq!(*border, expected.canvas_border, "{kind} canvas border");
            assert_eq!(*bg, expected.canvas_bg, "{kind} canvas bg");
            assert_eq!(outer.x, 0.0);
            assert_eq!(outer.y, 0.0);
            assert_eq!(outer.width, scene.width);
            assert_eq!(outer.height, scene.height);
            assert_eq!(inner.x, CANVAS_BORDER_WIDTH);
            assert_eq!(inner.y, CANVAS_BORDER_WIDTH);
            assert!((inner.width - (scene.width - 2.0 * CANVAS_BORDER_WIDTH)).abs() < 0.001);
            assert!((inner.height - (scene.height - 2.0 * CANVAS_BORDER_WIDTH)).abs() < 0.001);
        }
        other => panic!("{kind}: unexpected leading canvas primitives: {other:?}"),
    }
}

#[test]
fn all_twenty_two_diagram_types_share_canvas_and_edge_design_tokens() {
    let samples = [
        (
            "tree",
            "mindmap\n  Root\n    Branch A\n      Leaf 1\n    Branch B\n      Leaf 2\n",
        ),
        (
            "flowchart",
            "flowchart TD\n  A([Start]) --> B[Work]\n  B ==> C{Check}\n  C -->|Yes| D[(DB)]\n  C -->|No| E([End])\n",
        ),
        (
            "sequence",
            "sequenceDiagram\n  actor U as User\n  participant S as Service\n  U->>S: Request\n  S->>S: Validate\n  S-->>U: Reply\n",
        ),
        (
            "state",
            "stateDiagram-v2\n  [*] --> Idle\n  Idle --> Running : start\n  Running --> [*]\n",
        ),
        (
            "class",
            "classDiagram\n  class Service {\n    +id: String\n    +run() void\n  }\n  class Repo {\n    +get() Item\n  }\n  Service --> Repo : uses\n",
        ),
        (
            "er",
            "erDiagram\n  USER {\n    bigint id PK\n    varchar email UK\n  }\n  POST {\n    bigint id PK\n    bigint user_id FK\n  }\n  USER ||--o{ POST : writes\n",
        ),
        (
            "pie",
            "pie showData\n  title Share\n  \"Alpha\" : 45\n  \"Beta\" : 35\n  \"Gamma\" : 20\n",
        ),
        (
            "timeline",
            "timeline\n  title Roadmap\n  section Phase 1\n    Q1 : Spec : Prototype\n    Q2 : Beta\n",
        ),
        (
            "quadrant",
            "quadrantChart\n  title Matrix\n  x-axis Low --> High\n  y-axis Slow --> Fast\n  quadrant-1 Expand\n  quadrant-2 Focus\n  quadrant-3 Defer\n  quadrant-4 Maintain\n  Item A: [0.7, 0.8]\n  Item B: [0.3, 0.4]\n",
        ),
        (
            "gantt",
            "gantt\n  title Schedule\n  dateFormat YYYY-MM-DD\n  section Core\n  Design : done, d1, 2026-03-01, 3d\n  Build : active, b1, after d1, 5d\n  Ship : crit, milestone, after b1, 0d\n",
        ),
        (
            "gitgraph",
            "gitGraph\n  title Release\n  commit id: \"init\"\n  branch develop\n  commit id: \"feat\" type: HIGHLIGHT\n  checkout main\n  merge develop tag: \"v1.0\"\n",
        ),
        (
            "xychart",
            "xychart-beta\n  title \"Trend\"\n  x-axis [Q1, Q2, Q3, Q4]\n  y-axis \"Score\" 0 --> 100\n  bar \"Actual\" [40, 62, 78, 92]\n  line \"Target\" [45, 60, 75, 90]\n",
        ),
        (
            "journey",
            "journey\n  title Onboarding\n  section Start\n    Open App: 5: User\n    First Note: 4: User, Core\n  section Review\n    Inspect Diff: 3: User, Agent\n",
        ),
        (
            "kanban",
            "kanban\n  title Sprint\n  todo[Todo]\n    t1[Spec]@{ assigned: 'Alice', ticket: 'H-1', priority: 'High' }\n  done[Done]\n    t2[Ship]@{ priority: 'Normal' }\n",
        ),
        (
            "radar",
            "radar-beta\n  title Scores\n  axis a[\"Speed\"], b[\"Quality\"], c[\"UX\"], d[\"Scale\"]\n  curve s1[\"Now\"]{90, 85, 88, 82}\n  min 0\n  max 100\n",
        ),
        (
            "sankey",
            "sankey-beta\n  title Flow\n  Solar,Grid,40\n  Wind,Grid,30\n  Grid,Homes,45\n  Grid,Industry,25\n",
        ),
        (
            "treemap",
            "treemap-beta\n  title Budget\n  \"Core\"\n    \"Parser\": 30\n    \"Layout\": 40\n  \"UI\"\n    \"Desktop\": 30\n",
        ),
        (
            "packet",
            "packet-beta\n  title TCP Header\n  0-15: \"Source Port\"\n  16-31: \"Dest Port\"\n  +32: \"Sequence\"\n",
        ),
        (
            "block",
            "block-beta\n  columns 3\n  a[\"Client\"] b[\"Gateway\"] c[(\"DB\")]\n  a --> b\n  b -- \"SQL\" --> c\n",
        ),
        (
            "requirement",
            "requirementDiagram\n  requirement req1 {\n    id: R-1\n    text: \"Fast render\"\n    risk: High\n    verifymethod: Test\n  }\n  element el1 {\n    type: \"Engine\"\n    docref: \"spec.md\"\n  }\n  el1 - satisfies -> req1\n",
        ),
        (
            "architecture",
            "architecture-beta\n  group vpc(cloud)[Cloud]\n  service api(server)[API] in vpc\n  service db(database)[DB] in vpc\n  api:R --> L:db\n",
        ),
        (
            "c4",
            "C4Container\n  title System\n  Person(u, \"User\", \"Reads notes\")\n  System_Boundary(sb, \"App\") {\n    Container(ui, \"Desktop\", \"Native\", \"Renders UI\")\n    ContainerDb(store, \"Vault\", \"Markdown\", \"Local files\")\n  }\n  Rel(u, ui, \"Uses\")\n  Rel(ui, store, \"Reads\", \"FS\")\n",
        ),
    ];

    for theme_mode in [Theme::Light, Theme::Dark] {
        let dt = DiagramTheme::new(theme_mode);
        for (kind, source) in samples {
            let scene = render_any(source, 760.0, theme_mode);
            assert_unified_canvas(&scene, &dt, kind);
            assert!(!scene.metrics.horizontal_overflow, "{kind} {theme_mode:?}");
            assert_eq!(scene.metrics.node_overlaps, 0, "{kind} {theme_mode:?}");

            if matches!(kind, "flowchart" | "state" | "class" | "er") {
                let paths: Vec<_> = scene
                    .primitives
                    .iter()
                    .filter_map(|p| match p {
                        Primitive::GraphPath {
                            corner_radius,
                            width,
                            color,
                            line,
                            ..
                        } => Some((*corner_radius, *width, *color, *line)),
                        _ => None,
                    })
                    .collect();
                assert!(!paths.is_empty(), "{kind}: missing GraphPath");
                for (r, w, c, line) in paths {
                    let expected_r = if matches!(kind, "flowchart" | "state") {
                        0.0
                    } else {
                        EDGE_CORNER_RADIUS
                    };
                    assert_eq!(r, expected_r, "{kind} corner_radius");
                    let expected_w = if line == EdgeLine::Thick {
                        EDGE_WIDTH_THICK
                    } else {
                        EDGE_WIDTH
                    };
                    assert_eq!(w, expected_w, "{kind} edge width");
                    assert_eq!(c, dt.edge, "{kind} edge color");
                }
                if kind == "state" {
                    let halo_labels: Vec<_> = scene
                        .primitives
                        .iter()
                        .filter_map(|p| match p {
                            Primitive::LabelBackground { rect, color, .. } => Some((*rect, *color)),
                            _ => None,
                        })
                        .collect();
                    assert!(!halo_labels.is_empty(), "{kind}: missing edge label");
                    for (rect, color) in halo_labels {
                        assert_eq!(color, Color::TRANSPARENT, "{kind} label hit rect");
                        assert!(
                            scene.primitives.iter().any(|p| matches!(
                                p,
                                Primitive::RoundedRect { rect: r, color: c, .. }
                                    if *r == rect && dt.edge_label_text.contrast_ratio(*c) >= 5.5
                            )),
                            "{kind} {theme_mode:?}: spline label must draw high-contrast halo"
                        );
                        assert!(
                            !scene.primitives.iter().any(|p| matches!(
                                p,
                                Primitive::RoundedRect { rect: r, color: c, .. }
                                    if *r == rect && *c == dt.edge_label_border
                            )),
                            "{kind} {theme_mode:?}: spline label must not draw bordered pill"
                        );
                    }
                } else if matches!(kind, "class" | "er") {
                    let orth_labels: Vec<_> = scene
                        .primitives
                        .iter()
                        .filter_map(|p| match p {
                            Primitive::LabelBackground { rect, color, .. } => Some((*rect, *color)),
                            _ => None,
                        })
                        .collect();
                    assert!(!orth_labels.is_empty(), "{kind}: missing edge label");
                    for (rect, color) in orth_labels {
                        assert_eq!(color, Color::TRANSPARENT, "{kind} label hit rect");
                        assert!(
                            scene.primitives.iter().any(|p| matches!(
                                p,
                                Primitive::RoundedRect { rect: r, color: c, .. }
                                    if *r == rect && *c == dt.edge_label_border
                            )),
                            "{kind} {theme_mode:?}: orthogonal label must keep edge_label_border pill"
                        );
                    }
                }
            }
        }
    }
}

#[test]
fn dual_theme_contrast_ratios_meet_readability_standards() {
    for theme_mode in [Theme::Light, Theme::Dark] {
        let dt = DiagramTheme::new(theme_mode);
        assert!(
            dt.text.contrast_ratio(dt.card_fill) >= 7.0,
            "{theme_mode:?} primary text on card"
        );
        assert!(
            dt.text.contrast_ratio(dt.canvas_bg) >= 7.0,
            "{theme_mode:?} primary text on canvas"
        );
        assert!(
            dt.text_secondary.contrast_ratio(dt.canvas_bg) >= 5.5,
            "{theme_mode:?} secondary text on canvas"
        );
        assert!(
            dt.text_muted.contrast_ratio(dt.card_fill) >= 4.5,
            "{theme_mode:?} muted text on card"
        );
        assert!(
            dt.edge_label_text.contrast_ratio(dt.edge_label_bg) >= 5.5,
            "{theme_mode:?} edge label text"
        );
        assert!(
            dt.note_text.contrast_ratio(dt.note_fill) >= 6.0,
            "{theme_mode:?} note text"
        );
        assert!(
            dt.container_title.contrast_ratio(dt.container_header_fill) >= 5.0,
            "{theme_mode:?} container title"
        );
        for accent in Accent::ALL {
            let ink = dt.accent_ink(accent);
            assert!(
                ink.contrast_ratio(dt.canvas_bg) >= 4.5,
                "{theme_mode:?} accent {accent:?} ink on canvas: {}",
                ink.contrast_ratio(dt.canvas_bg)
            );
            let badge = dt.badge(accent);
            assert!(
                badge.text.contrast_ratio(badge.fill) >= 4.5,
                "{theme_mode:?} badge {accent:?} contrast: {}",
                badge.text.contrast_ratio(badge.fill)
            );
            let (tint_fill, _) = dt.semantic_tint(accent);
            assert!(
                dt.text.contrast_ratio(tint_fill) >= 7.0,
                "{theme_mode:?} text on semantic tint {accent:?}"
            );
        }
        assert_eq!(ACCENT_HUES.len(), 6);
    }
}

#[test]
fn flowchart_semantic_shapes_and_classdef_harmonization_work_in_both_themes() {
    let source = concat!(
        "flowchart TD\n",
        "  S([Start]) --> N[Normal]\n",
        "  N --> D{Decision}\n",
        "  D -->|Store| DB[(Database)]\n",
        "  D -->|Styled| C[Custom]:::mint\n",
        "  classDef mint fill:#e4edda,stroke:#4f8a4b,color:#1d4220\n",
    );
    for theme_mode in [Theme::Light, Theme::Dark] {
        let dt = DiagramTheme::new(theme_mode);
        let scene = render_any(source, 760.0, theme_mode);
        let shape_fill = |node_id: &str| {
            let rect = scene
                .hit_regions
                .iter()
                .find(|h| h.node_id == node_id)
                .unwrap()
                .rect;
            scene
                .primitives
                .iter()
                .find_map(|p| match p {
                    Primitive::GraphShape {
                        rect: r,
                        fill,
                        stroke,
                        ..
                    } if *r == rect => Some((*fill, *stroke)),
                    _ => None,
                })
                .unwrap()
        };
        assert_eq!(shape_fill("S"), dt.semantic_tint(Accent::Blue));
        assert_eq!(shape_fill("N"), (dt.card_fill, dt.card_stroke));
        assert_eq!(shape_fill("D"), dt.semantic_tint(Accent::Amber));
        assert_eq!(shape_fill("DB"), dt.semantic_tint(Accent::Teal));

        let (custom_fill, _) = shape_fill("C");
        assert_ne!(custom_fill, dt.card_fill);
        // 暗色主题下浅底色 classDef 自动调和为暗色卡片表面且文本保持高对比度。
        if theme_mode == Theme::Dark {
            assert!(custom_fill.relative_luminance() < 0.2);
            let custom_text = scene
                .primitives
                .iter()
                .find_map(|p| match p {
                    Primitive::Text(span) if span.text == "Custom" => Some(span.color),
                    _ => None,
                })
                .unwrap();
            assert!(custom_text.contrast_ratio(custom_fill) >= 4.5);
        }

        // 无容器流程图样条边标签使用无外框圆角光晕底，并保留透明 LabelBackground 供点击命中。
        let label_bgs: Vec<_> = scene
            .primitives
            .iter()
            .filter_map(|p| match p {
                Primitive::LabelBackground { rect, color, .. } => Some((*rect, *color)),
                _ => None,
            })
            .collect();
        assert_eq!(label_bgs.len(), 2);
        for (rect, color) in label_bgs {
            assert_eq!(color, Color::TRANSPARENT);
            assert!(scene.primitives.iter().any(|p| matches!(
                p,
                Primitive::RoundedRect { rect: r, color: c, .. }
                    if *r == rect && dt.edge_label_text.contrast_ratio(*c) >= 5.5
            )));
            assert!(!scene.primitives.iter().any(|p| matches!(
                p,
                Primitive::RoundedRect { rect: r, color: c, .. }
                    if *r == rect && *c == dt.edge_label_border
            )));
        }
    }
}

#[test]
fn er_pk_fk_uk_render_distinct_rounded_capsule_badges() {
    let source = concat!(
        "erDiagram\n",
        "  ITEM {\n",
        "    bigint order_id PK,FK\n",
        "    varchar email UK\n",
        "  }\n",
    );
    for theme_mode in [Theme::Light, Theme::Dark] {
        let dt = DiagramTheme::new(theme_mode);
        let scene = render_any(source, 760.0, theme_mode);
        let pk = dt.er_key_badge(ErKey::Primary);
        let fk = dt.er_key_badge(ErKey::Foreign);
        let uk = dt.er_key_badge(ErKey::Unique);
        assert_ne!(pk.fill, fk.fill);
        assert_ne!(fk.fill, uk.fill);
        assert_ne!(pk.fill, uk.fill);

        for (label, style) in [("PK", pk), ("FK", fk), ("UK", uk)] {
            let span = scene
                .primitives
                .iter()
                .find_map(|p| match p {
                    Primitive::Text(span) if span.text == label => Some(span),
                    _ => None,
                })
                .unwrap_or_else(|| panic!("missing badge text {label}"));
            assert_eq!(span.color, style.text);
            assert!(
                scene.primitives.iter().any(|p| matches!(
                    p,
                    Primitive::RoundedRect { rect, radius, color }
                        if *color == style.fill
                            && *radius > 5.0
                            && span.baseline.x >= rect.x
                            && span.baseline.x + span.width <= rect.x + rect.width + 0.01
                )),
                "badge {label} missing centered rounded capsule in {theme_mode:?}"
            );
        }
    }
}

#[test]
fn class_and_state_header_bands_do_not_misuse_container_shape() {
    let class_src = concat!(
        "classDiagram\n",
        "  namespace App {\n",
        "    class Worker {\n",
        "      <<service>>\n",
        "      +id: int\n",
        "      +run() void\n",
        "    }\n",
        "  }\n",
    );
    let state_src = concat!(
        "stateDiagram-v2\n",
        "  state Active {\n",
        "    [*] --> Running\n",
        "    Running --> [*]\n",
        "  }\n",
    );
    for theme_mode in [Theme::Light, Theme::Dark] {
        let dt = DiagramTheme::new(theme_mode);

        let class_scene = render_any(class_src, 760.0, theme_mode);
        // 仅真实 namespace 使用 Shape::Container（共 1 个），表头着色带不得误用 Container。
        let class_containers = class_scene
            .primitives
            .iter()
            .filter(|p| {
                matches!(
                    p,
                    Primitive::GraphShape {
                        shape: Shape::Container,
                        ..
                    }
                )
            })
            .count();
        assert_eq!(class_containers, 1);
        assert!(class_scene.primitives.iter().any(|p| matches!(
            p,
            Primitive::GraphShape {
                shape,
                fill,
                stroke_width,
                ..
            } if *shape != Shape::Container && *fill == dt.card_header_fill && *stroke_width == 0.0
        )));

        let state_scene = render_any(state_src, 760.0, theme_mode);
        // 仅真实复合状态 Active 使用 Shape::Container（共 1 个），其表头着色带使用 Shape::Rounded。
        let state_containers = state_scene
            .primitives
            .iter()
            .filter(|p| {
                matches!(
                    p,
                    Primitive::GraphShape {
                        shape: Shape::Container,
                        ..
                    }
                )
            })
            .count();
        assert_eq!(state_containers, 1);
        assert!(state_scene.primitives.iter().any(|p| matches!(
            p,
            Primitive::GraphShape {
                shape,
                fill,
                stroke_width,
                ..
            } if *shape != Shape::Container && *fill == dt.container_header_fill && *stroke_width == 0.0
        )));
    }
}

#[test]
fn mindmap_uses_six_harmonious_hues_and_keeps_all_text_within_nodes() {
    let source = concat!(
        "mindmap\n",
        "  Root\n",
        "    One\n",
        "      Detail 1\n",
        "    Two\n",
        "      Detail 2\n",
        "    Three\n",
        "      Detail 3\n",
        "    Four\n",
        "      Detail 4\n",
        "    Five\n",
        "      Detail 5\n",
        "    Six\n",
        "      Detail 6\n",
    );
    for theme_mode in [Theme::Light, Theme::Dark] {
        let scene = render_any(source, 760.0, theme_mode);
        assert_eq!(scene.metrics.branch_hues, theme::ACCENT_HUES.to_vec());
        for primitive in &scene.primitives {
            if let Primitive::Text(span) = primitive {
                assert!(
                    scene.hit_regions.iter().any(|hit| {
                        hit.rect.contains(span.baseline)
                            && span.baseline.x + span.width <= hit.rect.x + hit.rect.width + 0.001
                    }),
                    "text out of node: {span:?}"
                );
            }
        }
    }
}
