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
    DragDrop,
    TypeText,
    Shortcut,
    ManualNote,
}

impl StepKind {
    pub fn label_nl(&self) -> &'static str {
        self.label_localized("nl")
    }

    pub fn label_localized(&self, lang: &str) -> &'static str {
        let base = lang.to_ascii_lowercase();
        let base = base.split(['-', '_']).next().unwrap_or("en");
        match base {
            "nl" => match self {
                StepKind::LeftClick => "Klik",
                StepKind::RightClick => "Rechtsklik",
                StepKind::DoubleClick => "Dubbelklik",
                StepKind::DragDrop => "Slepen",
                StepKind::TypeText => "Typen",
                StepKind::Shortcut => "Sneltoets",
                StepKind::ManualNote => "Notitie",
            },
            "de" => match self {
                StepKind::LeftClick => "Klick",
                StepKind::RightClick => "Rechtsklick",
                StepKind::DoubleClick => "Doppelklick",
                StepKind::DragDrop => "Ziehen",
                StepKind::TypeText => "Tippen",
                StepKind::Shortcut => "Kürzel",
                StepKind::ManualNote => "Hinweis",
            },
            "fr" => match self {
                StepKind::LeftClick => "Clic",
                StepKind::RightClick => "Clic droit",
                StepKind::DoubleClick => "Double-clic",
                StepKind::DragDrop => "Glisser",
                StepKind::TypeText => "Saisie",
                StepKind::Shortcut => "Raccourci",
                StepKind::ManualNote => "Note",
            },
            "es" => match self {
                StepKind::LeftClick => "Clic",
                StepKind::RightClick => "Clic derecho",
                StepKind::DoubleClick => "Doble clic",
                StepKind::DragDrop => "Arrastrar",
                StepKind::TypeText => "Escribir",
                StepKind::Shortcut => "Atajo",
                StepKind::ManualNote => "Nota",
            },
            _ => match self {
                StepKind::LeftClick => "Click",
                StepKind::RightClick => "Right-click",
                StepKind::DoubleClick => "Double-click",
                StepKind::DragDrop => "Drag",
                StepKind::TypeText => "Type",
                StepKind::Shortcut => "Shortcut",
                StepKind::ManualNote => "Note",
            },
        }
    }

    pub fn badge_color(&self) -> [u8; 3] {
        match self {
            StepKind::LeftClick => [37, 99, 235],    // Blue
            StepKind::RightClick => [124, 58, 237],  // Purple
            StepKind::DoubleClick => [14, 116, 144], // Cyan
            StepKind::DragDrop => [234, 88, 12],     // Orange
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

    /// Normalized click or drag-start coordinate (0.0..=1.0)
    #[serde(default)]
    pub click_pos: Option<(f32, f32)>,

    /// Optional normalized drag-drop destination coordinate (0.0..=1.0) when dragging items on screen
    #[serde(default)]
    pub drag_to_pos: Option<(f32, f32)>,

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
            drag_to_pos: None,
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
        Self::build_auto_text_localized("nl", kind, ui, typed_text, mask_typed)
    }

    /// Default title for a newly created blank guide matching the active UI language.
    pub fn default_new_guide_title(lang: &str) -> &'static str {
        match lang.to_ascii_lowercase().split(['-', '_']).next().unwrap_or("en") {
            "nl" => "Nieuwe handleiding",
            "de" => "Neue Anleitung",
            "fr" => "Nouveau guide",
            "es" => "Nueva guía",
            "pt" => "Novo guia",
            "it" => "Nuova guida",
            _ => "New guide",
        }
    }

    /// Default title for a newly created recording matching the active UI language.
    pub fn default_new_recording_title(lang: &str) -> &'static str {
        match lang.to_ascii_lowercase().split(['-', '_']).next().unwrap_or("en") {
            "nl" => "Nieuwe opname",
            "de" => "Neue Aufnahme",
            "fr" => "Nouvel enregistrement",
            "es" => "Nueva grabación",
            "pt" => "Nova gravação",
            "it" => "Nuova registrazione",
            _ => "New recording",
        }
    }

    /// Default title & description for a manual camera screenshot matching the active UI language.
    pub fn default_manual_screenshot_text(lang: &str) -> (&'static str, &'static str) {
        match lang.to_ascii_lowercase().split(['-', '_']).next().unwrap_or("en") {
            "nl" => ("Handmatige schermopname", "Voeg hier je uitleg toe voor dit scherm."),
            "de" => ("Manueller Screenshot", "Füge hier deine Erklärung für diesen Bildschirm hinzu."),
            "fr" => ("Capture d'écran manuelle", "Ajoutez ici votre explication pour cet écran."),
            "es" => ("Captura de pantalla manual", "Añade aquí tu explicación para esta pantalla."),
            _ => ("Manual screenshot", "Add your explanation for this screen here."),
        }
    }

    /// Localized auto-generated instruction matching the user's active UI language (`nl`, `en`, `de`, `fr`, `es`, ...).
    pub fn build_auto_text_localized(
        lang: &str,
        kind: StepKind,
        ui: &UiElementInfo,
        typed_text: Option<&str>,
        mask_typed: bool,
    ) -> (String, String) {
        let code = lang.to_ascii_lowercase();
        let base = code.split(['-', '_']).next().unwrap_or("en");
        if base == "nl" {
            return Self::build_auto_text_nl_inner(kind, ui, typed_text, mask_typed);
        }

        let name = ui.name.trim();
        let app_suffix = if !ui.app_name.is_empty() {
            match base {
                "fr" => format!(" dans {}", ui.app_name),
                "es" => format!(" en {}", ui.app_name),
                _ => format!(" in {}", ui.app_name),
            }
        } else {
            String::new()
        };

        match base {
            "de" => match kind {
                StepKind::LeftClick => {
                    if !name.is_empty() {
                        (
                            format!("Klicke auf '{}'", truncate_str(name, 42)),
                            format!("Klicke auf '{}'{} um fortzufahren.", name, app_suffix),
                        )
                    } else {
                        (
                            "Klicke auf den markierten Bereich".to_string(),
                            format!("Klicke auf die markierte Stelle{}.", app_suffix),
                        )
                    }
                }
                StepKind::RightClick => {
                    if !name.is_empty() {
                        (
                            format!("Rechtsklick auf '{}'", truncate_str(name, 38)),
                            format!("Klicke mit der rechten Maustaste auf '{}'{}.", name, app_suffix),
                        )
                    } else {
                        (
                            "Kontextmenü öffnen".to_string(),
                            format!("Klicke mit der rechten Maustaste auf die markierte Stelle{}.", app_suffix),
                        )
                    }
                }
                StepKind::DoubleClick => {
                    if !name.is_empty() {
                        (
                            format!("Doppelklick auf '{}'", truncate_str(name, 38)),
                            format!("Doppelklicke auf '{}'{} um es zu öffnen.", name, app_suffix),
                        )
                    } else {
                        (
                            "Doppelklick auf das Element".to_string(),
                            format!("Doppelklicke auf die markierte Stelle{}.", app_suffix),
                        )
                    }
                }
                StepKind::DragDrop => (
                    if !name.is_empty() {
                        format!("Ziehe '{}'", truncate_str(name, 40))
                    } else {
                        "Element ziehen".to_string()
                    },
                    format!("Ziehe das markierte Element an das Ziel{}.", app_suffix),
                ),
                StepKind::TypeText => {
                    let fld = if !name.is_empty() { format!("das Feld '{}'", name) } else { "das Eingabefeld".to_string() };
                    if ui.is_password || mask_typed {
                        (
                            format!("Eingabe in {}", truncate_str(&fld, 36)),
                            format!("Gib deine Daten in {}{} ein (aus Datenschutzgründen verborgen).", fld, app_suffix),
                        )
                    } else if let Some(txt) = typed_text.filter(|t| !t.trim().is_empty()) {
                        (
                            format!("Tippe in {}", truncate_str(&fld, 38)),
                            format!("Gib '{}' in {}{} ein.", txt.trim(), fld, app_suffix),
                        )
                    } else {
                        (
                            format!("Ausfüllen: {}", truncate_str(&fld, 36)),
                            format!("Gib den gewünschten Text in {}{} ein.", fld, app_suffix),
                        )
                    }
                }
                StepKind::Shortcut => {
                    let keys = typed_text.unwrap_or("Tastenkürzel");
                    (
                        format!("Drücke {}", keys),
                        format!("Verwende das Tastenkürzel {}{}.", keys, app_suffix),
                    )
                }
                StepKind::ManualNote => ("Hinweis / Erklärung".to_string(), "Füge hier deine eigene Erklärung hinzu.".to_string()),
            },
            "fr" => match kind {
                StepKind::LeftClick => {
                    if !name.is_empty() {
                        (
                            format!("Cliquez sur '{}'", truncate_str(name, 42)),
                            format!("Cliquez sur '{}'{} pour continuer.", name, app_suffix),
                        )
                    } else {
                        (
                            "Cliquez sur la zone indiquée".to_string(),
                            format!("Cliquez à l'endroit indiqué{}.", app_suffix),
                        )
                    }
                }
                StepKind::RightClick => {
                    if !name.is_empty() {
                        (
                            format!("Clic droit sur '{}'", truncate_str(name, 38)),
                            format!("Faites un clic droit sur '{}'{}.", name, app_suffix),
                        )
                    } else {
                        (
                            "Ouvrir le menu contextuel".to_string(),
                            format!("Faites un clic droit à l'endroit indiqué{}.", app_suffix),
                        )
                    }
                }
                StepKind::DoubleClick => {
                    if !name.is_empty() {
                        (
                            format!("Double-cliquez sur '{}'", truncate_str(name, 38)),
                            format!("Double-cliquez sur '{}'{} pour l'ouvrir.", name, app_suffix),
                        )
                    } else {
                        (
                            "Double-cliquez sur l'élément".to_string(),
                            format!("Double-cliquez à l'endroit indiqué{}.", app_suffix),
                        )
                    }
                }
                StepKind::DragDrop => (
                    if !name.is_empty() {
                        format!("Faites glisser '{}'", truncate_str(name, 38))
                    } else {
                        "Faites glisser l'élément".to_string()
                    },
                    format!("Faites glisser l'élément sélectionné vers la destination{}.", app_suffix),
                ),
                StepKind::TypeText => {
                    let fld = if !name.is_empty() { format!("le champ '{}'", name) } else { "le champ de saisie".to_string() };
                    if ui.is_password || mask_typed {
                        (
                            format!("Remplir {}", truncate_str(&fld, 36)),
                            format!("Saisissez vos identifiants dans {}{} (masqué par confidentialité).", fld, app_suffix),
                        )
                    } else if let Some(txt) = typed_text.filter(|t| !t.trim().is_empty()) {
                        (
                            format!("Saisir dans {}", truncate_str(&fld, 38)),
                            format!("Tapez '{}' dans {}{}.", txt.trim(), fld, app_suffix),
                        )
                    } else {
                        (
                            format!("Remplir {}", truncate_str(&fld, 38)),
                            format!("Saisissez le texte souhaité dans {}{}.", fld, app_suffix),
                        )
                    }
                }
                StepKind::Shortcut => {
                    let keys = typed_text.unwrap_or("raccourci");
                    (
                        format!("Appuyez sur {}", keys),
                        format!("Utilisez le raccourci clavier {}{}.", keys, app_suffix),
                    )
                }
                StepKind::ManualNote => ("Note / Explication".to_string(), "Ajoutez votre explication ici.".to_string()),
            },
            "es" => match kind {
                StepKind::LeftClick => {
                    if !name.is_empty() {
                        (
                            format!("Haz clic en '{}'", truncate_str(name, 42)),
                            format!("Haz clic en '{}'{} para continuar.", name, app_suffix),
                        )
                    } else {
                        (
                            "Haz clic en el punto indicado".to_string(),
                            format!("Haz clic en la ubicación marcada{}.", app_suffix),
                        )
                    }
                }
                StepKind::RightClick => {
                    if !name.is_empty() {
                        (
                            format!("Clic derecho en '{}'", truncate_str(name, 38)),
                            format!("Haz clic derecho en '{}'{}.", name, app_suffix),
                        )
                    } else {
                        (
                            "Abrir menú contextual".to_string(),
                            format!("Haz clic derecho en la ubicación marcada{}.", app_suffix),
                        )
                    }
                }
                StepKind::DoubleClick => {
                    if !name.is_empty() {
                        (
                            format!("Doble clic en '{}'", truncate_str(name, 38)),
                            format!("Haz doble clic en '{}'{} para abrirlo.", name, app_suffix),
                        )
                    } else {
                        (
                            "Doble clic en el elemento".to_string(),
                            format!("Haz doble clic en la ubicación marcada{}.", app_suffix),
                        )
                    }
                }
                StepKind::DragDrop => (
                    if !name.is_empty() {
                        format!("Arrastra '{}'", truncate_str(name, 40))
                    } else {
                        "Arrastra el elemento".to_string()
                    },
                    format!("Arrastra el elemento marcado hasta su destino{}.", app_suffix),
                ),
                StepKind::TypeText => {
                    let fld = if !name.is_empty() { format!("el campo '{}'", name) } else { "el campo de texto".to_string() };
                    if ui.is_password || mask_typed {
                        (
                            format!("Completa {}", truncate_str(&fld, 36)),
                            format!("Introduce tus datos en {}{} (oculto por privacidad).", fld, app_suffix),
                        )
                    } else if let Some(txt) = typed_text.filter(|t| !t.trim().is_empty()) {
                        (
                            format!("Escribe en {}", truncate_str(&fld, 38)),
                            format!("Escribe '{}' en {}{}.", txt.trim(), fld, app_suffix),
                        )
                    } else {
                        (
                            format!("Completa {}", truncate_str(&fld, 38)),
                            format!("Introduce el texto deseado en {}{}.", fld, app_suffix),
                        )
                    }
                }
                StepKind::Shortcut => {
                    let keys = typed_text.unwrap_or("atajo");
                    (
                        format!("Pulsa {}", keys),
                        format!("Usa el atajo de teclado {}{}.", keys, app_suffix),
                    )
                }
                StepKind::ManualNote => ("Nota / Explicación".to_string(), "Añade aquí tu explicación.".to_string()),
            },
            // Default: English (for `en` and all remaining languages)
            _ => {
                let ctrl_en = control_type_to_en(&ui.control_type);
                match kind {
                    StepKind::LeftClick => {
                        if !name.is_empty() {
                            let title = format!("Click '{}'", truncate_str(name, 42));
                            let desc = if ctrl_en.is_empty() {
                                format!("Click '{}'{} to continue.", name, app_suffix)
                            } else {
                                format!("Click the '{}' {}{}.", name, ctrl_en, app_suffix)
                            };
                            (title, desc)
                        } else if !ctrl_en.is_empty() {
                            (
                                format!("Click the {}", ctrl_en),
                                format!("Click the highlighted {}{}.", ctrl_en, app_suffix),
                            )
                        } else {
                            (
                                "Click the highlighted area".to_string(),
                                format!("Click the marked spot on the screen{}.", app_suffix),
                            )
                        }
                    }
                    StepKind::RightClick => {
                        if !name.is_empty() {
                            (
                                format!("Right-click '{}'", truncate_str(name, 38)),
                                format!("Right-click '{}'{} to open the context menu.", name, app_suffix),
                            )
                        } else {
                            (
                                "Open the context menu".to_string(),
                                format!("Right-click the highlighted spot{}.", app_suffix),
                            )
                        }
                    }
                    StepKind::DoubleClick => {
                        if !name.is_empty() {
                            (
                                format!("Double-click '{}'", truncate_str(name, 38)),
                                format!("Double-click '{}'{} to open it.", name, app_suffix),
                            )
                        } else {
                            (
                                "Double-click the item".to_string(),
                                format!("Double-click the highlighted spot{}.", app_suffix),
                            )
                        }
                    }
                    StepKind::DragDrop => (
                        if !name.is_empty() {
                            format!("Drag '{}'", truncate_str(name, 40))
                        } else {
                            "Drag the item".to_string()
                        },
                        format!("Drag the highlighted item to the destination{}.", app_suffix),
                    ),
                    StepKind::TypeText => {
                        let field_label = if !name.is_empty() {
                            format!("the '{}' field", name)
                        } else {
                            "the input field".to_string()
                        };
                        if ui.is_password || mask_typed {
                            (
                                format!(
                                    "Enter {}",
                                    if !name.is_empty() {
                                        format!("'{}'", truncate_str(name, 34))
                                    } else {
                                        "credentials".to_string()
                                    }
                                ),
                                format!(
                                    "Enter your details in {}{} (input hidden for privacy).",
                                    field_label, app_suffix
                                ),
                            )
                        } else if let Some(txt) = typed_text.filter(|t| !t.trim().is_empty()) {
                            (
                                format!("Type in {}", truncate_str(&field_label, 38)),
                                format!("Type '{}' in {}{}.", txt.trim(), field_label, app_suffix),
                            )
                        } else {
                            (
                                format!("Fill in {}", truncate_str(&field_label, 38)),
                                format!("Enter the desired text in {}{}.", field_label, app_suffix),
                            )
                        }
                    }
                    StepKind::Shortcut => {
                        let keys = typed_text.unwrap_or("shortcut");
                        (
                            format!("Press {}", keys),
                            format!("Press {} on your keyboard{}.", keys, app_suffix),
                        )
                    }
                    StepKind::ManualNote => (
                        "Note / Explanation".to_string(),
                        "Add your explanation here.".to_string(),
                    ),
                }
            }
        }
    }

    fn build_auto_text_nl_inner(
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
            StepKind::DragDrop => {
                if !name.is_empty() {
                    (
                        format!("Sleep '{}'", truncate_str(name, 40)),
                        format!("Sleep '{}' naar de gewenste locatie{}.", name, app_suffix),
                    )
                } else {
                    (
                        "Sleep het item".to_string(),
                        format!("Sleep het gemarkeerde item naar het doel{}.", app_suffix),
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

    /// Generates rich, localized drag-and-drop instructions explicitly stating WHAT is dragged,
    /// FROM where, and TO where (e.g. folder-to-folder or ZIP-to-folder drags in Explorer!).
    pub fn build_drag_text_localized(
        lang: &str,
        item_name: &str,
        from_loc: &str,
        to_loc: &str,
        app_name: &str,
    ) -> (String, String) {
        let base = lang.to_ascii_lowercase();
        let base = base.split(['-', '_']).next().unwrap_or("en");
        let item = item_name.trim();
        let from = from_loc.trim();
        let to = to_loc.trim();
        let app_sfx = if !app_name.trim().is_empty()
            && !app_name.trim().eq_ignore_ascii_case(from)
            && !app_name.trim().eq_ignore_ascii_case(to)
        {
            match base {
                "fr" => format!(" dans {}", app_name.trim()),
                "es" => format!(" en {}", app_name.trim()),
                _ => format!(" in {}", app_name.trim()),
            }
        } else {
            String::new()
        };

        if base == "nl" {
            let title = match (!item.is_empty(), !to.is_empty()) {
                (true, true) => format!("Sleep '{}' naar '{}'", truncate_str(item, 32), truncate_str(to, 24)),
                (true, false) => format!("Sleep '{}'", truncate_str(item, 40)),
                (false, true) => format!("Sleep naar '{}'", truncate_str(to, 34)),
                (false, false) => "Sleep naar de doelmap".to_string(),
            };
            let desc = match (!item.is_empty(), !from.is_empty() && !from.eq_ignore_ascii_case(item), !to.is_empty()) {
                (true, true, true) => format!("Sleep '{}' vanuit '{}' naar '{}'{}.", item, from, to, app_sfx),
                (true, false, true) => format!("Sleep '{}' naar '{}'{}.", item, to, app_sfx),
                (true, true, false) => format!("Sleep '{}' vanuit '{}' naar de gemarkeerde doelplek{}.", item, from, app_sfx),
                (true, false, false) => format!("Sleep '{}' naar de gemarkeerde doelplek{}.", item, app_sfx),
                (false, true, true) => format!("Sleep het item vanuit '{}' naar '{}'{}.", from, to, app_sfx),
                (false, false, true) => format!("Sleep het item naar '{}'{}.", to, app_sfx),
                _ => format!("Sleep het gemarkeerde item naar de aangegeven doelplek{}.", app_sfx),
            };
            return (title, desc);
        }

        if base == "de" {
            let title = match (!item.is_empty(), !to.is_empty()) {
                (true, true) => format!("Ziehe '{}' nach '{}'", truncate_str(item, 24), truncate_str(to, 22)),
                (true, false) => format!("Ziehe '{}'", truncate_str(item, 38)),
                (false, true) => format!("Ziehe nach '{}'", truncate_str(to, 34)),
                (false, false) => "Zum Ziel ziehen".to_string(),
            };
            let desc = match (!item.is_empty(), !from.is_empty() && !from.eq_ignore_ascii_case(item), !to.is_empty()) {
                (true, true, true) => format!("Ziehe '{}' aus '{}' nach '{}'{}.", item, from, to, app_sfx),
                (true, false, true) => format!("Ziehe '{}' nach '{}'{}.", item, to, app_sfx),
                _ => format!("Ziehe das markierte Element an die angegebene Zielstelle{}.", app_sfx),
            };
            return (title, desc);
        }

        // English & fallback
        let title = match (!item.is_empty(), !to.is_empty()) {
            (true, true) => format!("Drag '{}' to '{}'", truncate_str(item, 32), truncate_str(to, 24)),
            (true, false) => format!("Drag '{}'", truncate_str(item, 40)),
            (false, true) => format!("Drag to '{}'", truncate_str(to, 34)),
            (false, false) => "Drag to destination".to_string(),
        };
        let desc = match (!item.is_empty(), !from.is_empty() && !from.eq_ignore_ascii_case(item), !to.is_empty()) {
            (true, true, true) => format!("Drag '{}' from '{}' to '{}'{}.", item, from, to, app_sfx),
            (true, false, true) => format!("Drag '{}' to '{}'{}.", item, to, app_sfx),
            (true, true, false) => format!("Drag '{}' from '{}' to the highlighted target{}.", item, from, app_sfx),
            (true, false, false) => format!("Drag '{}' to the highlighted target{}.", item, app_sfx),
            (false, true, true) => format!("Drag the item from '{}' to '{}'{}.", from, to, app_sfx),
            (false, false, true) => format!("Drag the item to '{}'{}.", to, app_sfx),
            _ => format!("Drag the highlighted item to the marked destination{}.", app_sfx),
        };
        (title, desc)
    }

    /// Generates rich, localized instructions when copying, cutting, or pasting FILES or FOLDERS
    /// (from Windows Explorer `CF_HDROP`), explicitly stating WHICH item and FROM WHERE -> TO WHERE!
    pub fn build_file_clipboard_text_localized(
        lang: &str,
        action: &str, // "copy" | "cut" | "paste"
        item_label: &str,
        is_folder: bool,
        from_loc: &str,
        to_loc: &str,
        keys: &str,
    ) -> (String, String) {
        let base = lang.to_ascii_lowercase();
        let base = base.split(['-', '_']).next().unwrap_or("en");
        let item = item_label.trim();
        let from = from_loc.trim();
        let to = to_loc.trim();

        let keys_nl = if keys.trim().is_empty() {
            String::new()
        } else {
            format!(" met {}", keys.trim())
        };
        let keys_en = if keys.trim().is_empty() {
            String::new()
        } else {
            format!(" using {}", keys.trim())
        };

        if base == "nl" {
            let noun = if is_folder { "map" } else { "bestand" };
            let noun_art = if is_folder { "de map" } else { "het bestand" };
            return match action {
                "copy" => {
                    let title = format!("Kopieer {} '{}'", noun, truncate_str(item, 30));
                    let desc = if !from.is_empty() {
                        format!("Kopieer {} '{}' vanuit '{}'{}.", noun_art, item, from, keys_nl)
                    } else {
                        format!("Kopieer {} '{}'{}.", noun_art, item, keys_nl)
                    };
                    (title, desc)
                }
                "cut" => {
                    let title = format!("Knip {} '{}'", noun, truncate_str(item, 32));
                    let desc = if !from.is_empty() {
                        format!("Knip {} '{}' vanuit '{}'{keys_nl} om te verplaatsen.", noun_art, item, from)
                    } else {
                        format!("Knip {} '{}'{keys_nl} om te verplaatsen.", noun_art, item)
                    };
                    (title, desc)
                }
                _ => {
                    let title = if !to.is_empty() {
                        format!("Plak '{}' in '{}'", truncate_str(item, 24), truncate_str(to, 22))
                    } else {
                        format!("Plak {} '{}'", noun, truncate_str(item, 32))
                    };
                    let desc = match (!from.is_empty(), !to.is_empty()) {
                        (true, true) => format!("Plak {} '{}' (vanuit '{}') in de map '{}'{keys_nl}.", noun_art, item, from, to),
                        (false, true) => format!("Plak {} '{}' in de map '{}'{keys_nl}.", noun_art, item, to),
                        (true, false) => format!("Plak {} '{}' (vanuit '{}') op deze locatie{keys_nl}.", noun_art, item, from),
                        (false, false) => format!("Plak {} '{}' op deze locatie{keys_nl}.", noun_art, item),
                    };
                    (title, desc)
                }
            };
        }

        // English & fallback
        let noun = if is_folder { "folder" } else { "file" };
        match action {
            "copy" => {
                let title = format!("Copy {} '{}'", noun, truncate_str(item, 30));
                let desc = if !from.is_empty() {
                    format!("Copy the {} '{}' from '{}'{keys_en}.", noun, item, from)
                } else {
                    format!("Copy the {} '{}'{keys_en}.", noun, item)
                };
                (title, desc)
            }
            "cut" => {
                let title = format!("Cut {} '{}'", noun, truncate_str(item, 32));
                let desc = if !from.is_empty() {
                    format!("Cut the {} '{}' from '{}'{keys_en} to move it.", noun, item, from)
                } else {
                    format!("Cut the {} '{}'{keys_en} to move it.", noun, item)
                };
                (title, desc)
            }
            _ => {
                let title = if !to.is_empty() {
                    format!("Paste '{}' into '{}'", truncate_str(item, 24), truncate_str(to, 22))
                } else {
                    format!("Paste {} '{}'", noun, truncate_str(item, 32))
                };
                let desc = match (!from.is_empty(), !to.is_empty()) {
                    (true, true) => format!("Paste the {} '{}' (from '{}') into '{}'{keys_en}.", noun, item, from, to),
                    (false, true) => format!("Paste the {} '{}' into '{}'{keys_en}.", noun, item, to),
                    (true, false) => format!("Paste the {} '{}' (from '{}') here{keys_en}.", noun, item, from),
                    (false, false) => format!("Paste the {} '{}' here{keys_en}.", noun, item),
                };
                (title, desc)
            }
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
        Self::build_shortcut_text_localized("nl", keys, ui, clipboard_text, mask_sensitive)
    }

    /// Localized keyboard-shortcut text builder (`nl`, `en`, `de`, `fr`, `es`, ...).
    pub fn build_shortcut_text_localized(
        lang: &str,
        keys: &str,
        ui: &UiElementInfo,
        clipboard_text: Option<&str>,
        mask_sensitive: bool,
    ) -> (String, String) {
        let base = lang.to_ascii_lowercase();
        let base = base.split(['-', '_']).next().unwrap_or("en");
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

        if base != "nl" {
            if k_low == "ctrl + c" || k_low == "cmd + c" {
                if let Some(txt) = clip_clean {
                    return (
                        format!("Copy '{}'", truncate_str(&txt, 36)),
                        format!("Select '{}' and press {combo_label} + C{} to copy it.", txt, app_suffix),
                    );
                }
                return (
                    format!("Copy selection ({combo_label} + C)"),
                    format!("Press {combo_label} + C{} to copy the selected content.", app_suffix),
                );
            }
            if k_low == "ctrl + x" || k_low == "cmd + x" {
                if let Some(txt) = clip_clean {
                    return (
                        format!("Cut '{}'", truncate_str(&txt, 38)),
                        format!("Select '{}' and press {combo_label} + X{} to cut it.", txt, app_suffix),
                    );
                }
                return (
                    format!("Cut selection ({combo_label} + X)"),
                    format!("Press {combo_label} + X{} to cut the selected content.", app_suffix),
                );
            }
            if k_low == "ctrl + v" || k_low == "cmd + v" {
                return match (clip_clean, field_clean) {
                    (Some(txt), Some(fld)) => (
                        format!("Paste '{}' in '{}'", truncate_str(&txt, 26), truncate_str(&fld, 22)),
                        format!("Paste '{}' into '{}' using {combo_label} + V{}.", txt, fld, app_suffix),
                    ),
                    (Some(txt), None) => (
                        format!("Paste '{}'", truncate_str(&txt, 38)),
                        format!("Paste '{}' using {combo_label} + V{}.", txt, app_suffix),
                    ),
                    (None, Some(fld)) => (
                        format!("Paste into '{}'", truncate_str(&fld, 34)),
                        format!("Paste the copied content into '{}' using {combo_label} + V{}.", fld, app_suffix),
                    ),
                    (None, None) => (
                        format!("Paste ({combo_label} + V)"),
                        format!("Paste the copied content using {combo_label} + V{}.", app_suffix),
                    ),
                };
            }
            return Self::build_auto_text_localized(lang, StepKind::Shortcut, ui, Some(keys), mask_sensitive);
        }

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

        Self::build_auto_text_localized("nl", StepKind::Shortcut, ui, Some(keys), mask_sensitive)
    }
}

pub fn control_type_to_en(ctrl: &str) -> &'static str {
    match ctrl {
        "Button" => "button",
        "Edit" => "input field",
        "MenuItem" => "menu item",
        "TabItem" => "tab",
        "CheckBox" => "checkbox",
        "RadioButton" => "option",
        "ComboBox" => "dropdown",
        "Hyperlink" => "link",
        "ListItem" => "item",
        "TreeItem" => "item",
        "SplitButton" => "button",
        "DataItem" => "cell",
        "Document" => "document",
        _ => "",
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

#[derive(Debug, Clone, Copy)]
pub struct ExportStrings {
    pub lang_code: &'static str,
    pub office_locale: &'static str,
    pub guide_upper: &'static str,
    pub guide_title: &'static str,
    pub step_upper: &'static str,
    pub steps_upper: &'static str,
    pub step_title: &'static str,
    pub step_lower: &'static str,
    pub steps_lower: &'static str,
    pub page_word: &'static str,
    pub of_word: &'static str,
    pub of_upper: &'static str,
    pub desc_heading_upper: &'static str,
    pub outro_title: &'static str,
    pub all_steps_btn: &'static str,
    pub theme_btn: &'static str,
    pub prev_btn: &'static str,
    pub next_btn: &'static str,
    pub no_steps_title: &'static str,
    pub no_steps_desc: &'static str,
}

impl ExportStrings {
    pub fn for_language(lang: &str) -> Self {
        let base = lang.to_ascii_lowercase();
        let base = base.split(['-', '_']).next().unwrap_or("en");
        match base {
            "nl" => Self {
                lang_code: "nl",
                office_locale: "nl-NL",
                guide_upper: "HANDLEIDING",
                guide_title: "Handleiding",
                step_upper: "STAP",
                steps_upper: "STAPPEN",
                step_title: "Stap",
                step_lower: "stap",
                steps_lower: "stappen",
                page_word: "Pagina",
                of_word: "van",
                of_upper: "VAN",
                desc_heading_upper: "UITLEG",
                outro_title: "Klaar! Alle stappen voltooid",
                all_steps_btn: "Alle stappen",
                theme_btn: "Licht / Donker",
                prev_btn: "← Vorige",
                next_btn: "Volgende →",
                no_steps_title: "Geen stappen",
                no_steps_desc: "Deze handleiding bevat nog geen stappen.",
            },
            "de" => Self {
                lang_code: "de",
                office_locale: "de-DE",
                guide_upper: "ANLEITUNG",
                guide_title: "Anleitung",
                step_upper: "SCHRITT",
                steps_upper: "SCHRITTE",
                step_title: "Schritt",
                step_lower: "Schritt",
                steps_lower: "Schritte",
                page_word: "Seite",
                of_word: "von",
                of_upper: "VON",
                desc_heading_upper: "ERKLÄRUNG",
                outro_title: "Fertig! Alle Schritte abgeschlossen",
                all_steps_btn: "Alle Schritte",
                theme_btn: "Hell / Dunkel",
                prev_btn: "← Zurück",
                next_btn: "Weiter →",
                no_steps_title: "Keine Schritte",
                no_steps_desc: "Diese Anleitung enthält noch keine Schritte.",
            },
            "fr" => Self {
                lang_code: "fr",
                office_locale: "fr-FR",
                guide_upper: "GUIDE",
                guide_title: "Guide",
                step_upper: "ÉTAPE",
                steps_upper: "ÉTAPES",
                step_title: "Étape",
                step_lower: "étape",
                steps_lower: "étapes",
                page_word: "Page",
                of_word: "sur",
                of_upper: "SUR",
                desc_heading_upper: "EXPLICATION",
                outro_title: "Terminé ! Toutes les étapes sont achevées",
                all_steps_btn: "Toutes les étapes",
                theme_btn: "Clair / Sombre",
                prev_btn: "← Précédent",
                next_btn: "Suivant →",
                no_steps_title: "Aucune étape",
                no_steps_desc: "Ce guide ne contient pas encore d'étapes.",
            },
            "es" => Self {
                lang_code: "es",
                office_locale: "es-ES",
                guide_upper: "GUÍA",
                guide_title: "Guía",
                step_upper: "PASO",
                steps_upper: "PASOS",
                step_title: "Paso",
                step_lower: "paso",
                steps_lower: "pasos",
                page_word: "Página",
                of_word: "de",
                of_upper: "DE",
                desc_heading_upper: "INSTRUCCIONES",
                outro_title: "¡Listo! Todos los pasos completados",
                all_steps_btn: "Todos los pasos",
                theme_btn: "Claro / Oscuro",
                prev_btn: "← Anterior",
                next_btn: "Siguiente →",
                no_steps_title: "Sin pasos",
                no_steps_desc: "Esta guía aún no contiene pasos.",
            },
            _ => Self {
                lang_code: "en",
                office_locale: "en-US",
                guide_upper: "GUIDE",
                guide_title: "Guide",
                step_upper: "STEP",
                steps_upper: "STEPS",
                step_title: "Step",
                step_lower: "step",
                steps_lower: "steps",
                page_word: "Page",
                of_word: "of",
                of_upper: "OF",
                desc_heading_upper: "INSTRUCTIONS",
                outro_title: "Done! All steps completed",
                all_steps_btn: "All steps",
                theme_btn: "Light / Dark",
                prev_btn: "← Previous",
                next_btn: "Next →",
                no_steps_title: "No steps",
                no_steps_desc: "This guide does not contain any steps yet.",
            },
        }
    }

    pub fn outro_subtitle(&self, step_count: usize, title: &str, watched: bool) -> String {
        match self.lang_code {
            "nl" => {
                let verb = if watched { "bekeken" } else { "doorlopen" };
                let count_phrase = if step_count == 1 {
                    "de stap".to_string()
                } else {
                    format!("alle {step_count} stappen")
                };
                format!("Je hebt {count_phrase} van '{title}' {verb}.")
            }
            "de" => {
                let verb = if watched { "angesehen" } else { "abgeschlossen" };
                let count_phrase = if step_count == 1 {
                    "den Schritt".to_string()
                } else {
                    format!("alle {step_count} Schritte")
                };
                format!("Du hast {count_phrase} von '{title}' {verb}.")
            }
            "fr" => {
                let count_phrase = if step_count == 1 {
                    "l'étape".to_string()
                } else {
                    format!("les {step_count} étapes")
                };
                format!("Vous avez parcouru {count_phrase} de '{title}'.")
            }
            "es" => {
                let count_phrase = if step_count == 1 {
                    "el paso".to_string()
                } else {
                    format!("los {step_count} pasos")
                };
                format!("Has completado {count_phrase} de '{title}'.")
            }
            _ => {
                let verb = if watched { "watched" } else { "completed" };
                let count_phrase = if step_count == 1 {
                    "the step".to_string()
                } else {
                    format!("all {step_count} steps")
                };
                format!("You have {verb} {count_phrase} of '{title}'.")
            }
        }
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
    /// ISO language code of this guide (e.g. `"nl"`, `"en"`, `"de"`, `"fr"`, `"es"`).
    /// Empty in legacy saved projects (defaults to `"nl"` for backwards compatibility).
    #[serde(default)]
    pub language: String,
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
        Self::new_localized(title, branding, "nl")
    }

    pub fn new_localized(title: impl Into<String>, branding: BrandingConfig, lang: &str) -> Self {
        let now = Local::now();
        let base = lang.to_ascii_lowercase();
        let base = base.split(['-', '_']).next().unwrap_or("en");
        let (subtitle, introduction) = match base {
            "nl" => (
                "Stapsgewijze handleiding",
                "Volg de onderstaande stappen om deze taak snel en foutloos uit te voeren.",
            ),
            "de" => (
                "Schritt-für-Schritt-Anleitung",
                "Folge den Schritten unten, um diese Aufgabe schnell und fehlerfrei zu erledigen.",
            ),
            "fr" => (
                "Guide étape par étape",
                "Suivez les étapes ci-dessous pour accomplir cette tâche rapidement et sans erreur.",
            ),
            "es" => (
                "Guía paso a paso",
                "Sigue los pasos a continuación para completar esta tarea de forma rápida y precisa.",
            ),
            _ => (
                "Step-by-step guide",
                "Follow the steps below to complete this task quickly and accurately.",
            ),
        };
        Self {
            id: Uuid::new_v4().to_string(),
            title: title.into(),
            subtitle: subtitle.to_string(),
            introduction: introduction.to_string(),
            language: base.to_string(),
            ai_context: String::new(),
            created_at: now,
            updated_at: now,
            steps: Vec::new(),
            branding,
        }
    }

    pub fn effective_language(&self) -> &str {
        let trimmed = self.language.trim();
        if trimmed.is_empty() {
            "nl"
        } else {
            trimmed
        }
    }

    pub fn export_strings(&self) -> ExportStrings {
        ExportStrings::for_language(self.effective_language())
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
