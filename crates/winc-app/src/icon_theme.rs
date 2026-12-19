//! 轻量 VS Code 图标主题加载器（临时方案）：读取 `<config_dir>/icon-themes/<name>/` 下的清单
//! JSON 与 SVG，复用 `winc_preview::svg` 按实际屏幕缩放比按需栅格化并缓存，一次性支持文件与
//! 文件夹图标。
//!
//! 缺省、配置为空或图标缺失/解析失败时直接返回 `false`，由调用方回退到内建线条图标。
//!
//! TODO(upstream #1941): 待 `DEEIX-AI/Winc#1941`（插件 `contributes.fileIcons`）合入
//! `upstream/main` 后，按 `AGENTS.md` 第 4 节执行一次完整 revert，并将本机
//! `material-icon-theme` 迁移为兼容 `#1941` 的插件（同时核对是否覆盖文件夹图标）。

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

use cpui_render::{Frame, Rect};
use winc_config::Json;
use winc_preview::image::Pixels;

/// 文件与文件夹图标在界面中的逻辑边长（逻辑像素）。
///
/// 稍大于 `icons::FILE_WIDTH`（12.0），与 `icons::FOLDER_WIDTH`（15.0）对齐，使彩色 SVG 在
/// 文件树、标签页与列表行中保持清晰的辨识度而不显拥挤。
const ICON_EDGE: f32 = 15.0;

struct ThemeData {
    root: PathBuf,
    definitions: HashMap<String, PathBuf>,
    file_names: HashMap<String, String>,
    file_extensions: HashMap<String, String>,
    folder_names: HashMap<String, String>,
    folder_names_expanded: HashMap<String, String>,
    default_file: Option<String>,
    default_folder: Option<String>,
    default_folder_expanded: Option<String>,
    root_folder: Option<String>,
    root_folder_expanded: Option<String>,
    cache: HashMap<(String, u32), Option<Arc<Pixels>>>,
}

impl ThemeData {
    fn load(name: &str) -> Option<Self> {
        let name = name.trim();
        if name.is_empty() || name.contains(['/', '\\']) || name == "." || name == ".." {
            return None;
        }
        let dir = winc_config::files::icon_themes_dir()?.join(name);
        let root = fs::canonicalize(&dir).ok()?;
        let manifest = find_manifest(&root)?;
        let base = manifest.parent()?;
        let text = fs::read_to_string(&manifest).ok()?;
        let json = Json::parse(&text)?;
        let defs_obj = json.get("iconDefinitions")?.as_object()?;

        let mut definitions = HashMap::with_capacity(defs_obj.len());
        for (id, entry) in defs_obj {
            let Some(rel) = entry.get("iconPath").and_then(Json::as_str) else {
                continue;
            };
            let resolved = base.join(rel);
            if let Ok(canon) = fs::canonicalize(&resolved)
                && canon.starts_with(&root)
                && canon.is_file()
            {
                definitions.insert(id.clone(), canon);
            }
        }
        if definitions.is_empty() {
            return None;
        }

        Some(Self {
            root,
            definitions,
            file_names: string_map(&json, "fileNames"),
            file_extensions: string_map(&json, "fileExtensions"),
            folder_names: string_map(&json, "folderNames"),
            folder_names_expanded: string_map(&json, "folderNamesExpanded"),
            default_file: json.get("file").and_then(Json::as_str).map(str::to_owned),
            default_folder: json.get("folder").and_then(Json::as_str).map(str::to_owned),
            default_folder_expanded: json
                .get("folderExpanded")
                .and_then(Json::as_str)
                .map(str::to_owned),
            root_folder: json
                .get("rootFolder")
                .and_then(Json::as_str)
                .map(str::to_owned),
            root_folder_expanded: json
                .get("rootFolderExpanded")
                .and_then(Json::as_str)
                .map(str::to_owned),
            cache: HashMap::new(),
        })
    }

    fn file_id(&self, name: &str) -> Option<&str> {
        let lower = name.to_ascii_lowercase();
        if let Some(id) = self.file_names.get(&lower) {
            return Some(id.as_str());
        }
        // 支持复合扩展名（如 `app.spec.ts` 先查 `spec.ts`，再查 `ts`）。
        let mut rest = lower.as_str();
        while let Some(dot) = rest.find('.') {
            let ext = &rest[dot + 1..];
            if !ext.is_empty()
                && let Some(id) = self.file_extensions.get(ext)
            {
                return Some(id.as_str());
            }
            rest = ext;
        }
        self.default_file.as_deref()
    }

    fn folder_id(&self, name: &str, open: bool, is_root: bool) -> Option<&str> {
        let lower = name.to_ascii_lowercase();
        if is_root {
            if open && let Some(id) = self.root_folder_expanded.as_deref() {
                return Some(id);
            }
            if !open && let Some(id) = self.root_folder.as_deref() {
                return Some(id);
            }
        }
        if open && let Some(id) = self.folder_names_expanded.get(&lower) {
            return Some(id.as_str());
        }
        if let Some(id) = self.folder_names.get(&lower) {
            return Some(id.as_str());
        }
        if open {
            self.default_folder_expanded
                .as_deref()
                .or(self.default_folder.as_deref())
        } else {
            self.default_folder.as_deref()
        }
    }

    fn pixels(&mut self, id: &str, edge_px: u32) -> Option<Arc<Pixels>> {
        let key = (id.to_owned(), edge_px);
        if let Some(cached) = self.cache.get(&key) {
            return cached.clone();
        }
        let path = self.definitions.get(id)?;
        let rendered = fs::read_to_string(path)
            .ok()
            .and_then(|text| winc_preview::svg::load(&text, Some(&self.root), None).ok())
            .map(|picture| {
                let w = picture.width.max(1) as f32;
                let h = picture.height.max(1) as f32;
                let scale = edge_px as f32 / w.max(h);
                let tw = (w * scale).round().max(1.0) as u32;
                let th = (h * scale).round().max(1.0) as u32;
                Arc::new(picture.render(tw, th))
            });
        self.cache.insert(key, rendered.clone());
        rendered
    }
}

#[derive(Default)]
struct State {
    active_name: Option<String>,
    theme: Option<ThemeData>,
}

fn state() -> &'static Mutex<State> {
    static STATE: OnceLock<Mutex<State>> = OnceLock::new();
    STATE.get_or_init(|| Mutex::new(State::default()))
}

fn find_manifest(root: &Path) -> Option<PathBuf> {
    for candidate in [
        "material-icons.json",
        "dist/material-icons.json",
        "icon-theme.json",
    ] {
        let path = root.join(candidate);
        if path.is_file() {
            return Some(path);
        }
    }
    for dir in [root.to_path_buf(), root.join("dist")] {
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) == Some("json")
                && let Ok(text) = fs::read_to_string(&path)
                && text.contains("\"iconDefinitions\"")
            {
                return Some(path);
            }
        }
    }
    None
}

fn string_map(json: &Json, key: &str) -> HashMap<String, String> {
    let Some(obj) = json.get(key).and_then(Json::as_object) else {
        return HashMap::new();
    };
    obj.iter()
        .filter_map(|(k, v)| v.as_str().map(|s| (k.to_ascii_lowercase(), s.to_owned())))
        .collect()
}

/// 切换当前启用的图标主题；名字未变化时跳过重新加载。
pub(crate) fn set_active(name: Option<&str>) {
    let next = name
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let mut guard = state()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if guard.active_name == next {
        return;
    }
    guard.theme = next.as_deref().and_then(ThemeData::load);
    guard.active_name = next;
}

/// 若已启用图标主题且匹配到 SVG，则在以 `(cx, cy)` 为中心的区域绘制文件图标并返回 `true`。
pub(crate) fn draw_file(frame: &mut Frame<'_>, (cx, cy): (f32, f32), name: &str, clip: Rect) -> bool {
    let scale = frame.scale().max(1.0);
    let edge_px = (ICON_EDGE * scale).round().max(16.0) as u32;
    let pixels = {
        let mut guard = state()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(theme) = guard.theme.as_mut() else {
            return false;
        };
        let Some(id) = theme.file_id(name).map(str::to_owned) else {
            return false;
        };
        theme.pixels(&id, edge_px)
    };
    let Some(pixels) = pixels else {
        return false;
    };
    draw_centered(frame, (cx, cy), &pixels, clip);
    true
}

/// 若已启用图标主题且匹配到 SVG，则在以 `(cx, cy)` 为中心的区域绘制文件夹图标并返回 `true`。
pub(crate) fn draw_folder(
    frame: &mut Frame<'_>,
    (cx, cy): (f32, f32),
    name: &str,
    open: bool,
    is_root: bool,
    clip: Rect,
) -> bool {
    let scale = frame.scale().max(1.0);
    let edge_px = (ICON_EDGE * scale).round().max(16.0) as u32;
    let pixels = {
        let mut guard = state()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(theme) = guard.theme.as_mut() else {
            return false;
        };
        let Some(id) = theme.folder_id(name, open, is_root).map(str::to_owned) else {
            return false;
        };
        theme.pixels(&id, edge_px)
    };
    let Some(pixels) = pixels else {
        return false;
    };
    draw_centered(frame, (cx, cy), &pixels, clip);
    true
}

fn draw_centered(frame: &mut Frame<'_>, (cx, cy): (f32, f32), pixels: &Pixels, clip: Rect) {
    let max_dim = pixels.width.max(pixels.height).max(1) as f32;
    let s = ICON_EDGE / max_dim;
    let w = pixels.width as f32 * s;
    let h = pixels.height as f32 * s;
    let rect = Rect::new((cx - w / 2.0).round(), (cy - h / 2.0).round(), w, h);
    frame.pixels_scaled(rect, pixels.width, pixels.height, &pixels.rgba, clip);
}
