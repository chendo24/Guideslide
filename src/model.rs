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
#[serde(default)]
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

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Step {
    pub id: String,
    pub kind: StepKind,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub tip: String,
    #[serde(default = "default_timestamp")]
    pub timestamp: DateTime<Local>,

    /// Path to screenshot file (relative to project dir if saved, or absolute)
    #[serde(default)]
    pub screenshot_file: Option<String>,
    #[serde(default)]
    pub image_width: u32,
    #[serde(default)]
    pub image_height: u32,

    /// Normalized click coordinate (0.0..=1.0)
    #[serde(default)]
    pub click_pos: Option<(f32, f32)>,

    /// Detected UI Automation metadata
    #[serde(default)]
    pub ui_info: UiElementInfo,

    /// Typed text or shortcut string (internal capture/AI context)
    #[serde(default)]
    pub typed_text: Option<String>,
    /// Optional copied or pasted text captured during Ctrl+C / Ctrl+X / Ctrl+V shortcuts
    #[serde(default)]
    pub clipboard_text: Option<String>,
    #[serde(default)]
    pub mask_typed_text: bool,

    /// Visual styling & privacy
    #[serde(default = "default_crop_mode")]
    pub crop_mode: CropMode,
    /// Zoom factor for SmartZoom (1.0 = full screen, 3.0 = close-up)
    #[serde(default = "default_zoom_level")]
    pub zoom_level: f32,
    #[serde(default = "default_show_click_indicator")]
    pub show_click_indicator: bool,
    /// Optional explicit toggle for the rounded input-field highlight frame (`Kader`).
    /// `None` defaults to `true` for `TypeText` steps (backwards-compatible!) and `false` otherwise.
    #[serde(default)]
    pub show_field_highlight: Option<bool>,
    #[serde(default)]
    pub blur_rects: Vec<NormRect>,

    /// Duration in seconds for MP4 export (overridden cleanly by Export video tempo)
    #[serde(default = "default_step_duration")]
    pub duration_secs: f32,

    /// Whether AI/photo check flagged this step for review
    #[serde(default)]
    pub flagged_misclick: bool,

    /// Human-readable Dutch explanation from automatic screenshot checking
    #[serde(default)]
    pub check_note: String,
}

fn default_timestamp() -> DateTime<Local> {
    Local::now()
}

fn default_crop_mode() -> CropMode {
    CropMode::SmartZoom
}

fn default_zoom_level() -> f32 {
    1.55
}

fn default_show_click_indicator() -> bool {
    true
}

fn default_step_duration() -> f32 {
    4.0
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
            clipboard_text: None,
            mask_typed_text: false,
            crop_mode: CropMode::FullScreen,
            zoom_level: 1.55,
            show_click_indicator: false,
            show_field_highlight: Some(false),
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
                "Uitleg / Notitie".to_string(),
                "Voeg hier je eigen uitleg toe.".to_string(),
            ),
        }
    }

    /// Returns whether this step should display a rounded accent outline box (`Kader`) around
    /// its input field or marked region. Backwards-compatible with older project files!
    pub fn should_show_field_highlight(&self) -> bool {
        self.show_field_highlight
            .unwrap_or(self.kind == StepKind::TypeText)
    }

    /// Generates rich, human-friendly Dutch text for keyboard shortcuts — specifically showing
    /// WHAT the user copied, cut, or pasted on `Ctrl + C`, `Ctrl + X`, and `Ctrl + V`!
    pub fn build_shortcut_text_nl(
        keys: &str,
        ui: &UiElementInfo,
        clipboard_text: Option<&str>,
        mask_sensitive: bool,
    ) -> (String, String) {
        let k_low = keys.trim().to_lowercase();
        let app_suffix = if !ui.app_name.trim().is_empty() {
            format!(" in {}", ui.app_name.trim())
        } else {
            String::new()
        };
        let clip_clean = if mask_sensitive || ui.is_password {
            None
        } else {
            clipboard_text
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(|s| truncate_str(s, 56))
        };
        let field_name = ui.name.trim();
        let field_clean = if !field_name.is_empty()
            && !crate::local_ocr::is_weak_or_noisy_ui_label(field_name)
        {
            Some(truncate_str(field_name, 38))
        } else {
            None
        };

        let combo_label = if k_low.starts_with("cmd") { "Cmd" } else { "Ctrl" };

        if k_low == "ctrl + c" || k_low == "cmd + c" {
            if let Some(txt) = clip_clean {
                return (
                    format!("Kopieer '{}'", truncate_str(&txt, 36)),
                    format!(
                        "Selecteer '{}' en druk op {combo_label} + C{} om deze tekst te kopiëren.",
                        txt, app_suffix
                    ),
                );
            }
            return (
                format!("Kopieer de geselecteerde tekst ({combo_label} + C)"),
                format!(
                    "Selecteer de gewenste tekst en druk op {combo_label} + C{} om deze te kopiëren.",
                    app_suffix
                ),
            );
        }

        if k_low == "ctrl + x" || k_low == "cmd + x" {
            if let Some(txt) = clip_clean {
                return (
                    format!("Knip '{}'", truncate_str(&txt, 38)),
                    format!(
                        "Selecteer '{}' en druk op {combo_label} + X{} om deze tekst te knippen.",
                        txt, app_suffix
                    ),
                );
            }
            return (
                format!("Knip de geselecteerde tekst ({combo_label} + X)"),
                format!(
                    "Selecteer de gewenste tekst en druk op {combo_label} + X{} om deze te knippen.",
                    app_suffix
                ),
            );
        }

        if k_low == "ctrl + v" || k_low == "cmd + v" {
            return match (clip_clean, field_clean) {
                (Some(txt), Some(fld)) => (
                    format!("Plak '{}' in '{}'", truncate_str(&txt, 26), truncate_str(&fld, 22)),
                    format!(
                        "Plak '{}' in het veld '{}' met {combo_label} + V{}.",
                        txt, fld, app_suffix
                    ),
                ),
                (Some(txt), None) => (
                    format!("Plak '{}'", truncate_str(&txt, 38)),
                    format!(
                        "Plak de gekopieerde tekst '{}' met {combo_label} + V{}.",
                        txt, app_suffix
                    ),
                ),
                (None, Some(fld)) => (
                    format!("Plak in '{}'", truncate_str(&fld, 34)),
                    format!(
                        "Plak de gekopieerde gegevens in het veld '{}' met {combo_label} + V{}.",
                        fld, app_suffix
                    ),
                ),
                (None, None) => (
                    format!("Plak de gekopieerde tekst ({combo_label} + V)"),
                    format!("Plak de gekopieerde tekst met {combo_label} + V{}.", app_suffix),
                ),
            };
        }

        Self::build_auto_text_nl(StepKind::Shortcut, ui, Some(keys), mask_sensitive)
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
#[serde(default)]
pub struct BrandingConfig {
    pub accent_color: [u8; 3],
    pub company_name: String,
    pub show_step_numbers: bool,
    pub font_name: String,
    pub logo_path: Option<String>,
    pub logo_source_name: Option<String>,
    pub docx_template_path: Option<String>,
    pub docx_source_name: Option<String>,
    pub pptx_template_path: Option<String>,
    pub pptx_source_name: Option<String>,
    pub template_source_name: Option<String>,
}

impl Default for BrandingConfig {
    fn default() -> Self {
        Self {
            accent_color: [43, 89, 240], // Matches Craft blue swatch (#2b59f0)
            company_name: String::new(),
            show_step_numbers: true,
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
            BuiltInModelPreset::Qwen15B => "Aanbevolen · Mooi Nederlands (~1,1 GB)",
            BuiltInModelPreset::Qwen3B => "Extra slim & grondig (~2,0 GB)",
        }
    }

    pub fn filename(&self) -> &'static str {
        match self {
            BuiltInModelPreset::Qwen05B => "qwen2.5-0.5b-instruct-q4_0.gguf",
            // Q4_K_M unlocks Candle 0.11 repack_x86 AVX2/AVX-VNNI/AVX-512-VNNI tiled kernels (4-10x faster!)
            BuiltInModelPreset::Qwen15B => "qwen2.5-1.5b-instruct-q4_k_m.gguf",
            BuiltInModelPreset::Qwen3B => "qwen2.5-3b-instruct-q4_k_m.gguf",
        }
    }

    pub fn download_url(&self) -> &'static str {
        match self {
            BuiltInModelPreset::Qwen05B => {
                "https://huggingface.co/Qwen/Qwen2.5-0.5B-Instruct-GGUF/resolve/main/qwen2.5-0.5b-instruct-q4_0.gguf"
            }
            BuiltInModelPreset::Qwen15B => {
                "https://huggingface.co/Qwen/Qwen2.5-1.5B-Instruct-GGUF/resolve/main/qwen2.5-1.5b-instruct-q4_k_m.gguf"
            }
            BuiltInModelPreset::Qwen3B => {
                "https://huggingface.co/Qwen/Qwen2.5-3B-Instruct-GGUF/resolve/main/qwen2.5-3b-instruct-q4_k_m.gguf"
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
    /// Optional global writing guidance applied across all manuals (audience, terminology, style).
    #[serde(default)]
    pub custom_instructions: String,
}

fn default_builtin_preset() -> BuiltInModelPreset {
    BuiltInModelPreset::Qwen15B
}

fn default_ai_tone() -> String {
    "Vriendelijk (je/jij)".to_string()
}

impl Default for AiConfig {
    fn default() -> Self {
        Self {
            builtin_preset: BuiltInModelPreset::Qwen15B,
            tone: default_ai_tone(),
            custom_instructions: String::new(),
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub enum Mp4Quality {
    Standard720p,
    #[serde(alias = "Ultra1080p60")]
    FullHd1080p,
    Qhd1440p,
}

impl Mp4Quality {
    pub fn resolution(&self) -> (u32, u32) {
        match self {
            Mp4Quality::Standard720p => (1280, 720),
            Mp4Quality::FullHd1080p => (1920, 1080),
            Mp4Quality::Qhd1440p => (2560, 1440),
        }
    }

    pub fn fps(&self) -> u32 {
        30
    }

    pub fn bitrate(&self) -> u32 {
        match self {
            Mp4Quality::Standard720p => 4_500_000,
            Mp4Quality::FullHd1080p => 10_000_000,
            Mp4Quality::Qhd1440p => 18_000_000,
        }
    }

    pub fn high_quality_filter(&self) -> bool {
        !matches!(self, Mp4Quality::Standard720p)
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub enum VideoPace {
    Fast,
    Normal,
    Calm,
}

impl VideoPace {
    pub fn seconds_per_step(&self) -> f32 {
        match self {
            VideoPace::Fast => 3.0,
            VideoPace::Normal => 4.0,
            VideoPace::Calm => 6.0,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StyleProfile {
    pub id: String,
    pub name: String,
    pub branding: BrandingConfig,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct AppSettings {
    pub branding: BrandingConfig,
    pub profiles: Vec<StyleProfile>,
    pub active_profile_id: String,
    pub ai: AiConfig,
    pub default_crop_mode: CropMode,
    pub capture_shortcuts: bool,
    /// Explicit user permission for screen/click recording (required before installing Windows hooks).
    pub recording_consent_given: bool,
    /// Optional keyboard/typing recognition during recording (when false, zero keyboard hook is registered).
    pub capture_typing: bool,
    pub dark_mode: bool,
    pub ui_theme_v3: bool,
    pub mp4_quality: Mp4Quality,
    pub video_pace: VideoPace,
    pub auto_check_updates: bool,
    /// UI & AI language preference: `"auto"` (detect Windows OS language) or one of the 20 ISO codes.
    pub language: String,
}

fn default_language() -> String {
    "auto".to_string()
}

impl Default for AppSettings {
    fn default() -> Self {
        let branding = BrandingConfig::default();
        let default_profile = StyleProfile {
            id: "default".to_string(),
            name: "Standaard".to_string(),
            branding: branding.clone(),
        };
        Self {
            branding,
            profiles: vec![default_profile],
            active_profile_id: "default".to_string(),
            ai: AiConfig::default(),
            default_crop_mode: CropMode::SmartZoom,
            capture_shortcuts: true,
            recording_consent_given: false,
            capture_typing: true,
            dark_mode: false,
            ui_theme_v3: true,
            mp4_quality: Mp4Quality::FullHd1080p,
            video_pace: VideoPace::Normal,
            auto_check_updates: true,
            language: default_language(),
        }
    }
}

impl AppSettings {
    /// Ensures at least one reusable styling profile exists and keeps `self.branding`
    /// synchronized with the active profile for full backwards compatibility.
    pub fn ensure_profiles_consistent(&mut self) {
        if self.profiles.is_empty() {
            self.profiles.push(StyleProfile {
                id: "default".to_string(),
                name: "Standaard".to_string(),
                branding: self.branding.clone(),
            });
        }
        if !self.profiles.iter().any(|p| p.id == self.active_profile_id) {
            self.active_profile_id = self.profiles[0].id.clone();
        }
        if let Some(active) = self.profiles.iter().find(|p| p.id == self.active_profile_id) {
            self.branding = active.branding.clone();
        }
    }

    pub fn profile_by_id(&self, id: &str) -> Option<&StyleProfile> {
        self.profiles.iter().find(|p| p.id == id)
    }

    pub fn profile_by_id_mut(&mut self, id: &str) -> Option<&mut StyleProfile> {
        self.profiles.iter_mut().find(|p| p.id == id)
    }

    fn config_path() -> Option<PathBuf> {
        directories::ProjectDirs::from("nl", "Guideslide", "Guideslide")
            .map(|d| d.config_dir().join("settings.json"))
    }

    pub fn load() -> Self {
        let mut settings: Self = match Self::config_path() {
            Some(p) if p.is_file() => match fs::read_to_string(&p) {
                Ok(raw) => match serde_json::from_str::<Self>(&raw) {
                    Ok(parsed) => parsed,
                    Err(_) => {
                        // Back up corrupt settings.json so user data/templates are never silently destroyed
                        let _ = fs::copy(&p, p.with_extension("json.bak"));
                        Self::default()
                    }
                },
                Err(_) => Self::default(),
            },
            _ => Self::default(),
        };
        let needed_profile_migration = settings.profiles.is_empty();
        settings.ensure_profiles_consistent();
        // One-time migration from v0.1/v0.2 dark-first default into Craft warm light-mode first
        if !settings.ui_theme_v3 {
            settings.dark_mode = false;
            settings.ui_theme_v3 = true;
            let _ = settings.save();
        } else if needed_profile_migration {
            let _ = settings.save();
        }
        settings
    }

    pub fn save(&self) -> Result<(), String> {
        let Some(path) = Self::config_path() else {
            return Err("Kan configuratiemap niet bepalen.".to_string());
        };
        let json = serde_json::to_string_pretty(self).map_err(|e| e.to_string())?;
        crate::export::atomic_write_bytes(&path, json.as_bytes())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Project {
    #[serde(default = "default_project_id")]
    pub id: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub subtitle: String,
    #[serde(default)]
    pub introduction: String,
    /// Optional per-manual context/goal/audience to steer the local AI writing assistant.
    #[serde(default)]
    pub ai_context: String,
    #[serde(default = "default_timestamp")]
    pub created_at: DateTime<Local>,
    #[serde(default = "default_timestamp")]
    pub updated_at: DateTime<Local>,
    #[serde(default)]
    pub steps: Vec<Step>,
    #[serde(default)]
    pub branding: BrandingConfig,
}

fn default_project_id() -> String {
    Uuid::new_v4().to_string()
}

impl Project {
    pub fn new(title: impl Into<String>, branding: BrandingConfig) -> Self {
        let now = Local::now();
        Self {
            id: Uuid::new_v4().to_string(),
            title: title.into(),
            subtitle: "Stapsgewijze handleiding".to_string(),
            introduction: "Volg de onderstaande stappen om deze taak snel en foutloos uit te voeren.".to_string(),
            ai_context: String::new(),
            created_at: now,
            updated_at: now,
            steps: Vec::new(),
            branding,
        }
    }

    /// Resolve screenshot path against a project base directory (cross-platform `/` & `\` safe).
    /// Strictly confines resolution inside `project_dir` (blocks `..` traversal & external paths).
    pub fn resolve_screenshot_path(project_dir: &Path, step: &Step) -> Option<PathBuf> {
        let rel = step.screenshot_file.as_ref()?.trim();
        if rel.is_empty() {
            return None;
        }
        let normalized = rel.replace('\\', "/");
        let p = PathBuf::from(&normalized);
        let candidate = if p.is_absolute() {
            p
        } else {
            if p.components()
                .any(|c| matches!(c, std::path::Component::ParentDir | std::path::Component::RootDir | std::path::Component::Prefix(_)))
            {
                return None;
            }
            project_dir.join(&normalized)
        };
        let canon_root = fs::canonicalize(project_dir).ok()?;
        let canon_cand = fs::canonicalize(&candidate).ok()?;
        if !canon_cand.starts_with(&canon_root) || !canon_cand.is_file() {
            return None;
        }
        Some(canon_cand)
    }

    pub fn save_to_dir(&mut self, dir: &Path) -> Result<PathBuf, String> {
        fs::create_dir_all(dir.join("screenshots")).map_err(|e| e.to_string())?;
        self.updated_at = Local::now();
        let path = dir.join("project.json");
        let json = serde_json::to_string_pretty(self).map_err(|e| e.to_string())?;
        crate::export::atomic_write_bytes(&path, json.as_bytes())?;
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
