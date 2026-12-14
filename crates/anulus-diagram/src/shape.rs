//! 图元轮廓与正交端口共用同一份几何；平台不再推导节点形状。
use crate::{Point, Rect, Shape};

pub fn outline(shape: Shape, r: Rect) -> Vec<Point> {
    let (x, y, w, h) = (r.x, r.y, r.width, r.height);
    let point = |a: f64, b: f64| Point {
        x: x + a * w,
        y: y + b * h,
    };
    match shape {
        Shape::Circle | Shape::DoubleCircle => ellipse(r, 0.0, std::f64::consts::TAU, 96),
        Shape::Rectangle | Shape::Container | Shape::Rounded | Shape::Stadium => {
            let radius = if shape == Shape::Stadium {
                h.min(w) / 2.0
            } else {
                10.0_f64.min(h / 2.0).min(w / 2.0)
            };
            let mut points = Vec::new();
            for (cx, cy, angle) in [
                (x + w - radius, y + radius, -90.0_f64),
                (x + w - radius, y + h - radius, 0.0),
                (x + radius, y + h - radius, 90.0),
                (x + radius, y + radius, 180.0),
            ] {
                for step in 0..=12 {
                    let theta = (angle + step as f64 * 7.5).to_radians();
                    points.push(Point {
                        x: cx + radius * theta.cos(),
                        y: cy + radius * theta.sin(),
                    });
                }
            }
            points
        }
        Shape::Cylinder => {
            let cap = (h * 0.18).min(10.0);
            let mut points = ellipse(
                Rect {
                    x,
                    y,
                    width: w,
                    height: cap * 2.0,
                },
                std::f64::consts::PI,
                std::f64::consts::PI,
                48,
            );
            points.extend(ellipse(
                Rect {
                    x,
                    y: y + h - cap * 2.0,
                    width: w,
                    height: cap * 2.0,
                },
                0.0,
                std::f64::consts::PI,
                48,
            ));
            points
        }
        Shape::Diamond => vec![
            point(0.5, 0.0),
            point(1.0, 0.5),
            point(0.5, 1.0),
            point(0.0, 0.5),
        ],
        Shape::Hexagon => vec![
            point(0.16, 0.0),
            point(0.84, 0.0),
            point(1.0, 0.5),
            point(0.84, 1.0),
            point(0.16, 1.0),
            point(0.0, 0.5),
        ],
        Shape::Asymmetric => vec![
            point(0.0, 0.0),
            point(1.0, 0.0),
            point(1.0, 1.0),
            point(0.0, 1.0),
            point(0.16, 0.5),
        ],
        Shape::Parallelogram => vec![
            point(0.16, 0.0),
            point(1.0, 0.0),
            point(0.84, 1.0),
            point(0.0, 1.0),
        ],
        Shape::ParallelogramReverse => vec![
            point(0.0, 0.0),
            point(0.84, 0.0),
            point(1.0, 1.0),
            point(0.16, 1.0),
        ],
        Shape::Subroutine | Shape::Text => vec![
            point(0.0, 0.0),
            point(1.0, 0.0),
            point(1.0, 1.0),
            point(0.0, 1.0),
        ],
        Shape::Trapezoid => vec![
            point(0.14, 0.0),
            point(0.86, 0.0),
            point(1.0, 1.0),
            point(0.0, 1.0),
        ],
        Shape::TrapezoidReverse => vec![
            point(0.0, 0.0),
            point(1.0, 0.0),
            point(0.86, 1.0),
            point(0.14, 1.0),
        ],
        Shape::Document => document_outline(r),
        Shape::Cloud => cloud_outline(r),
        Shape::Delay => delay_outline(r),
        Shape::NotchedRectangle => notched_rect_outline(r),
        Shape::ManualInput => {
            let drop = (h * 0.22).clamp(6.0, 14.0).min(h * 0.4);
            vec![
                Point { x, y: y + drop },
                Point { x: x + w, y },
                Point { x: x + w, y: y + h },
                Point { x, y: y + h },
            ]
        }
        Shape::Comment => {
            let radius = 8.0_f64.min(h / 2.0).min(w / 2.0);
            rounded_rect_points(r, radius)
        }
    }
}

pub(crate) fn details(shape: Shape, r: Rect) -> Vec<Vec<Point>> {
    match shape {
        Shape::Cylinder => vec![ellipse(
            Rect {
                height: (r.height * 0.36).min(20.0),
                ..r
            },
            0.0,
            std::f64::consts::PI,
            48,
        )],
        Shape::DoubleCircle => {
            let mut inner = outline(
                Shape::Circle,
                Rect {
                    x: r.x + 5.0,
                    y: r.y + 5.0,
                    width: r.width - 10.0,
                    height: r.height - 10.0,
                },
            );
            inner.push(inner[0]);
            vec![inner]
        }
        Shape::Subroutine => [r.x + 7.0, r.x + r.width - 7.0]
            .into_iter()
            .map(|x| {
                vec![
                    Point { x, y: r.y },
                    Point {
                        x,
                        y: r.y + r.height,
                    },
                ]
            })
            .collect(),
        Shape::Document => {
            // 文档底部轻盈叠页微弧线，强化文档辨识度且不触碰正文。
            let wave_amp = (r.height * 0.11).clamp(3.0, 7.0).min(r.height * 0.2);
            let inset_x = 3.0_f64.min(r.width * 0.12);
            let span_w = (r.width - inset_x * 2.0).max(2.0);
            let base_y = r.y + r.height - wave_amp - 3.5;
            let pts: Vec<Point> = (0..=24)
                .map(|i| {
                    let t = i as f64 / 24.0;
                    let px = r.x + inset_x + span_w * t;
                    let py = (base_y + wave_amp * 0.65 * (t * std::f64::consts::TAU).sin())
                        .clamp(r.y + 2.0, r.y + r.height - 1.0);
                    Point { x: px, y: py }
                })
                .collect();
            vec![pts]
        }
        Shape::Comment => {
            // 左侧柔和强调花括号折线。
            let pad_y = 4.0_f64.min(r.height * 0.15);
            let top = r.y + pad_y;
            let bot = r.y + r.height - pad_y;
            let mid = (top + bot) / 2.0;
            let bx = r.x + 5.0_f64.min(r.width * 0.18);
            let tip_x = (r.x + 1.5).min(bx);
            let inner_x = (r.x + 9.0).min(r.x + r.width - 2.0);
            let neck = ((bot - top) * 0.12).clamp(2.5, 5.0);
            vec![vec![
                Point { x: inner_x, y: top },
                Point {
                    x: bx,
                    y: top + 1.5,
                },
                Point {
                    x: bx,
                    y: mid - neck,
                },
                Point { x: tip_x, y: mid },
                Point {
                    x: bx,
                    y: mid + neck,
                },
                Point {
                    x: bx,
                    y: bot - 1.5,
                },
                Point { x: inner_x, y: bot },
            ]]
        }
        _ => vec![],
    }
}

fn rounded_rect_points(r: Rect, radius: f64) -> Vec<Point> {
    let (x, y, w, h) = (r.x, r.y, r.width, r.height);
    let mut points = Vec::new();
    for (cx, cy, angle) in [
        (x + w - radius, y + radius, -90.0_f64),
        (x + w - radius, y + h - radius, 0.0),
        (x + radius, y + h - radius, 90.0),
        (x + radius, y + radius, 180.0),
    ] {
        for step in 0..=10 {
            let theta = (angle + step as f64 * 9.0).to_radians();
            points.push(Point {
                x: cx + radius * theta.cos(),
                y: cy + radius * theta.sin(),
            });
        }
    }
    points
}

fn document_outline(r: Rect) -> Vec<Point> {
    let (x, y, w, h) = (r.x, r.y, r.width, r.height);
    let cr = 6.0_f64.min(w * 0.18).min(h * 0.18);
    let wave_amp = (h * 0.11).clamp(3.0, 7.0).min(h * 0.22);
    let mut points = Vec::new();
    // 左上圆角
    for step in 0..=8 {
        let theta = (180.0 + step as f64 * 11.25).to_radians();
        points.push(Point {
            x: x + cr + cr * theta.cos(),
            y: y + cr + cr * theta.sin(),
        });
    }
    // 右上圆角
    for step in 0..=8 {
        let theta = (-90.0 + step as f64 * 11.25).to_radians();
        points.push(Point {
            x: x + w - cr + cr * theta.cos(),
            y: y + cr + cr * theta.sin(),
        });
    }
    // 底部柔和正弦波浪（从右到左，严格落在 [y + h - 2*wave_amp, y + h] 内）
    let wave_steps = 36usize;
    for step in 0..=wave_steps {
        let t = step as f64 / wave_steps as f64;
        let px = x + w * (1.0 - t);
        let py = (y + h - wave_amp + wave_amp * ((1.0 - t) * std::f64::consts::TAU).sin())
            .clamp(y + cr, y + h);
        points.push(Point { x: px, y: py });
    }
    points
}

type CubicSegment = ((f64, f64), (f64, f64), (f64, f64), (f64, f64));

fn cloud_outline(r: Rect) -> Vec<Point> {
    // 6 段三次贝塞尔平滑云朵轮廓，采样后精确归一化至 [0, 1]×[0, 1] 以严格包络于 r。
    let segments: [CubicSegment; 6] = [
        ((0.22, 0.94), (0.04, 0.94), (0.00, 0.72), (0.09, 0.56)),
        ((0.09, 0.56), (0.05, 0.34), (0.19, 0.17), (0.34, 0.23)),
        ((0.34, 0.23), (0.40, 0.00), (0.64, 0.00), (0.70, 0.23)),
        ((0.70, 0.23), (0.85, 0.17), (0.97, 0.34), (0.91, 0.56)),
        ((0.91, 0.56), (1.01, 0.72), (0.96, 0.94), (0.78, 0.94)),
        ((0.78, 0.94), (0.60, 1.00), (0.40, 1.00), (0.22, 0.94)),
    ];
    let steps = 14usize;
    let mut raw = Vec::with_capacity(segments.len() * steps);
    for &(p0, p1, p2, p3) in &segments {
        for s in 0..steps {
            let t = s as f64 / steps as f64;
            let mt = 1.0 - t;
            let u = mt * mt * mt * p0.0
                + 3.0 * mt * mt * t * p1.0
                + 3.0 * mt * t * t * p2.0
                + t * t * t * p3.0;
            let v = mt * mt * mt * p0.1
                + 3.0 * mt * mt * t * p1.1
                + 3.0 * mt * t * t * p2.1
                + t * t * t * p3.1;
            raw.push((u, v));
        }
    }
    let min_u = raw.iter().map(|p| p.0).fold(f64::INFINITY, f64::min);
    let max_u = raw.iter().map(|p| p.0).fold(f64::NEG_INFINITY, f64::max);
    let min_v = raw.iter().map(|p| p.1).fold(f64::INFINITY, f64::min);
    let max_v = raw.iter().map(|p| p.1).fold(f64::NEG_INFINITY, f64::max);
    let du = (max_u - min_u).max(1e-6);
    let dv = (max_v - min_v).max(1e-6);
    raw.into_iter()
        .map(|(u, v)| Point {
            x: r.x + ((u - min_u) / du) * r.width,
            y: r.y + ((v - min_v) / dv) * r.height,
        })
        .collect()
}

fn delay_outline(r: Rect) -> Vec<Point> {
    let (x, y, w, h) = (r.x, r.y, r.width, r.height);
    let lr = 4.0_f64.min(w * 0.15).min(h / 2.0);
    let rr = (h / 2.0).min(w * 0.45);
    let mut points = Vec::new();
    // 左上小圆角
    for step in 0..=6 {
        let theta = (180.0 + step as f64 * 15.0).to_radians();
        points.push(Point {
            x: x + lr + lr * theta.cos(),
            y: y + lr + lr * theta.sin(),
        });
    }
    // 右侧半圆（D 形）
    let right_cx = x + w - rr;
    let right_cy = y + h / 2.0;
    for step in 0..=24 {
        let theta = (-90.0 + step as f64 * 7.5).to_radians();
        points.push(Point {
            x: right_cx + rr * theta.cos(),
            y: right_cy + (h / 2.0) * theta.sin(),
        });
    }
    // 左下小圆角
    for step in 0..=6 {
        let theta = (90.0 + step as f64 * 15.0).to_radians();
        points.push(Point {
            x: x + lr + lr * theta.cos(),
            y: y + h - lr + lr * theta.sin(),
        });
    }
    points
}

fn notched_rect_outline(r: Rect) -> Vec<Point> {
    let (x, y, w, h) = (r.x, r.y, r.width, r.height);
    let cut = (h * 0.30).clamp(8.0, 15.0).min(w * 0.28).min(h * 0.45);
    let cr = 6.0_f64.min(w * 0.15).min(h * 0.25);
    let mut points = vec![Point { x: x + cut, y }];
    for (cx, cy, angle) in [
        (x + w - cr, y + cr, -90.0_f64),
        (x + w - cr, y + h - cr, 0.0),
        (x + cr, y + h - cr, 90.0),
    ] {
        for step in 0..=8 {
            let theta = (angle + step as f64 * 11.25).to_radians();
            points.push(Point {
                x: cx + cr * theta.cos(),
                y: cy + cr * theta.sin(),
            });
        }
    }
    points.push(Point { x, y: y + cut });
    points
}

fn ellipse(r: Rect, start: f64, sweep: f64, steps: usize) -> Vec<Point> {
    (0..=steps)
        .map(|step| {
            let theta = start + sweep * step as f64 / steps as f64;
            Point {
                x: r.x + r.width / 2.0 * (1.0 + theta.cos()),
                y: r.y + r.height / 2.0 * (1.0 + theta.sin()),
            }
        })
        .collect()
}

// fixed 是与末段垂直的轴坐标；positive 选择轮廓的右侧或下侧。
pub(crate) fn port(shape: Shape, r: Rect, vertical: bool, fixed: f64, positive: bool) -> Point {
    let points = outline(shape, r);
    let mut values = Vec::new();
    for (a, b) in points
        .iter()
        .zip(points.iter().cycle().skip(1))
        .take(points.len())
    {
        let (a_fixed, b_fixed, a_value, b_value) = if vertical {
            (a.x, b.x, a.y, b.y)
        } else {
            (a.y, b.y, a.x, b.x)
        };
        if (b_fixed - a_fixed).abs() < 1e-9 {
            if (a_fixed - fixed).abs() < 1e-6 {
                values.extend([a_value, b_value]);
            }
        } else {
            let t = (fixed - a_fixed) / (b_fixed - a_fixed);
            if (-1e-6..=1.0 + 1e-6).contains(&t) {
                values.push(a_value + (b_value - a_value) * t);
            }
        }
    }
    let mut value = if positive {
        values.into_iter().fold(f64::NEG_INFINITY, f64::max)
    } else {
        values.into_iter().fold(f64::INFINITY, f64::min)
    };
    if !value.is_finite() {
        value = if vertical {
            if positive { r.y + r.height } else { r.y }
        } else if positive {
            r.x + r.width
        } else {
            r.x
        };
    }
    if vertical {
        Point { x: fixed, y: value }
    } else {
        Point { x: value, y: fixed }
    }
}
