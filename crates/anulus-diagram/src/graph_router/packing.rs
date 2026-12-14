//! 在最终折线上联合选择关系名和基数的位置。按与线平行的空闲区间取候选，
//! 先处理选择最少的标签，避免长边的关系名占用短边唯一可用的端口旁空白。
use crate::{Point, Rect};

pub(crate) struct Pill {
    pub edge: usize,
    pub size: (f64, f64),
    pub endpoint: Option<Point>,
    pub preferred: Option<Rect>,
}

pub(crate) struct Corridor<'a> {
    pub canvas: (f64, f64),
    pub paths: &'a [Vec<Point>],
    pub obstacles: &'a [Rect],
    /// 非容器卡片列表，用于归属视线不得穿卡检查。
    pub cards: &'a [Rect],
}

fn transpose(r: Rect) -> Rect {
    Rect {
        x: r.y,
        y: r.x,
        width: r.height,
        height: r.width,
    }
}

fn bounds(a: Point, b: Point) -> Rect {
    Rect {
        x: a.x.min(b.x),
        y: a.y.min(b.y),
        width: (a.x - b.x).abs(),
        height: (a.y - b.y).abs(),
    }
}

pub(crate) fn markers(paths: &[Vec<Point>], reach: f64) -> Vec<Rect> {
    paths
        .iter()
        .filter(|p| p.len() >= 2)
        .flat_map(|p| {
            let n = p.len();
            [(p[0], p[1]), (p[n - 1], p[n - 2])].map(|(a, b)| {
                let vertical = (a.x - b.x).abs() < 0.01;
                let mut r = bounds(
                    a,
                    Point {
                        x: if vertical {
                            a.x
                        } else {
                            a.x + reach * (b.x - a.x).signum()
                        },
                        y: if vertical {
                            a.y + reach * (b.y - a.y).signum()
                        } else {
                            a.y
                        },
                    },
                );
                if vertical {
                    r.x -= 6.;
                    r.width = 12.;
                } else {
                    r.y -= 6.;
                    r.height = 12.;
                }
                r
            })
        })
        .collect()
}

impl Corridor<'_> {
    fn choices(&self, pill: &Pill) -> Vec<Rect> {
        let mut candidates = Vec::new();
        let (w, h) = pill.size;
        let mut blocked = self.obstacles.to_vec();
        for (i, path) in self.paths.iter().enumerate() {
            if i != pill.edge {
                blocked.extend(path.windows(2).map(|p| bounds(p[0], p[1])));
            }
        }
        let max_drift = if self.canvas.0 >= 240.0 {
            super::label::REGULAR_MAX_DISTANCE
        } else {
            24.0
        };
        let gaps: &[f64] = if self.canvas.0 >= 240.0 {
            &[3., 7., 12., 17.]
        } else {
            &[3., 7., 12., 17., 23.]
        };
        for pair in self.paths[pill.edge].windows(2) {
            let seg = bounds(pair[0], pair[1]);
            let vertical = seg.height > seg.width;
            let flip = |r| if vertical { transpose(r) } else { r };
            let line = flip(seg);
            let (width, height, limit, across) = if vertical {
                (h, w, self.canvas.1, self.canvas.0)
            } else {
                (w, h, self.canvas.0, self.canvas.1)
            };
            let ideal = line.x + (line.width - width) * 0.5;
            let low = (line.x - width - max_drift).max(2.);
            let high = (line.x + line.width + max_drift).min(limit - width - 2.);
            if low > high || height + 4. > across {
                continue;
            }
            let mut bands = vec![line.y - height * 0.5];
            for &gap in gaps {
                bands.extend([line.y + gap, line.y - height - gap]);
            }
            for y in bands {
                let y = y.clamp(2., across - height - 2.);
                // 每个投影区间表示胶囊左边缘不可落入的范围，含线宽与净空。
                let mut denied: Vec<_> = blocked
                    .iter()
                    .copied()
                    .map(flip)
                    .filter(|r| y < r.y + r.height + 1. && y + height > r.y - 1.)
                    .map(|r| (r.x - width - 1., r.x + r.width + 1.))
                    .collect();
                denied.sort_by(|a, b| a.0.total_cmp(&b.0));
                let mut start = low;
                for (end, next) in denied.into_iter().chain([(high, high + 1.)]) {
                    if start > high {
                        break;
                    }
                    let stop = end.min(high);
                    if start <= stop {
                        let anchor = pill
                            .endpoint
                            .map_or(ideal, |p| (if vertical { p.y } else { p.x }) - width * 0.5);
                        for x in [anchor.clamp(start, stop), start, stop, (start + stop) * 0.5] {
                            let r = flip(Rect {
                                x,
                                y,
                                width,
                                height,
                            });
                            let distance = (line.x - x - width)
                                .max(x - line.x - line.width)
                                .max(0.)
                                .max(y - line.y)
                                .max(line.y - y - height);
                            if distance > max_drift + 0.01
                                || !super::label::attribution_clear(
                                    r, pill.edge, self.paths, self.cards,
                                )
                            {
                                continue;
                            }
                            let score = if let Some(p) = pill.endpoint {
                                let d = (r.x + w * 0.5 - p.x).hypot(r.y + h * 0.5 - p.y);
                                d + distance * 0.4
                            } else {
                                distance * 2.5 + (x - ideal).abs() * 0.15
                                    - line.width.min(140.) * 0.15
                            };
                            candidates.push((score, r));
                        }
                    }
                    start = start.max(next);
                }
            }
        }
        if let Some(r) = pill.preferred
            && !blocked.iter().any(|other| r.intersects(*other))
            && super::label::distance_to_path(r, &self.paths[pill.edge]) <= max_drift + 0.01
            && super::label::attribution_clear(r, pill.edge, self.paths, self.cards)
        {
            candidates.push((-100., r));
        }
        candidates.sort_by(|a, b| a.0.total_cmp(&b.0));
        let mut distinct: Vec<Rect> = Vec::new();
        for (_, r) in candidates {
            if !distinct
                .iter()
                .any(|q| (q.x - r.x).abs() < 3. && (q.y - r.y).abs() < 3.)
            {
                distinct.push(r);
                if distinct.len() == 64 {
                    break;
                }
            }
        }
        distinct
    }

    pub fn pack(&self, pills: &[Pill]) -> Vec<Rect> {
        let options: Vec<_> = pills.iter().map(|p| self.choices(p)).collect();
        let mut placed = vec![None; pills.len()];
        let mut budget = 4096;
        if pills.len() <= 64 && search(&options, &mut placed, &mut budget) {
            return placed.into_iter().flatten().collect();
        }
        // 无完整解时也保留所有文字，在画布内按冲突最少的顺序放置。
        let mut order: Vec<_> = (0..pills.len()).collect();
        order.sort_by_key(|&i| options[i].len());
        for i in order {
            let pill = &pills[i];
            let best = options[i]
                .iter()
                .min_by_key(|r| {
                    placed
                        .iter()
                        .flatten()
                        .filter(|q| r.intersects(**q))
                        .count()
                })
                .copied();
            placed[i] = Some(best.or(pill.preferred).unwrap_or_else(|| {
                let p = pill.endpoint.unwrap_or_default();
                let (width, height) = pill.size;
                Rect {
                    x: (p.x - width * 0.5).clamp(0., (self.canvas.0 - width).max(0.)),
                    y: (p.y - height * 0.5).clamp(0., (self.canvas.1 - height).max(0.)),
                    width,
                    height,
                }
            }));
        }
        placed.into_iter().flatten().collect()
    }
}

fn search(options: &[Vec<Rect>], placed: &mut [Option<Rect>], budget: &mut usize) -> bool {
    let next = options
        .iter()
        .enumerate()
        .filter(|(i, _)| placed[*i].is_none())
        .map(|(i, list)| {
            (
                i,
                list.iter()
                    .copied()
                    .filter(|r| !placed.iter().flatten().any(|q| r.intersects(*q)))
                    .collect::<Vec<_>>(),
            )
        })
        .min_by_key(|(_, free)| free.len());
    let Some((i, free)) = next else { return true };
    for r in free {
        if *budget == 0 {
            break;
        }
        *budget -= 1;
        placed[i] = Some(r);
        if search(options, placed, budget) {
            return true;
        }
        placed[i] = None;
    }
    false
}
