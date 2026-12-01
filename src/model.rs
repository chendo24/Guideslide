use chrono::{DateTime, Local};
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};
use uuid::Uuid;

/// Normalized rectangle (0.0..=1.0 relative to screenshot dimensions)
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq)]
pub struct NormRect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl NormRect {
    pub fn new(x: f32, y: f32, w: f32, h: f32) -> Self {
        Self {
            x: x.clamp(0.0, 1.0),
            y: y.clamp(0.0, 1.0),
            w: w.clamp(0.0, 1.0),
            h: h.clamp(0.0, 1.0),
        }
    }

    pub fn from_pixels(
        px: i32,
        py: i32,
        pw: i32,
        ph: i32,
        img_w: u32,
        img_h: u32,
    ) -> Option<Self> {
        if img_w == 0 || img_h == 0 || pw <= 0 || ph <= 0 {
            return None;
        }
        let x0 = (px as f32 / img_w as f32).clamp(0.0, 1.0);
        let y0 = (py as f32 / img_h as f32).clamp(0.0, 1.0);
        let x1 = ((px + pw) as f32 / img_w as f32).clamp(0.0, 1.0);
        let y1 = ((py + ph) as f32 / img_h as f32).clamp(0.0, 1.0);
        let w = (x1 - x0).max(0.0);
        let h = (y1 - y0).max(0.0);
        if w < 0.002 || h < 0.002 {
            return None;
        }
        Some(Self { x: x0, y: y0, w, h })
    }

    pub fn center(&self) -> (f32, f32) {
        (self.x + self.w * 0.5, self.y + self.h * 0.5)
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub enum StepKind {
    LeftClick,
    RightClick,
    DoubleClick,
    TypeText,
    Shortcut,
    ManualNote,
}

impl StepKind {
    pub fn label_nl(&self) -> &'static str {
        match self {
            StepKind::LeftClick => "Klik",
            StepKind::RightClick => "Rechtsklik",
            StepKind::DoubleClick => "Dubbelklik",
            StepKind::TypeText => "Typen",
            StepKind::Shortcut => "Sneltoets",
            StepKind::ManualNote => "Notitie",
        }
    }

    pub fn badge_color(&self) -> [u8; 3] {
        match self {
            StepKind::LeftClick => [37, 99, 235],    // Blue
            StepKind::RightClick => [124, 58, 237],  // Purple
            StepKind::DoubleClick => [14, 116, 144], // Cyan
            StepKind::TypeText => [5, 150, 105],     // Emerald
            StepKind::Shortcut => [217, 119, 6],     // Amber
            StepKind::ManualNote => [100, 116, 139], // Slate
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct UiElementInfo {
    pub name: String,
    pub control_type: String,
    pub app_name: String,
    pub window_title: String,
    pub is_password: bool,
    pub element_rect: Option<NormRect>,
    pub window_rect: Option<NormRect>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub enum CropMode {
    FullScreen,
    ActiveWindow,
    SmartZoom,
}

#[allow(dead_code)]
impl CropMode {
    pub fn label_nl(&self) -> &'static str {
        match self {
            CropMode::FullScreen => "Hele scherm",
            CropMode::ActiveWindow => "Actief venster",
            CropMode::SmartZoom => "Smart Zoom (rond klik)",
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub enum IndicatorStyle {
    CircleAndBadge,
    HighlightBox,
    TargetRing,
}

#[allow(dead_code)]
impl IndicatorStyle {
    pub fn label_nl(&self) -> &'static str {
        match self {
            IndicatorStyle::CircleAndBadge => "Cirkel + nummer",
            IndicatorStyle::HighlightBox => "Kader + nummer",
            IndicatorStyle::TargetRing => "Doelwit-ring",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Step {
    pub id: String,
    pub kind: StepKind,
    pub title: String,
    pub description: String,
    pub tip: String,
    pub timestamp: DateTime<Local>,

    /// Path to screenshot file (relative to project dir if saved, or absolute)
    pub screenshot_file: Option<String>,
    pub image_width: u32,
    pub image_height: u32,

    /// Normalized click coordinate (0.0..=1.0)
    pub click_pos: Option<(f32, f32)>,

    /// Detected UI Automation metadata
    pub ui_info: UiElementInfo,

    /// Typed text or shortcut string (if applicable)
    pub typed_text: Option<String>,
    pub mask_typed_text: bool,

    /// Visual styling & privacy
    pub crop_mode: CropMode,
    /// Zoom factor for SmartZoom (1.0 = full screen, 2.5 = close-up)
    pub zoom_level: f32,
    pub show_click_indicator: bool,
    pub show_element_highlight: bool,
    pub blur_rects: Vec<NormRect>,

    /// Duration in seconds for MP4 export
    pub duration_secs: f32,

    /// Whether AI flagged this as a possible accidental click or visual check warning
    pub flagged_misclick: bool,

    /// Human-readable Dutch explanation from automatic screenshot checking
    /// (e.g. unchanged screen, blank click, missing typed text, or unblurred sensitive info).
    #[serde(default)]
    pub check_note: String,
}

impl Step {
    pub fn new_manual(title: impl Into<String>, description: impl Into<String>) -> Self {
        Self {
            id: Uuid::new_v4().to_string(),
            kind: StepKind::ManualNote,
            title: title.into(),
            description: description.into(),
            tip: String::new(),
            timestamp: Local::now(),
            screenshot_file: None,
            image_width: 0,
            image_height: 0,
            click_pos: None,
            ui_info: UiElementInfo::default(),
            typed_text: None,
            mask_typed_text: false,
            crop_mode: CropMode::FullScreen,
            zoom_level: 1.6,
            show_click_indicator: false,
            show_element_highlight: false,
            blur_rects: Vec::new(),
            duration_secs: 4.0,
            flagged_misclick: false,
            check_note: String::new(),
        }
    }

    /// Generate smart, human-friendly Dutch instruction directly from Windows UI Automation metadata
    pub fn build_auto_text_nl(
        kind: StepKind,
        ui: &UiElementInfo,
        typed_text: Option<&str>,
        mask_typed: bool,
    ) -> (String, String) {
        let name = ui.name.trim();
        let ctrl_nl = control_type_to_nl(&ui.control_type);
        let app_suffix = if !ui.app_name.is_empty() {
            format!(" in {}", ui.app_name)
        } else {
            String::new()
        };

        match kind {
            StepKind::LeftClick => {
                if !name.is_empty() {
                    let title = format!("Klik op '{}'", truncate_str(name, 42));
                    let desc = if ctrl_nl.is_empty() {
                        format!("Klik op '{}'{} om door te gaan.", name, app_suffix)
                    } else {
                        format!(
                            "Klik op {} '{}'{} om deze actie uit te voeren.",
                            ctrl_nl, name, app_suffix
                        )
                    };
                    (title, desc)
                } else if !ctrl_nl.is_empty() {
                    let title = format!("Klik op {}", ctrl_nl);
                    let desc = format!(
                        "Klik op het aangegeven gebied ({}){}.",
                        ctrl_nl, app_suffix
                    );
                    (title, desc)
                } else {
                    (
                        "Klik op het gemarkeerde punt".to_string(),
                        format!(
                            "Klik op de gemarkeerde plek op het scherm{}.",
                            app_suffix
                        ),
                    )
                }
            }
            StepKind::RightClick => {
                if !name.is_empty() {
                    (
                        format!("Rechtsklik op '{}'", truncate_str(name, 38)),
                        format!(
                            "Klik met de rechtermuisknop op '{}'{} om het menu te openen.",
                            name, app_suffix
                        ),
                    )
                } else {
                    (
                        "Open het contextmenu".to_string(),
                        format!(
                            "Klik met de rechtermuisknop op de gemarkeerde plek{}.",
                            app_suffix
                        ),
                    )
                }
            }
            StepKind::DoubleClick => {
                if !name.is_empty() {
                    (
                        format!("Dubbelklik op '{}'", truncate_str(name, 38)),
                        format!("Dubbelklik op '{}'{} om dit te openen.", name, app_suffix),
                    )
                } else {
                    (
                        "Dubbelklik op het item".to_string(),
                        format!("Dubbelklik op de gemarkeerde plek{}.", app_suffix),
                    )
                }
            }
            StepKind::TypeText => {
                let field_label = if !name.is_empty() {
                    format!("het veld '{}'", name)
                } else {
                    "het invoerveld".to_string()
                };
                if ui.is_password || mask_typed {
                    (
                        format!(
                            "Vul {} in",
                            if !name.is_empty() {
                                format!("'{}'", truncate_str(name, 34))
                            } else {
                                "gegevens".to_string()
                            }
                        ),
                        format!(
                            "Vul jouw gegevens in bij {}{} (invoer is om privacyredenen verborgen).",
                            field_label, app_suffix
                        ),
                    )
                } else if let Some(txt) = typed_text.filter(|t| !t.trim().is_empty()) {
                    (
                        format!("Typ in {}", truncate_str(&field_label, 38)),
                        format!("Typ '{}' in {}{}.", txt.trim(), field_label, app_suffix),
                    )
                } else {
                    (
                        format!("Vul {} in", truncate_str(&field_label, 38)),
                        format!("Vul de gewenste tekst in bij {}{}.", field_label, app_suffix),
                    )
                }
            }
            StepKind::Shortcut => {
                let keys = typed_text.unwrap_or("sneltoets");
                (
                    format!("Druk op {}", keys),
                    format!("Gebruik de sneltoets {} op je toetsenbord{}.", keys, app_suffix),
                )
            }
            StepKind::ManualNote => (
                "Uitleg / Tussenstap".to_string(),
                "Voeg hier je eigen uitleg toe.".to_string(),
            ),
        }
    }
}

pub fn control_type_to_nl(ctrl: &str) -> &'static str {
    match ctrl {
        "Button" => "de knop",
        "Edit" => "het invoerveld",
        "MenuItem" => "het menu-item",
        "TabItem" => "het tabblad",
        "CheckBox" => "het selectievakje",
        "RadioButton" => "de optie",
        "ComboBox" => "het keuzemenu",
        "Hyperlink" => "de link",
        "ListItem" => "het lijstitem",
        "TreeItem" => "het onderdeel",
        "SplitButton" => "de keuzeknop",
        "DataItem" => "de cel",
        "Document" => "het document",
        _ => "",
    }
}

pub fn truncate_str(s: &str, max_chars: usize) -> String {
    let chars: Vec<char> = s.chars().collect();
    if chars.len() <= max_chars {
        s.to_string()
    } else {
        let mut out: String = chars[..max_chars.saturating_sub(1)].iter().collect();
        out.push('…');
        out
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BrandingConfig {
    pub accent_color: [u8; 3],
    pub company_name: String,
    pub author_name: String,
    pub indicator_style: IndicatorStyle,
    pub show_step_numbers: bool,
    pub language: String,
    #[serde(default = "default_font_name")]
    pub font_name: String,
    #[serde(default)]
    pub logo_path: Option<String>,
    #[serde(default)]
    pub logo_source_name: Option<String>,
    #[serde(default)]
    pub docx_template_path: Option<String>,
    #[serde(default)]
    pub docx_source_name: Option<String>,
    #[serde(default)]
    pub pptx_template_path: Option<String>,
    #[serde(default)]
    pub pptx_source_name: Option<String>,
    #[serde(default)]
    pub template_source_name: Option<String>,
}

fn default_font_name() -> String {
    "Segoe UI".to_string()
}

impl Default for BrandingConfig {
    fn default() -> Self {
        Self {
            accent_color: [37, 99, 235], // Modern vibrant royal blue
            company_name: "Guideslide".to_string(),
            author_name: String::new(),
            indicator_style: IndicatorStyle::CircleAndBadge,
            show_step_numbers: true,
            language: "Nederlands".to_string(),
            font_name: "Segoe UI".to_string(),
            logo_path: None,
            logo_source_name: None,
            docx_template_path: None,
            docx_source_name: None,
            pptx_template_path: None,
            pptx_source_name: None,
            template_source_name: None,
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub enum BuiltInModelPreset {
    Qwen05B,
    Qwen15B,
    Qwen3B,
}

#[allow(dead_code)]
impl BuiltInModelPreset {
    pub fn label(&self) -> &'static str {
        match self {
            BuiltInModelPreset::Qwen05B => "Snel & licht (~400 MB)",
            BuiltInModelPreset::Qwen15B => "Aanbevolen · Mooi Nederlands (~1 GB)",
            BuiltInModelPreset::Qwen3B => "Extra slim & grondig (~1,9 GB)",
        }
    }

    pub fn filename(&self) -> &'static str {
        match self {
            BuiltInModelPreset::Qwen05B => "qwen2.5-0.5b-instruct-q4_0.gguf",
            BuiltInModelPreset::Qwen15B => "qwen2.5-1.5b-instruct-q4_0.gguf",
            BuiltInModelPreset::Qwen3B => "qwen2.5-3b-instruct-q4_0.gguf",
        }
    }

    pub fn download_url(&self) -> &'static str {
        match self {
            BuiltInModelPreset::Qwen05B => {
                "https://huggingface.co/Qwen/Qwen2.5-0.5B-Instruct-GGUF/resolve/main/qwen2.5-0.5b-instruct-q4_0.gguf"
            }
            BuiltInModelPreset::Qwen15B => {
                "https://huggingface.co/Qwen/Qwen2.5-1.5B-Instruct-GGUF/resolve/main/qwen2.5-1.5b-instruct-q4_0.gguf"
            }
            BuiltInModelPreset::Qwen3B => {
                "https://huggingface.co/Qwen/Qwen2.5-3B-Instruct-GGUF/resolve/main/qwen2.5-3b-instruct-q4_0.gguf"
            }
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AiConfig {
    #[serde(default = "default_builtin_preset")]
    pub builtin_preset: BuiltInModelPreset,
    #[serde(default = "default_ai_tone")]
    pub tone: String,
}

fn default_builtin_preset() -> BuiltInModelPreset {
    BuiltInModelPreset::Qwen15B
}

fn default_ai_tone() -> String {
    "Helder, vriendelijk en stap-voor-stap Nederlands".to_string()
}

impl Default for AiConfig {
    fn default() -> Self {
        Self {
            builtin_preset: BuiltInModelPreset::Qwen15B,
            tone: default_ai_tone(),
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub enum Mp4Quality {
    Standard720p,
    FullHd1080p,
    Ultra1080p60,
    Qhd1440p,
}

impl Mp4Quality {
    pub fn resolution(&self) -> (u32, u32) {
        match self {
            Mp4Quality::Standard720p => (1280, 720),
            Mp4Quality::FullHd1080p => (1920, 1080),
            Mp4Quality::Ultra1080p60 => (1920, 1080),
            Mp4Quality::Qhd1440p => (2560, 1440),
        }
    }

    pub fn fps(&self) -> u32 {
        match self {
            Mp4Quality::Ultra1080p60 => 60,
            _ => 30,
        }
    }

    pub fn bitrate(&self) -> u32 {
        match self {
            Mp4Quality::Standard720p => 4_500_000,
            Mp4Quality::FullHd1080p => 10_000_000,
            Mp4Quality::Ultra1080p60 => 16_000_000,
            Mp4Quality::Qhd1440p => 20_000_000,
        }
    }

    pub fn high_quality_filter(&self) -> bool {
        !matches!(self, Mp4Quality::Standard720p)
    }
}

fn default_mp4_quality() -> Mp4Quality {
    Mp4Quality::FullHd1080p
}

fn default_jpeg_quality() -> u8 {
    92
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppSettings {
    pub branding: BrandingConfig,
    pub ai: AiConfig,
    pub default_crop_mode: CropMode,
    pub default_zoom_level: f32,
    pub default_step_duration: f32,
    pub auto_blur_passwords: bool,
    pub capture_shortcuts: bool,
    pub dark_mode: bool,
    #[serde(default)]
    pub ui_theme_v3: bool,
    #[serde(default = "default_mp4_quality")]
    pub mp4_quality: Mp4Quality,
    #[serde(default = "default_jpeg_quality")]
    pub export_image_quality: u8,
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            branding: BrandingConfig::default(),
            ai: AiConfig::default(),
            default_crop_mode: CropMode::SmartZoom,
            default_zoom_level: 1.55,
            default_step_duration: 4.0,
            auto_blur_passwords: true,
            capture_shortcuts: true,
            dark_mode: false, // Craft warm light-mode first!
            ui_theme_v3: true,
            mp4_quality: Mp4Quality::FullHd1080p,
            export_image_quality: 92,
        }
    }
}

impl AppSettings {
    fn config_path() -> Option<PathBuf> {
        directories::ProjectDirs::from("nl", "Guideslide", "Guideslide")
            .map(|d| d.config_dir().join("settings.json"))
    }

    pub fn load() -> Self {
        let mut settings: Self = Self::config_path()
            .and_then(|p| fs::read_to_string(p).ok())
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default();
        // One-time migration from v0.1/v0.2 dark-first default into Craft warm light-mode first
        if !settings.ui_theme_v3 {
            settings.dark_mode = false;
            settings.ui_theme_v3 = true;
            let _ = settings.save();
        }
        settings
    }

    pub fn save(&self) -> Result<(), String> {
        let Some(path) = Self::config_path() else {
            return Err("Kan configuratiemap niet bepalen.".to_string());
        };
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        let json = serde_json::to_string_pretty(self).map_err(|e| e.to_string())?;
        fs::write(&path, json).map_err(|e| e.to_string())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Project {
    pub id: String,
    pub title: String,
    pub subtitle: String,
    pub introduction: String,
    pub created_at: DateTime<Local>,
    pub updated_at: DateTime<Local>,
    pub steps: Vec<Step>,
    pub branding: BrandingConfig,
}

impl Project {
    pub fn new(title: impl Into<String>, branding: BrandingConfig) -> Self {
        let now = Local::now();
        Self {
            id: Uuid::new_v4().to_string(),
            title: title.into(),
            subtitle: "Stapsgewijze handleiding".to_string(),
            introduction: "Volg de onderstaande stappen om deze taak snel en foutloos uit te voeren.".to_string(),
            created_at: now,
            updated_at: now,
            steps: Vec::new(),
            branding,
        }
    }

    /// Resolve screenshot path against a project base directory
    pub fn resolve_screenshot_path(project_dir: &Path, step: &Step) -> Option<PathBuf> {
        let rel = step.screenshot_file.as_ref()?;
        let p = PathBuf::from(rel);
        if p.is_absolute() && p.exists() {
            Some(p)
        } else {
            let joined = project_dir.join(rel);
            if joined.exists() {
                Some(joined)
            } else {
                Some(p)
            }
        }
    }

    pub fn save_to_dir(&mut self, dir: &Path) -> Result<PathBuf, String> {
        fs::create_dir_all(dir.join("screenshots")).map_err(|e| e.to_string())?;
        self.updated_at = Local::now();
        let path = dir.join("project.json");
        let json = serde_json::to_string_pretty(self).map_err(|e| e.to_string())?;
        fs::write(&path, json).map_err(|e| e.to_string())?;
        Ok(path)
    }

    pub fn load_from_file(path: &Path) -> Result<(Self, PathBuf), String> {
        let data = fs::read_to_string(path).map_err(|e| format!("Kan project niet lezen: {e}"))?;
        let project: Project =
            serde_json::from_str(&data).map_err(|e| format!("Ongeldig projectbestand: {e}"))?;
        let dir = path
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| PathBuf::from("."));
        Ok((project, dir))
    }
}
