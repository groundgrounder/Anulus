use fontdb::{Database, Family, ID, Query, Source, Weight};
use serde::Serialize;
use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::Arc;
use unicode_segmentation::UnicodeSegmentation;

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct FontInfo {
    pub family: String,
    pub postscript_name: String,
    pub weight: u16,
}

#[derive(Clone, Debug)]
pub struct MeasuredRun {
    pub text: String,
    pub width: f64,
    pub font_family: String,
}

#[derive(Clone, Debug, Default)]
pub struct Measurement {
    pub width: f64,
    pub ascent: f64,
    pub descent: f64,
    pub runs: Vec<MeasuredRun>,
}

pub trait FontMetrics {
    fn measure(&mut self, text: &str, size: f64, weight: u16) -> Measurement;
    fn measure_code(&mut self, text: &str, size: f64) -> Measurement {
        self.measure(text, size, 400)
    }
    fn used_fonts(&self) -> Vec<FontInfo>;
    fn reference_fonts_available(&self) -> bool {
        false
    }
}

/// 只用于结构、几何和稳定性测试，不参与 CLI 渲染。
#[derive(Default)]
pub struct DeterministicMetrics;

impl FontMetrics for DeterministicMetrics {
    fn measure(&mut self, text: &str, size: f64, _weight: u16) -> Measurement {
        let width = text
            .graphemes(true)
            .map(|g| {
                if g == " " {
                    0.28
                } else if g.is_ascii() {
                    0.55
                } else {
                    1.0
                }
            })
            .sum::<f64>()
            * size;
        Measurement {
            width,
            ascent: size * 0.8,
            descent: size * 0.2,
            runs: vec![MeasuredRun {
                text: text.into(),
                width,
                font_family: "Deterministic".into(),
            }],
        }
    }
    fn used_fonts(&self) -> Vec<FontInfo> {
        vec![FontInfo {
            family: "Deterministic".into(),
            postscript_name: "Deterministic".into(),
            weight: 400,
        }]
    }
}

type FontData = Arc<dyn AsRef<[u8]> + Send + Sync>;

struct LoadedFace {
    data: FontData,
    index: u32,
    family: String,
    postscript: String,
}

/// 系统字体度量缓存上限；超限时清空重建，避免长会话流式重排中常驻内存无限增长。
const MAX_MEASURE_CACHE_ENTRIES: usize = 16_384;
/// 字符字体选型缓存上限。
const MAX_SELECTION_CACHE_ENTRIES: usize = 16_384;
/// 常驻私有字体文件字节上限；超出后按需只读映射整形，不再把整文件留在堆上。
const MAX_CACHED_FONT_BYTES: usize = 48 * 1024 * 1024;

/// 系统字体发现 + OpenType 整形。对象可复用，整形缓存只在内存中，不写笔记目录。
pub struct SystemFonts {
    db: Database,
    faces: HashMap<ID, LoadedFace>,
    files: HashMap<PathBuf, FontData>,
    cached_file_bytes: usize,
    selections: HashMap<(char, u16, bool), ID>,
    cache: HashMap<(String, u64, u16, bool), Measurement>,
    used: BTreeMap<(String, u16), FontInfo>,
    fallback_id: ID,
    ui: String,
    cjk: String,
    monospace: String,
    reference: bool,
}

impl SystemFonts {
    pub fn new() -> Result<Self, String> {
        let mut db = Database::new();
        db.load_system_fonts();
        #[cfg(target_os = "android")]
        if db.faces().next().is_none() {
            db.load_fonts_dir("/system/fonts");
        }
        Self::from_database(db)
    }

    /// 从显式字体文件路径集合构建字体库；跳过不存在或损坏的单个文件，全部无效时返回错误。
    pub fn from_paths(paths: &[PathBuf]) -> Result<Self, String> {
        let mut db = Database::new();
        for path in paths {
            let _ = db.load_font_file(path);
        }
        if db.faces().next().is_none() {
            return Err("No readable font file was provided".into());
        }
        Self::from_database(db)
    }

    fn from_database(db: Database) -> Result<Self, String> {
        let find = |names: &[&str]| {
            names
                .iter()
                .find(|name| {
                    db.faces()
                        .any(|f| f.families.iter().any(|(n, _)| n == **name))
                })
                .map(|s| s.to_string())
        };
        let first_id = db
            .faces()
            .next()
            .map(|face| face.id)
            .ok_or("No readable system font is available")?;
        let ui = find(&[
            ".AppleSystemUIFont",
            "System Font",
            "SF Pro",
            "SF Pro Text",
            "Segoe UI",
            "Cantarell",
            #[cfg(target_os = "android")]
            "Roboto",
            "Noto Sans",
            "DejaVu Sans",
            "Arial",
        ])
        .or_else(|| {
            db.faces().find_map(|f| {
                f.families
                    .first()
                    .map(|(n, _)| n.clone())
                    .filter(|n| !n.is_empty())
                    .or_else(|| {
                        (!f.post_script_name.is_empty()).then(|| f.post_script_name.clone())
                    })
            })
        })
        .unwrap_or_else(|| "sans-serif".into());
        let cjk = find(&[
            "PingFang SC",
            "Noto Sans CJK SC",
            "Noto Sans SC",
            "Microsoft YaHei",
            "Hiragino Sans GB",
        ])
        .unwrap_or_else(|| ui.clone());
        let monospace = find(&[
            "Menlo",
            ".AppleSystemUIFontMonospaced",
            "SF Mono",
            "Cascadia Mono",
            #[cfg(target_os = "android")]
            "Droid Sans Mono",
            #[cfg(target_os = "android")]
            "Roboto Mono",
            "Noto Sans Mono",
            "DejaVu Sans Mono",
            "Liberation Mono",
        ])
        .unwrap_or_else(|| ui.clone());
        let reference =
            (ui == ".AppleSystemUIFont" || ui == "System Font" || ui.starts_with("SF Pro"))
                && cjk == "PingFang SC";
        let mut fonts = Self {
            db,
            faces: HashMap::new(),
            files: HashMap::new(),
            cached_file_bytes: 0,
            selections: HashMap::new(),
            cache: HashMap::new(),
            used: BTreeMap::new(),
            fallback_id: first_id,
            ui,
            cjk,
            monospace,
            reference,
        };
        fonts.init_fallback_face()?;
        Ok(fonts)
    }

    fn init_fallback_face(&mut self) -> Result<(), String> {
        let mut preferred = Vec::new();
        for family in [self.ui.clone(), self.cjk.clone(), self.monospace.clone()] {
            if let Some(id) = self.db.query(&Query {
                families: &[Family::Name(&family)],
                weight: Weight(400),
                ..Query::default()
            }) && !preferred.contains(&id)
            {
                preferred.push(id);
            }
        }
        for (idx, id) in preferred.into_iter().enumerate() {
            if self.load(id) {
                self.fallback_id = id;
                if idx > 0
                    && let Some(loaded) = self.faces.get(&id)
                {
                    self.ui = loaded.family.clone();
                }
                return Ok(());
            }
        }
        let all_ids: Vec<ID> = self.db.faces().map(|face| face.id).collect();
        for id in all_ids {
            if self.load(id) {
                self.fallback_id = id;
                if let Some(loaded) = self.faces.get(&id) {
                    self.ui = loaded.family.clone();
                }
                return Ok(());
            }
        }
        Err("No readable font face could be loaded".into())
    }

    fn load(&mut self, id: ID) -> bool {
        if self.faces.contains_key(&id) {
            return true;
        }
        if self.files.is_empty() {
            self.cached_file_bytes = 0;
        }
        let Some(info) = self.db.face(id) else {
            return false;
        };
        let index = info.index;
        let family = face_family(info, &self.ui);
        let postscript = info.post_script_name.clone();
        let data: FontData = match &info.source {
            Source::Binary(data) | Source::SharedFile(_, data) => data.clone(),
            Source::File(path) => {
                if let Some(data) = self.files.get(path) {
                    data.clone()
                } else {
                    let exempt = id == self.fallback_id || self.faces.is_empty();
                    let Ok(metadata) = std::fs::metadata(path) else {
                        return false;
                    };
                    if !exempt
                        && self
                            .cached_file_bytes
                            .saturating_add(usize::try_from(metadata.len()).unwrap_or(usize::MAX))
                            > MAX_CACHED_FONT_BYTES
                    {
                        return false;
                    }
                    let Ok(bytes) = std::fs::read(path) else {
                        return false;
                    };
                    let length = bytes.len();
                    if !exempt
                        && self.cached_file_bytes.saturating_add(length) > MAX_CACHED_FONT_BYTES
                    {
                        return false;
                    }
                    let data: FontData = Arc::new(bytes);
                    self.cached_file_bytes = self.cached_file_bytes.saturating_add(length);
                    self.files.insert(path.clone(), data.clone());
                    data
                }
            }
        };
        if rustybuzz::Face::from_slice(data.as_ref().as_ref(), index)
            .is_none_or(|face| face.units_per_em() == 0)
        {
            return false;
        }
        self.faces.insert(
            id,
            LoadedFace {
                data,
                index,
                family,
                postscript,
            },
        );
        true
    }

    fn supports(&mut self, id: ID, ch: char) -> bool {
        if let Some(loaded) = self.faces.get(&id) {
            return rustybuzz::Face::from_slice(loaded.data.as_ref().as_ref(), loaded.index)
                .is_some_and(|face| face.units_per_em() > 0 && face.glyph_index(ch).is_some());
        }
        self.db
            .with_face_data(id, |data, index| {
                rustybuzz::Face::from_slice(data, index)
                    .is_some_and(|face| face.units_per_em() > 0 && face.glyph_index(ch).is_some())
            })
            .unwrap_or(false)
    }

    fn select(&mut self, ch: char, weight: u16, monospace: bool) -> ID {
        if let Some(id) = self.selections.get(&(ch, weight, monospace)) {
            return *id;
        }
        let primary = if ch.is_ascii() {
            if monospace { &self.monospace } else { &self.ui }
        } else {
            &self.cjk
        };
        let mut candidates = self
            .db
            .query(&Query {
                families: &[Family::Name(primary)],
                weight: Weight(weight),
                ..Query::default()
            })
            .into_iter()
            .collect::<Vec<_>>();
        candidates.extend(self.db.query(&Query {
            families: &[Family::Name(&self.ui)],
            weight: Weight(weight),
            ..Query::default()
        }));
        let primary_id = candidates.first().copied().unwrap_or(self.fallback_id);
        let mut selected = candidates.iter().copied().find(|id| self.supports(*id, ch));
        if selected.is_none() {
            // 明确选择彩色 emoji 字体，避免 LastResort 的全字符占位抢先命中。
            selected = self
                .db
                .query(&Query {
                    families: &[
                        Family::Name("Apple Color Emoji"),
                        Family::Name("Noto Color Emoji"),
                    ],
                    ..Query::default()
                })
                .filter(|id| self.supports(*id, ch));
        }
        if selected.is_none() {
            candidates = self
                .db
                .faces()
                .filter(|f| f.weight.0 == 400 && !f.post_script_name.contains("LastResort"))
                .map(|f| f.id)
                .collect();
            selected = candidates.into_iter().find(|id| self.supports(*id, ch));
        }
        let mut id = selected.unwrap_or(primary_id);
        if !self.load(id) && self.db.face(id).is_none() {
            id = self.fallback_id;
            let _ = self.load(id);
        }
        if self.selections.len() >= MAX_SELECTION_CACHE_ENTRIES {
            self.selections.clear();
        }
        self.selections.insert((ch, weight, monospace), id);
        id
    }
}

fn face_family(info: &fontdb::FaceInfo, ui: &str) -> String {
    info.families
        .first()
        .map(|(name, _)| name.clone())
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| {
            if info.post_script_name.is_empty() {
                ui.to_owned()
            } else {
                info.post_script_name.clone()
            }
        })
}

fn shape_face_data(
    data: &[u8],
    index: u32,
    text: &str,
    size: f64,
    weight: u16,
) -> Option<(f64, f64, f64)> {
    let mut face = rustybuzz::Face::from_slice(data, index)?;
    let upem = f64::from(face.units_per_em());
    if !upem.is_finite() || upem <= 0.0 {
        return None;
    }
    face.set_variations(&[
        rustybuzz::Variation {
            tag: rustybuzz::ttf_parser::Tag::from_bytes(b"wght"),
            value: weight as f32,
        },
        rustybuzz::Variation {
            tag: rustybuzz::ttf_parser::Tag::from_bytes(b"opsz"),
            value: size as f32,
        },
    ]);
    let scale = size / upem;
    let ascent = (f64::from(face.ascender()) * scale).max(0.0);
    let descent = (-f64::from(face.descender()) * scale).max(0.0);
    let mut buffer = rustybuzz::UnicodeBuffer::new();
    buffer.push_str(text);
    buffer.guess_segment_properties();
    let glyphs = rustybuzz::shape(&face, &[], buffer);
    let width = (glyphs
        .glyph_positions()
        .iter()
        .map(|p| f64::from(p.x_advance))
        .sum::<f64>()
        * scale)
        .max(0.0);
    if !width.is_finite() || !ascent.is_finite() || !descent.is_finite() {
        return None;
    }
    Some((width, ascent, descent))
}

impl SystemFonts {
    fn shape_with_face(
        &mut self,
        id: ID,
        text: &str,
        size: f64,
        weight: u16,
    ) -> Option<(f64, f64, f64, MeasuredRun)> {
        if !self.faces.contains_key(&id) {
            let _ = self.load(id);
        }
        if let Some(loaded) = self.faces.get(&id) {
            let data = loaded.data.clone();
            let index = loaded.index;
            let family = loaded.family.clone();
            let postscript = loaded.postscript.clone();
            let (width, ascent, descent) =
                shape_face_data(data.as_ref().as_ref(), index, text, size, weight)?;
            self.used.insert(
                (postscript.clone(), weight),
                FontInfo {
                    family: family.clone(),
                    postscript_name: postscript,
                    weight,
                },
            );
            return Some((
                width,
                ascent,
                descent,
                MeasuredRun {
                    text: text.to_owned(),
                    width,
                    font_family: family,
                },
            ));
        }
        let info = self.db.face(id)?;
        let family = face_family(info, &self.ui);
        let postscript = info.post_script_name.clone();
        let (width, ascent, descent) = self
            .db
            .with_face_data(id, |data, index| {
                shape_face_data(data, index, text, size, weight)
            })
            .flatten()?;
        self.used.insert(
            (postscript.clone(), weight),
            FontInfo {
                family: family.clone(),
                postscript_name: postscript,
                weight,
            },
        );
        Some((
            width,
            ascent,
            descent,
            MeasuredRun {
                text: text.to_owned(),
                width,
                font_family: family,
            },
        ))
    }

    fn measure_style(
        &mut self,
        text: &str,
        size: f64,
        weight: u16,
        monospace: bool,
    ) -> Measurement {
        let key = (text.into(), size.to_bits(), weight, monospace);
        if let Some(measured) = self.cache.get(&key) {
            return measured.clone();
        }
        let mut groups: Vec<(ID, String)> = Vec::new();
        for grapheme in text.graphemes(true) {
            let Some(ch) = grapheme.chars().next() else {
                continue;
            };
            let id = self.select(ch, weight, monospace);
            if let Some((last_id, value)) = groups.last_mut().filter(|(last, _)| *last == id) {
                let _ = last_id;
                value.push_str(grapheme);
            } else {
                groups.push((id, grapheme.into()));
            }
        }
        let mut result = Measurement::default();
        for (id, text) in groups {
            let shaped = self.shape_with_face(id, &text, size, weight).or_else(|| {
                (id != self.fallback_id)
                    .then(|| self.shape_with_face(self.fallback_id, &text, size, weight))
                    .flatten()
            });
            if let Some((width, ascent, descent, run)) = shaped {
                result.width += width;
                result.ascent = result.ascent.max(ascent);
                result.descent = result.descent.max(descent);
                result.runs.push(run);
            } else {
                let approx = DeterministicMetrics.measure(&text, size, weight);
                result.width += approx.width;
                result.ascent = result.ascent.max(approx.ascent);
                result.descent = result.descent.max(approx.descent);
                for mut run in approx.runs {
                    run.font_family = self.ui.clone();
                    result.runs.push(run);
                }
            }
        }
        if self.cache.len() >= MAX_MEASURE_CACHE_ENTRIES {
            self.cache.clear();
        }
        self.cache.insert(key, result.clone());
        result
    }
}

impl FontMetrics for SystemFonts {
    fn measure(&mut self, text: &str, size: f64, weight: u16) -> Measurement {
        self.measure_style(text, size, weight, false)
    }
    fn measure_code(&mut self, text: &str, size: f64) -> Measurement {
        self.measure_style(text, size, 400, true)
    }
    fn used_fonts(&self) -> Vec<FontInfo> {
        self.used.values().cloned().collect()
    }
    fn reference_fonts_available(&self) -> bool {
        self.reference
    }
}

impl SystemFonts {
    /// 返回当前已缓存的字体度量条目数（用于诊断与内存边界回归测试）。
    pub fn cached_measurements(&self) -> usize {
        self.cache.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_system_font_paths() -> Vec<PathBuf> {
        let mut db = Database::new();
        db.load_system_fonts();
        let mut paths = Vec::new();
        for face in db.faces() {
            if let Source::File(path) = &face.source
                && !paths.contains(path)
            {
                paths.push(path.clone());
                if paths.len() >= 12 {
                    break;
                }
            }
        }
        paths
    }

    #[test]
    fn from_paths_rejects_empty_and_invalid_files() {
        assert!(SystemFonts::from_paths(&[]).is_err());

        let missing = PathBuf::from("/nonexistent/anulus-font-test-missing.ttf");
        assert!(SystemFonts::from_paths(std::slice::from_ref(&missing)).is_err());

        let corrupt =
            std::env::temp_dir().join(format!("anulus-corrupt-font-{}.ttf", std::process::id()));
        std::fs::write(&corrupt, b"not a valid sfnt font").unwrap();
        let result = SystemFonts::from_paths(&[missing, corrupt.clone()]);
        let _ = std::fs::remove_file(&corrupt);
        assert!(result.is_err());
    }

    #[test]
    fn from_paths_loads_valid_fonts_skipping_bad_entries_and_measures_text() {
        let mut paths = vec![PathBuf::from("/nonexistent/anulus-font-missing.ttf")];
        paths.extend(sample_system_font_paths());

        let mut fonts = SystemFonts::from_paths(&paths).expect("有效字体路径应成功初始化");
        let english = fonts.measure("Anulus Diagram 2026", 15.0, 400);
        assert!(english.width > 0.0);
        assert!(english.ascent > 0.0);
        assert!(!english.runs.is_empty());

        let chinese = fonts.measure("笔记阅读", 15.0, 600);
        assert!(chinese.width > 0.0);
        assert!(!chinese.runs.is_empty());
        assert!(!fonts.used_fonts().is_empty());
    }

    #[test]
    fn empty_families_and_missing_face_fallback_do_not_panic() {
        let paths = sample_system_font_paths();
        assert!(!paths.is_empty(), "expected at least one system font");
        let bytes = std::fs::read(&paths[0]).expect("read system font");

        // 1. 构造含空 families 且缺失源文件的字体条目，以及可加载的空 families 二进制字体条目。
        let mut db = Database::new();
        db.push_face_info(fontdb::FaceInfo {
            id: ID::dummy(),
            source: Source::File(PathBuf::from("/nonexistent/anulus-missing-face.ttf")),
            index: 0,
            families: Vec::new(),
            post_script_name: String::new(),
            style: fontdb::Style::Normal,
            weight: Weight::NORMAL,
            stretch: fontdb::Stretch::Normal,
            monospaced: false,
        });
        db.push_face_info(fontdb::FaceInfo {
            id: ID::dummy(),
            source: Source::Binary(Arc::new(bytes)),
            index: 0,
            families: Vec::new(),
            post_script_name: String::new(),
            style: fontdb::Style::Normal,
            weight: Weight::NORMAL,
            stretch: fontdb::Stretch::Normal,
            monospaced: false,
        });

        let mut fonts = SystemFonts::from_database(db).expect("应跳过坏字体并加载可用空族字体");
        let measured = fonts.measure("Fallback 测试 \u{E000}", 15.0, 500);
        assert!(measured.width.is_finite() && measured.width > 0.0);
        assert!(!measured.runs.is_empty());

        // 2. 模拟运行期已缓存字形被外部清空或全部失效时安全回退近似度量，绝不 Panic。
        fonts.faces.clear();
        fonts.files.clear();
        fonts.cache.clear();
        let fallback = fonts.measure("Approximation 回退 \u{E001}", 14.0, 600);
        assert!(fallback.width.is_finite() && fallback.width > 0.0);
        assert!(fallback.ascent.is_finite() && fallback.ascent > 0.0);
        assert!(!fallback.runs.is_empty());
    }

    #[test]
    fn noto_sans_mono_is_selected_for_monospace_when_present() {
        let paths = sample_system_font_paths();
        assert!(!paths.is_empty(), "expected at least one system font");
        let bytes = Arc::new(std::fs::read(&paths[0]).expect("read system font"));

        let mut db = Database::new();
        db.push_face_info(fontdb::FaceInfo {
            id: ID::dummy(),
            source: Source::Binary(bytes.clone()),
            index: 0,
            families: vec![("Noto Sans".into(), fontdb::Language::English_UnitedStates)],
            post_script_name: "NotoSans-Regular".into(),
            style: fontdb::Style::Normal,
            weight: Weight::NORMAL,
            stretch: fontdb::Stretch::Normal,
            monospaced: false,
        });
        db.push_face_info(fontdb::FaceInfo {
            id: ID::dummy(),
            source: Source::Binary(bytes),
            index: 0,
            families: vec![(
                "Noto Sans Mono".into(),
                fontdb::Language::English_UnitedStates,
            )],
            post_script_name: "NotoSansMono-Regular".into(),
            style: fontdb::Style::Normal,
            weight: Weight::NORMAL,
            stretch: fontdb::Stretch::Normal,
            monospaced: true,
        });

        let mut fonts = SystemFonts::from_database(db).expect("load noto sans + noto sans mono");
        assert_eq!(fonts.ui, "Noto Sans");
        assert_eq!(fonts.monospace, "Noto Sans Mono");
        let code = fonts.measure_code("fn main() {}", 14.0);
        assert!(code.width.is_finite() && code.width > 0.0);
        assert!(
            code.runs
                .iter()
                .any(|run| run.font_family == "Noto Sans Mono"),
            "expected Noto Sans Mono to be used for monospace runs, got {:?}",
            code.runs
        );
    }

    struct TempFontDir {
        path: PathBuf,
    }

    impl TempFontDir {
        fn new(label: &str) -> Self {
            let nanos = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            let path = std::env::temp_dir().join(format!(
                "anulus-font-{label}-{}-{nanos}",
                std::process::id()
            ));
            std::fs::create_dir_all(&path).unwrap();
            Self { path }
        }

        fn file(&self, name: &str) -> PathBuf {
            self.path.join(name)
        }
    }

    impl Drop for TempFontDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.path);
        }
    }

    fn find_system_font_file<T>(
        mut predicate: impl FnMut(&rustybuzz::Face<'_>) -> Option<T>,
    ) -> Option<(Vec<u8>, u32, T)> {
        let mut db = Database::new();
        db.load_system_fonts();
        for face in db.faces() {
            let Source::File(path) = &face.source else {
                continue;
            };
            let Ok(bytes) = std::fs::read(path) else {
                continue;
            };
            let Some(parsed) = rustybuzz::Face::from_slice(&bytes, face.index) else {
                continue;
            };
            if let Some(value) = predicate(&parsed) {
                return Some((bytes, face.index, value));
            }
        }
        None
    }

    #[test]
    fn unmatched_fallback_probe_does_not_load_source_files() {
        let (bytes, index, ()) =
            find_system_font_file(|face| face.glyph_index('\u{E000}').is_none().then_some(()))
                .expect("expected a system font without the U+E000 glyph");
        let dir = TempFontDir::new("probe");
        let primary = dir.file("primary.ttf");
        let extra_a = dir.file("extra-a.ttf");
        let extra_b = dir.file("extra-b.ttf");
        for path in [&primary, &extra_a, &extra_b] {
            std::fs::write(path, &bytes).unwrap();
        }
        let mut db = Database::new();
        for (path, family) in [
            (&primary, "Test Primary"),
            (&extra_a, "Test Extra A"),
            (&extra_b, "Test Extra B"),
        ] {
            db.push_face_info(fontdb::FaceInfo {
                id: ID::dummy(),
                source: Source::File(path.clone()),
                index,
                families: vec![(family.into(), fontdb::Language::English_UnitedStates)],
                post_script_name: family.replace(' ', "-"),
                style: fontdb::Style::Normal,
                weight: Weight::NORMAL,
                stretch: fontdb::Stretch::Normal,
                monospaced: false,
            });
        }

        let mut fonts = SystemFonts::from_database(db).expect("primary file should load");
        assert_eq!(fonts.files.len(), 1);
        assert!(fonts.files.contains_key(&primary));
        let measured = fonts.measure("\u{E000}", 15.0, 400);
        assert!(measured.width.is_finite() && measured.width > 0.0);
        assert_eq!(fonts.files.len(), 1);
        assert!(fonts.files.contains_key(&primary));
        assert!(!fonts.files.contains_key(&extra_a));
        assert!(!fonts.files.contains_key(&extra_b));
        assert!(fonts.cached_file_bytes <= MAX_CACHED_FONT_BYTES);
    }

    #[test]
    fn cached_font_file_bytes_stay_within_budget_and_over_budget_fonts_still_shape() {
        const LARGE: usize = 25 * 1024 * 1024;
        const {
            assert!(LARGE * 2 > MAX_CACHED_FONT_BYTES);
        }
        let candidates = ['é', '中', 'α', 'Ω', 'я'];
        let (mut base, index, ch) = find_system_font_file(|face| {
            candidates
                .iter()
                .copied()
                .find(|ch| face.glyph_index(*ch).is_some())
        })
        .expect("expected a system font supporting one of the probe characters");
        base.resize(LARGE, 0);
        let dir = TempFontDir::new("budget");
        let primary = dir.file("primary-budget.ttf");
        let extra = dir.file("extra-budget.ttf");
        std::fs::write(&primary, &base).unwrap();
        std::fs::write(&extra, &base).unwrap();
        let mut db = Database::new();
        db.push_face_info(fontdb::FaceInfo {
            id: ID::dummy(),
            source: Source::File(primary.clone()),
            index,
            families: vec![("Noto Sans".into(), fontdb::Language::English_UnitedStates)],
            post_script_name: "BudgetPrimary".into(),
            style: fontdb::Style::Normal,
            weight: Weight::NORMAL,
            stretch: fontdb::Stretch::Normal,
            monospaced: false,
        });
        db.push_face_info(fontdb::FaceInfo {
            id: ID::dummy(),
            source: Source::File(extra.clone()),
            index,
            families: vec![(
                "Noto Sans CJK SC".into(),
                fontdb::Language::English_UnitedStates,
            )],
            post_script_name: "BudgetExtra".into(),
            style: fontdb::Style::Normal,
            weight: Weight::NORMAL,
            stretch: fontdb::Stretch::Normal,
            monospaced: false,
        });
        let extra_id = db.faces().nth(1).unwrap().id;

        let mut fonts = SystemFonts::from_database(db).expect("primary budget font should load");
        assert_eq!(fonts.files.len(), 1);
        assert!(fonts.files.contains_key(&primary));
        assert_eq!(
            fonts.cached_file_bytes,
            std::fs::metadata(&primary).unwrap().len() as usize
        );
        assert!(fonts.cached_file_bytes <= MAX_CACHED_FONT_BYTES);

        let measured = fonts.measure(&ch.to_string(), 15.0, 400);
        assert!(measured.width.is_finite() && measured.width > 0.0);
        assert!(measured.ascent.is_finite() && measured.ascent > 0.0);
        assert!(!measured.runs.is_empty());
        assert!(
            measured
                .runs
                .iter()
                .any(|run| run.font_family == "Noto Sans CJK SC"),
            "expected over-budget font run, got {:?}",
            measured.runs
        );
        assert!(fonts.cached_file_bytes <= MAX_CACHED_FONT_BYTES);
        assert_eq!(fonts.files.len(), 1);
        assert!(!fonts.files.contains_key(&extra));
        assert!(!fonts.faces.contains_key(&extra_id));
        assert!(
            fonts
                .used_fonts()
                .iter()
                .any(|info| info.postscript_name == "BudgetExtra")
        );
    }

    #[test]
    fn measure_cache_evicts_when_exceeding_cap() {
        let mut fonts = SystemFonts::new().expect("system fonts available");
        for i in 0..(MAX_MEASURE_CACHE_ENTRIES + 512) {
            let size = 10.0 + (i as f64) * 0.0001;
            let _ = fonts.measure("", size, 400);
        }
        assert!(
            fonts.cache.len() <= MAX_MEASURE_CACHE_ENTRIES,
            "cache grew past cap: {}",
            fonts.cache.len()
        );
        let real = fonts.measure("Evicted Cache Check 中文", 15.0, 400);
        assert!(real.width.is_finite() && real.width > 0.0);
    }
}
