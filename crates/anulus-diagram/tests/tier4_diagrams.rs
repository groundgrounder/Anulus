use anulus_diagram::{
    ArchitectureArrow, ArchitecturePort, C4DiagramKind, DeterministicMetrics, Diagram,
    DiagramError, LayoutOptions, Point, Primitive, Rect, RequirementRelKind, RequirementRisk,
    RequirementVerifyMethod, Scene, Shape, Theme, infer_diagram_header, layout_architecture,
    layout_block, layout_c4, layout_packet, layout_requirement, mermaid_block, parse,
    parse_diagram, parse_diagram_at,
};
use std::collections::HashSet;

const ALL_WIDTHS: [f64; 7] = [120.0, 160.0, 240.0, 360.0, 480.0, 760.0, 1100.0];

fn render(source: &str, width: f64, theme: Theme) -> Scene {
    let options = LayoutOptions {
        width,
        theme,
        ..LayoutOptions::default()
    };
    let mut fonts = DeterministicMetrics;
    match parse_diagram(source).unwrap_or_else(|e| panic!("failed to parse: {e}\n{source}")) {
        Diagram::Packet(d) => layout_packet(&d, &options, &mut fonts).unwrap(),
        Diagram::Block(d) => layout_block(&d, &options, &mut fonts).unwrap(),
        Diagram::Requirement(d) => layout_requirement(&d, &options, &mut fonts).unwrap(),
        Diagram::Architecture(d) => layout_architecture(&d, &options, &mut fonts).unwrap(),
        Diagram::C4(d) => layout_c4(&d, &options, &mut fonts).unwrap(),
        other => panic!("unexpected diagram variant: {other:?}"),
    }
}

/// 严格校验场景几何与跨端安全不变量：
/// - 所有宽度（120..=1100）：零负坐标、所有图元与 HitRegion 严格落在 [0..width, 0..height]、
///   所有 RoundedRect 圆角夹紧、所有 GraphShape.rect 精确包络 outline、绝不误用 Shape::Container、
///   所有 GraphPath 携带有效 source_range（非 0..0）、所有 HitRegion.node_id 唯一；
/// - width >= 480：horizontal_overflow == false、node_overlaps == 0 且零成对文字重叠。
fn assert_scene_invariants(scene: &Scene, width: f64, context: &str) {
    assert_eq!(scene.width, width, "{context}: scene width mismatch");
    assert!(
        scene.height.is_finite() && scene.height > 0.0,
        "{context}: invalid height {}",
        scene.height
    );

    let eps = 0.5;
    let check_rect = |rect: Rect, label: &str| {
        assert!(
            rect.x.is_finite()
                && rect.y.is_finite()
                && rect.width.is_finite()
                && rect.height.is_finite(),
            "{context}: non-finite {label}: {rect:?}"
        );
        assert!(
            rect.x >= -eps
                && rect.y >= -eps
                && rect.width >= 0.0
                && rect.height >= 0.0
                && rect.x + rect.width <= scene.width + eps
                && rect.y + rect.height <= scene.height + eps,
            "{context}: {label} {rect:?} out of canvas [0..{}, 0..{}]",
            scene.width,
            scene.height
        );
    };
    let check_point = |pt: Point, label: &str| {
        assert!(
            pt.x.is_finite()
                && pt.y.is_finite()
                && pt.x >= -eps
                && pt.x <= scene.width + eps
                && pt.y >= -eps
                && pt.y <= scene.height + eps,
            "{context}: {label} {pt:?} out of canvas [0..{}, 0..{}]",
            scene.width,
            scene.height
        );
    };

    let mut text_boxes: Vec<(Rect, &str)> = Vec::new();
    for primitive in &scene.primitives {
        match primitive {
            Primitive::RoundedRect { rect, radius, .. } => {
                check_rect(*rect, "RoundedRect");
                let max_r = (rect.width / 2.0).min(rect.height / 2.0) + 1e-6;
                assert!(
                    *radius >= 0.0 && *radius <= max_r,
                    "{context}: RoundedRect radius {radius} exceeds clamp {max_r} for {rect:?}"
                );
            }
            Primitive::LabelBackground { rect, .. } => {
                check_rect(*rect, "LabelBackground");
            }
            Primitive::Line { from, to, .. } => {
                check_point(*from, "Line.from");
                check_point(*to, "Line.to");
            }
            Primitive::GraphPath {
                points,
                source_range,
                ..
            } => {
                assert!(
                    source_range.start < source_range.end,
                    "{context}: GraphPath must carry non-empty source_range, got {source_range:?}"
                );
                for pt in points {
                    check_point(*pt, "GraphPath");
                }
            }
            Primitive::GraphShape {
                rect,
                shape,
                outline,
                details,
                ..
            } => {
                assert_ne!(
                    *shape,
                    Shape::Container,
                    "{context}: must never misuse Shape::Container"
                );
                check_rect(*rect, "GraphShape");
                for pt in outline {
                    check_point(*pt, "GraphShape.outline");
                    assert!(
                        pt.x >= rect.x - 0.05
                            && pt.x <= rect.x + rect.width + 0.05
                            && pt.y >= rect.y - 0.05
                            && pt.y <= rect.y + rect.height + 0.05,
                        "{context}: outline point {pt:?} outside GraphShape.rect {rect:?}"
                    );
                }
                for detail in details {
                    for pt in detail {
                        check_point(*pt, "GraphShape.detail");
                    }
                }
            }
            Primitive::Text(span) if span.width > 0.0 => {
                let top = span.baseline.y - span.font_size * 0.80;
                let bottom = span.baseline.y + span.font_size * 0.22;
                let rect = Rect {
                    x: span.baseline.x,
                    y: top,
                    width: span.width,
                    height: (bottom - top).max(1.0),
                };
                check_rect(rect, "Text");
                text_boxes.push((rect, span.text.as_str()));
            }
            Primitive::Text(_) => {}
        }
    }

    let mut seen_ids = HashSet::new();
    for hit in &scene.hit_regions {
        check_rect(hit.rect, "HitRegion");
        assert!(
            seen_ids.insert(hit.node_id.clone()),
            "{context}: duplicate HitRegion.node_id {:?}",
            hit.node_id
        );
    }

    if width >= 480.0 {
        assert!(
            !scene.metrics.horizontal_overflow,
            "{context}: horizontal_overflow must be false"
        );
        assert_eq!(
            scene.metrics.node_overlaps, 0,
            "{context}: node_overlaps must be 0"
        );
        for i in 0..text_boxes.len() {
            for j in (i + 1)..text_boxes.len() {
                let (a, ta) = text_boxes[i];
                let (b, tb) = text_boxes[j];
                let ix = (a.x + a.width).min(b.x + b.width) - a.x.max(b.x);
                let iy = (a.y + a.height).min(b.y + b.height) - a.y.max(b.y);
                assert!(
                    !(ix > 0.5 && iy > 0.5),
                    "{context}: overlapping text spans {:?} ({a:?}) and {:?} ({b:?})",
                    ta,
                    tb
                );
            }
        }
    }
}

#[test]
fn headers_directives_comments_and_legacy_tree_contract() {
    let cases = [
        (
            "%% leading comment\n%%{init:\n  {'theme': 'base'}\n}%%\npacket-beta\n  0-15: \"Port\"\n",
            "packet-beta",
        ),
        ("%% compat\npacket\n  0-7: \"Ver\"\n", "packet"),
        (
            "%% comment\n%%{init: {'theme': 'neutral'}}%%\nblock-beta\n  columns 2\n  a[\"A\"] b[\"B\"]\n",
            "block-beta",
        ),
        ("%% compat\nblock\n  a[\"A\"]\n", "block"),
        (
            "%% comment\n%%{init: {'logLevel': 'error'}}%%\nrequirementDiagram\n  requirement r1 {\n    id: R1\n    text: \"T\"\n  }\n",
            "requirementDiagram",
        ),
        (
            "%% comment\n%%{init: {'theme': 'base'}}%%\narchitecture-beta\n  service api(server)[API]\n",
            "architecture-beta",
        ),
        (
            "%% compat\narchitecture\n  service api(server)[API]\n",
            "architecture",
        ),
        (
            "%% c4\n%%{init: {'theme': 'base'}}%%\nC4Context\n  Person(u, \"User\")\n",
            "C4Context",
        ),
        (
            "C4Container\n  Container(a, \"App\", \"Rust\")\n",
            "C4Container",
        ),
        (
            "C4Component\n  Component(c, \"Parser\", \"Rust\")\n",
            "C4Component",
        ),
        ("C4Dynamic\n  Person(u, \"User\")\n", "C4Dynamic"),
        (
            "C4Deployment\n  Deployment_Node(n, \"Mac\") {\n    Container(a, \"Desktop\", \"Swift\")\n  }\n",
            "C4Deployment",
        ),
    ];

    for (source, expected_header) in cases {
        assert_eq!(infer_diagram_header(source), Some(expected_header));
        assert!(parse_diagram(source).is_ok(), "failed: {source}");
        assert!(
            matches!(parse(source), Err(DiagramError::Unsupported { .. })),
            "legacy parse() must reject {expected_header}"
        );
    }

    for unsupported in ["zenuml\n  A->B: hi\n", "unknownDiagram\n  A -> B\n"] {
        assert!(matches!(
            parse_diagram(unsupported),
            Err(DiagramError::Unsupported { .. })
        ));
    }
}

#[test]
fn packet_syntax_errors_offsets_and_full_width_dual_theme() {
    let sample = concat!(
        "packet-beta\n",
        "  title TCP 协议首部（简化）\n",
        "  0-15: \"源端口\"\n",
        "  16-31: “目标端口”\n",
        "  +32: \"序列号\"\n",
        "  64-95: 确认号\n",
        "  96: \"URG\"\n",
        "  +1: \"ACK\"\n",
        "  +6: \"标志位\"\n",
        "  +8: \"窗口大小\"\n",
        "  +32: \"跨行负载头\"\n",
    );

    let prefix = "协议😀\n";
    let full = format!("{prefix}{sample}");
    let Diagram::Packet(pkt) = parse_diagram_at(sample, prefix.len()).unwrap() else {
        panic!("expected packet");
    };
    assert_eq!(pkt.title.as_deref(), Some("TCP 协议首部（简化）"));
    assert_eq!(pkt.fields.len(), 9);
    assert_eq!(pkt.fields[0].start_bit, 0);
    assert_eq!(pkt.fields[0].end_bit, 15);
    assert_eq!(pkt.fields[2].start_bit, 32);
    assert_eq!(pkt.fields[2].end_bit, 63);
    assert_eq!(pkt.fields[4].start_bit, 96);
    assert_eq!(pkt.fields[4].end_bit, 96);
    assert_eq!(pkt.fields[5].start_bit, 97);
    assert_eq!(pkt.fields[5].end_bit, 97);
    assert!(full[pkt.fields[0].source_range.clone()].contains("源端口"));

    // 围栏投影验证
    let md = format!("> ```mermaid\n> {}\n> ```\n", sample.replace('\n', "\n> "));
    let block = mermaid_block(&md, 1).unwrap();
    let Diagram::Packet(fenced) = block.parse_diagram().unwrap() else {
        panic!("expected fenced packet");
    };
    assert!(md[fenced.fields[0].source_range.clone()].contains("源端口"));

    for width in ALL_WIDTHS {
        for theme in [Theme::Light, Theme::Dark] {
            let scene = render(sample, width, theme);
            assert_eq!(scene.metrics.diagram_kind, "packet");
            assert!(
                scene
                    .to_svg()
                    .contains("aria-label=\"Mermaid packet diagram\"")
            );
            assert_scene_invariants(&scene, width, &format!("packet w={width} {theme:?}"));
        }
    }

    // 语法错误与安全上限
    for bad in [
        "packet-beta\n  title Empty\n",
        "packet-beta\n  15-0: \"Reverse\"\n",
        "packet-beta\n  0-15: \"A\"\n  8-20: \"Overlap\"\n",
        "packet-beta\n  +0: \"Zero\"\n",
        "packet-beta\n  abc-12: \"BadNum\"\n",
        "packet-beta\n  0-4096: \"TooBig\"\n",
        "packet-beta\n  +5000: \"TooBigInc\"\n",
    ] {
        assert!(
            matches!(parse_diagram(bad), Err(DiagramError::Syntax { .. })),
            "expected Syntax error for: {bad}"
        );
    }
}

#[test]
fn block_syntax_errors_offsets_and_full_width_dual_theme() {
    let sample = concat!(
        "block-beta\n",
        "  columns 3\n",
        "  client(\"客户端\"):1 gateway[\"API 网关\"]:1 db[(\"主数据库\")]:1\n",
        "  space:1\n",
        "  block:core[\"核心计算层\"]:2\n",
        "    columns 2\n",
        "    parser[\"解析器\"] layout[\"布局引擎\"]\n",
        "    check{\"校验\"} circle((\"完成\"))\n",
        "  end\n",
        "  client --> gateway\n",
        "  gateway -- \"持久化\" --> db\n",
        "  gateway --- core\n",
    );

    let prefix = "架构😀\n";
    let full = format!("{prefix}{sample}");
    let Diagram::Block(blk) = parse_diagram_at(sample, prefix.len()).unwrap() else {
        panic!("expected block");
    };
    assert_eq!(blk.columns, Some(3));
    assert_eq!(blk.edges.len(), 3);
    assert!(full[blk.edges[1].source_range.clone()].contains("持久化"));

    for width in ALL_WIDTHS {
        for theme in [Theme::Light, Theme::Dark] {
            let scene = render(sample, width, theme);
            assert_eq!(scene.metrics.diagram_kind, "block");
            assert!(
                scene
                    .to_svg()
                    .contains("aria-label=\"Mermaid block diagram\"")
            );
            assert_scene_invariants(&scene, width, &format!("block w={width} {theme:?}"));
        }
    }

    // 语法错误与深嵌套防护
    let mut deep = String::from("block-beta\n");
    for i in 0..16 {
        deep.push_str(&format!("  block:g{i}\n"));
    }
    deep.push_str("  a[\"x\"]\n");
    for _ in 0..16 {
        deep.push_str("  end\n");
    }
    for bad in [
        "block-beta\n  columns 3\n",
        "block-beta\n  columns 0\n  a\n",
        "block-beta\n  columns 17\n  a\n",
        "block-beta\n  a:0\n",
        "block-beta\n  a:17\n",
        "block-beta\n  block:g\n    a\n",
        "block-beta\n  a\n  a --> ghost\n",
        deep.as_str(),
    ] {
        assert!(
            matches!(parse_diagram(bad), Err(DiagramError::Syntax { .. })),
            "expected Syntax error for: {bad}"
        );
    }
}

#[test]
fn requirement_syntax_errors_offsets_and_full_width_dual_theme() {
    let sample = concat!(
        "requirementDiagram\n",
        "  requirement \"首屏响应\" {\n",
        "    id: REQ-01\n",
        "    text: \"打开笔记主线程耗时不超过 16ms\"\n",
        "    risk: High\n",
        "    verifymethod: Test\n",
        "  }\n",
        "  functionalRequirement offline_sync {\n",
        "    id: REQ-02\n",
        "    text: \"零联网纯本地渲染\"\n",
        "    risk: Medium\n",
        "    verifymethod: Inspection\n",
        "  }\n",
        "  designConstraint zero_webview {\n",
        "    id: CON-03\n",
        "    text: \"全端禁止链接 WebKit\"\n",
        "    risk: Low\n",
        "    verifymethod: Analysis\n",
        "  }\n",
        "  element render_core {\n",
        "    type: \"Rust 内核\"\n",
        "    docref: \"crates/anulus-diagram\"\n",
        "  }\n",
        "  element perf_suite {\n",
        "    type: \"回归套件\"\n",
        "    docref: \"tests/tier4_diagrams.rs\"\n",
        "  }\n",
        "  render_core - satisfies -> \"首屏响应\"\n",
        "  render_core - satisfies -> offline_sync\n",
        "  perf_suite - verifies -> \"首屏响应\"\n",
        "  offline_sync <- refines - zero_webview\n",
    );

    let prefix = "需求😀\n";
    let full = format!("{prefix}{sample}");
    let Diagram::Requirement(req) = parse_diagram_at(sample, prefix.len()).unwrap() else {
        panic!("expected requirement");
    };
    assert_eq!(req.requirements.len(), 3);
    assert_eq!(req.elements.len(), 2);
    assert_eq!(req.relations.len(), 4);
    assert_eq!(req.requirements[0].risk, Some(RequirementRisk::High));
    assert_eq!(
        req.requirements[0].verify_method,
        Some(RequirementVerifyMethod::Test)
    );
    assert_eq!(req.relations[0].kind, RequirementRelKind::Satisfies);
    assert!(req.relations[3].reversed);
    assert!(full[req.requirements[0].source_range.clone()].contains("首屏响应"));

    for width in ALL_WIDTHS {
        for theme in [Theme::Light, Theme::Dark] {
            let scene = render(sample, width, theme);
            assert_eq!(scene.metrics.diagram_kind, "requirement");
            assert!(
                scene
                    .to_svg()
                    .contains("aria-label=\"Mermaid requirement diagram\"")
            );
            assert_scene_invariants(&scene, width, &format!("requirement w={width} {theme:?}"));
        }
    }

    for bad in [
        "requirementDiagram\n",
        "requirementDiagram\n  requirement r1 {\n    id: 1\n",
        "requirementDiagram\n  requirement r1 {\n    risk: Critical\n  }\n",
        "requirementDiagram\n  requirement r1 {\n    id: 1\n  }\n  r1 - satisfies -> missing\n",
    ] {
        assert!(
            matches!(parse_diagram(bad), Err(DiagramError::Syntax { .. })),
            "expected Syntax error for: {bad}"
        );
    }
}

#[test]
fn architecture_syntax_errors_offsets_and_full_width_dual_theme() {
    let sample = concat!(
        "architecture-beta\n",
        "  group edge(cloud)[边缘接入层]\n",
        "  service gw(internet)[统一网关] in edge\n",
        "  service api(server)[业务接口] in edge\n",
        "  group data(cloud)[数据持久化层]\n",
        "  service db(database)[主数据库] in data\n",
        "  service obj(disk)[对象存储] in data\n",
        "  junction bus in data\n",
        "  gw:R --> L:api\n",
        "  api:R --> L:db\n",
        "  db:B -- T:bus\n",
        "  bus:R <--> L:obj\n",
        "  api{group}:R --> L:data{group}\n",
    );

    let prefix = "云架构😀\n";
    let full = format!("{prefix}{sample}");
    let Diagram::Architecture(arch) = parse_diagram_at(sample, prefix.len()).unwrap() else {
        panic!("expected architecture");
    };
    assert_eq!(arch.groups.len(), 2);
    assert_eq!(arch.services.len(), 4);
    assert_eq!(arch.junctions.len(), 1);
    assert_eq!(arch.edges.len(), 5);
    assert_eq!(arch.edges[0].from_port, ArchitecturePort::Right);
    assert_eq!(arch.edges[0].to_port, ArchitecturePort::Left);
    assert_eq!(arch.edges[0].arrow, ArchitectureArrow::Forward);
    assert_eq!(arch.edges[3].arrow, ArchitectureArrow::Both);
    assert!(arch.edges[4].from_group && arch.edges[4].to_group);
    assert!(full[arch.groups[0].source_range.clone()].contains("边缘接入层"));

    for width in ALL_WIDTHS {
        for theme in [Theme::Light, Theme::Dark] {
            let scene = render(sample, width, theme);
            assert_eq!(scene.metrics.diagram_kind, "architecture");
            assert!(
                scene
                    .to_svg()
                    .contains("aria-label=\"Mermaid architecture diagram\"")
            );
            assert_scene_invariants(&scene, width, &format!("architecture w={width} {theme:?}"));
        }
    }

    for bad in [
        "architecture-beta\n",
        "architecture-beta\n  service a(server)[A]\n  service a(disk)[Dup]\n",
        "architecture-beta\n  service a(server)[A] in missing_group\n",
        "architecture-beta\n  group g1(cloud)[G1] in g2\n  group g2(cloud)[G2] in g1\n",
        "architecture-beta\n  service a(server)[A]\n  a:R --> L:ghost\n",
        "architecture-beta\n  service a(server)[A]\n  service b(server)[B]\n  a:X --> L:b\n",
    ] {
        assert!(
            matches!(parse_diagram(bad), Err(DiagramError::Syntax { .. })),
            "expected Syntax error for: {bad}"
        );
    }
}

#[test]
fn c4_family_syntax_errors_offsets_and_full_width_dual_theme() {
    let sample = concat!(
        "C4Container\n",
        "  title 本地工作台容器视图\n",
        "  Person(writer, \"创作者\", \"阅读与编写 Markdown 笔记\")\n",
        "  System_Boundary(workbench, \"本地桌面应用\") {\n",
        "    Container(ui, \"原生桌面壳\", \"SwiftUI / GTK4\", \"负责阅读视图、实时编辑与交互\")\n",
        "    Container(core, \"排版引擎内核\", \"Rust\", \"解析 Markdown、Mermaid 与 LaTeX\")\n",
        "    ContainerDb(vault, \"本地笔记文件夹\", \"Markdown\", \"纯文本内容与附件目录\")\n",
        "  }\n",
        "  System_Ext(agent, \"终端 AI Agent\", $descr=\"通过 CLI / MCP 协作审阅\")\n",
        "  Rel(writer, ui, \"编辑与阅读\", \"原生界面\")\n",
        "  Rel(ui, core, \"请求布局\", \"UniFFI\")\n",
        "  Rel(core, vault, \"读写快照\", \"本地 FS\")\n",
        "  BiRel(agent, core, \"检索与校验\", \"stdio MCP\")\n",
        "  UpdateLayoutConfig($c4ShapeInRow=\"3\", $c4BoundaryInRow=\"1\")\n",
    );

    let prefix = "C4😀\n";
    let full = format!("{prefix}{sample}");
    let Diagram::C4(c4) = parse_diagram_at(sample, prefix.len()).unwrap() else {
        panic!("expected c4");
    };
    assert_eq!(c4.kind, C4DiagramKind::Container);
    assert_eq!(c4.elements.len(), 5);
    assert_eq!(c4.boundaries.len(), 1);
    assert_eq!(c4.relations.len(), 4);
    assert_eq!(
        c4.elements[4].descr.as_deref(),
        Some("通过 CLI / MCP 协作审阅")
    );
    assert!(full[c4.boundaries[0].source_range.clone()].contains("本地桌面应用"));

    // 校验 5 种 C4 头词均可解析并渲染
    for header in [
        "C4Context",
        "C4Container",
        "C4Component",
        "C4Dynamic",
        "C4Deployment",
    ] {
        let src = format!(
            "{header}\n  Person(u, \"User\")\n  System(s, \"Sys\", \"Desc\")\n  Rel(u, s, \"Uses\")\n"
        );
        let scene = render(&src, 760.0, Theme::Light);
        assert_eq!(scene.metrics.diagram_kind, "c4");
        assert!(scene.to_svg().contains("aria-label=\"Mermaid C4 diagram\""));
        assert_scene_invariants(&scene, 760.0, header);
    }

    for width in ALL_WIDTHS {
        for theme in [Theme::Light, Theme::Dark] {
            let scene = render(sample, width, theme);
            assert_eq!(scene.metrics.diagram_kind, "c4");
            assert!(scene.to_svg().contains("aria-label=\"Mermaid C4 diagram\""));
            assert_scene_invariants(&scene, width, &format!("c4 w={width} {theme:?}"));
        }
    }

    // 错误与深嵌套防护
    let mut deep = String::from("C4Context\n");
    for i in 0..16 {
        deep.push_str(&format!("  Boundary(b{i}, \"B{i}\") {{\n"));
    }
    deep.push_str("  System(s, \"S\")\n");
    for _ in 0..16 {
        deep.push_str("  }\n");
    }
    for bad in [
        "C4Context\n  title Empty\n",
        "C4Context\n  System_Boundary(b, \"B\") {\n    System(s, \"S\")\n",
        "C4Context\n  System(s, \"S\")\n  Rel(s, ghost, \"calls\")\n",
        "C4Context\n  System(s, \"A\")\n  System(s, \"Dup\")\n",
        deep.as_str(),
    ] {
        assert!(
            matches!(parse_diagram(bad), Err(DiagramError::Syntax { .. })),
            "expected Syntax error for: {bad}"
        );
    }
}
