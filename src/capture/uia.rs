use crate::capture::screen::{
    focused_caret_rect, foreground_window_info, friendly_process_name, window_info_at, MonitorRect,
};
use crate::model::{NormRect, UiElementInfo};

#[cfg(windows)]
pub struct UiaInspector {
    automation: Option<windows::Win32::UI::Accessibility::IUIAutomation>,
    com_initialized: bool,
}

#[cfg(windows)]
impl UiaInspector {
    /// Must be created on the dedicated capture worker thread (initializes COM STA).
    pub fn new() -> Self {
        use windows::Win32::System::Com::{
            CoCreateInstance, CoInitializeEx, CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED,
        };
        use windows::Win32::UI::Accessibility::CUIAutomation;

        unsafe {
            let com_ok = CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_ok();
            let automation = CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER).ok();
            Self {
                automation,
                com_initialized: com_ok,
            }
        }
    }

    /// Inspects the Windows UI element at screen coordinates (x, y).
    /// Walks up to 4 ancestor nodes if the immediate hit element is an unnamed icon/text inside a button.
    pub fn inspect_at(&self, x: i32, y: i32, monitor: MonitorRect) -> UiElementInfo {
        use windows::Win32::Foundation::POINT;
        use windows::Win32::UI::Accessibility::{IUIAutomationElement, UIA_CONTROLTYPE_ID};

        let (win_app, win_title, win_rect) = window_info_at(x, y, monitor);
        let mut info = UiElementInfo {
            app_name: win_app,
            window_title: win_title,
            window_rect: win_rect,
            ..Default::default()
        };

        let Some(ref uia) = self.automation else {
            return info;
        };

        unsafe {
            let Ok(elem) = uia.ElementFromPoint(POINT { x, y }) else {
                return info;
            };

            // Read initial element properties (check HelpText too for WinUI 3 / Windows 11 Taskbar & toolbar icons!)
            let mut best_elem: IUIAutomationElement = elem.clone();
            let mut best_name = read_name(&elem);
            if best_name.is_empty() {
                best_name = elem
                    .CurrentHelpText()
                    .map(|b| b.to_string())
                    .unwrap_or_default();
            }
            let mut best_ctrl_id = elem
                .CurrentControlType()
                .unwrap_or(UIA_CONTROLTYPE_ID(0));
            let mut is_password = elem.CurrentIsPassword().map(|b| b.as_bool()).unwrap_or(false);

            let is_explorer = info.app_name.eq_ignore_ascii_case("Windows Verkenner")
                || info.app_name.eq_ignore_ascii_case("File Explorer")
                || info.app_name.eq_ignore_ascii_case("Explorer");
            let hit_generic_cell = is_generic_column_cell_name(&best_name);
            let hit_container = matches!(best_ctrl_id.0, 50030 | 50032 | 50033);
            if hit_container {
                best_name.clear();
            }

            // In Windows Explorer Details/Tiles view, clicking ANY column cell ("Name", "Date modified",
            // "12/3/2026", "4,529 KB", "File folder") or file icon inside a row must resolve to the
            // enclosing ListItem / DataItem / TreeItem holding the real file or folder name!
            let check_explorer_row = is_explorer
                && !matches!(best_ctrl_id.0, 50007 | 50024 | 50029 | 50000 | 50011 | 50019);

            // Walk up control view ancestors when clicking an unnamed child (e.g. SVG/image inside a Button),
            // a generic column cell, or any inner cell of an Explorer file/folder row!
            if best_name.is_empty()
                || !is_interactive_control(best_ctrl_id.0)
                || hit_generic_cell
                || check_explorer_row
            {
                if hit_generic_cell && !is_password {
                    if let Some(val) = read_value_pattern(&elem) {
                        let v_trim = val.trim();
                        if !v_trim.is_empty() && !is_generic_column_cell_name(v_trim) {
                            best_name = v_trim.to_string();
                        }
                    }
                }
                if let Ok(walker) = uia.ControlViewWalker() {
                    let mut cur = elem.clone();
                    for _ in 0..6 {
                        let Ok(parent) = walker.GetParentElement(&cur) else {
                            break;
                        };
                        let p_ctrl = parent
                            .CurrentControlType()
                            .unwrap_or(UIA_CONTROLTYPE_ID(0));
                        let mut p_name = read_name(&parent);
                        if p_name.is_empty() {
                            p_name = parent
                                .CurrentHelpText()
                                .map(|b| b.to_string())
                                .unwrap_or_default();
                        }
                        let p_pw = parent
                            .CurrentIsPassword()
                            .map(|b| b.as_bool())
                            .unwrap_or(false);
                        if p_pw {
                            is_password = true;
                        }

                        // Stop climbing if we hit Window top-level container or Browser Document root
                        if matches!(p_ctrl.0, 50032 | 50030) {
                            break;
                        }

                        // Always promote Explorer row cells (Name / Date / Type / Size / Icon) to the
                        // enclosing ListItem / DataItem / TreeItem carrying the actual file or folder name!
                        if (hit_generic_cell || check_explorer_row)
                            && matches!(p_ctrl.0, 50007 | 50024 | 50029)
                        {
                            if !p_name.is_empty() && !is_generic_column_cell_name(&p_name) {
                                best_elem = parent.clone();
                                best_ctrl_id = p_ctrl;
                                best_name = p_name;
                                break;
                            }
                        }

                        // If we were ONLY probing for an Explorer row ancestor on an actual Edit/ComboBox
                        // (e.g. Explorer Search box or Address bar), stop once we exit out of item level.
                        if check_explorer_row
                            && !hit_generic_cell
                            && !best_name.is_empty()
                            && is_interactive_control(best_ctrl_id.0)
                        {
                            cur = parent;
                            continue;
                        }

                        let p_interactive = is_interactive_control(p_ctrl.0);
                        if !hit_generic_cell
                            && p_interactive
                            && (!p_name.is_empty() || best_name.is_empty())
                        {
                            best_elem = parent.clone();
                            best_ctrl_id = p_ctrl;
                            if !p_name.is_empty() {
                                best_name = p_name;
                                break;
                            }
                        } else if best_name.is_empty()
                            && !p_name.is_empty()
                            && !matches!(p_ctrl.0, 50033 | 50030 | 50032)
                        {
                            best_elem = parent.clone();
                            best_ctrl_id = p_ctrl;
                            best_name = p_name;
                        }

                        cur = parent;
                    }
                }
            }

            // Never emit raw page/window containers as button names (let fast local OCR label links/icons!)
            if matches!(best_ctrl_id.0, 50030 | 50032 | 50033) {
                best_name.clear();
            }

            info.name = sanitize_uia_name(&best_name);
            info.control_type = control_type_name(best_ctrl_id.0).to_string();
            info.is_password = is_password
                || (is_password_input_control(best_ctrl_id.0)
                    && looks_like_password_field(&info.name));

            if info.app_name.is_empty() {
                if let Ok(pid) = best_elem.CurrentProcessId() {
                    info.app_name = friendly_process_name(pid as u32);
                }
            }

            if let Ok(rect) = best_elem.CurrentBoundingRectangle() {
                let bw = rect.right - rect.left;
                let bh = rect.bottom - rect.top;
                if is_reasonable_element_rect(best_ctrl_id.0, bw, bh, monitor) {
                    info.element_rect = NormRect::from_pixels(
                        rect.left - monitor.left,
                        rect.top - monitor.top,
                        bw,
                        bh,
                        monitor.width as u32,
                        monitor.height as u32,
                    );
                }
            }
        }

        info
    }

    /// Inspects the currently keyboard-focused UI element (used when user starts typing).
    /// Prefers tight input controls (Edit / ComboBox), rejects gigantic window/panel containers,
    /// populates foreground window info, and falls back to Win32 caret tracking (`GetGUIThreadInfo`).
    pub fn inspect_focused(&self, monitor: MonitorRect) -> UiElementInfo {
        use windows::Win32::UI::Accessibility::{IUIAutomationElement, UIA_CONTROLTYPE_ID};

        let (win_app, win_title, win_rect) = foreground_window_info(monitor);
        let mut info = UiElementInfo {
            app_name: win_app,
            window_title: win_title,
            window_rect: win_rect,
            ..Default::default()
        };

        let Some(ref uia) = self.automation else {
            info.element_rect = focused_caret_rect(monitor);
            return info;
        };

        unsafe {
            if let Ok(elem) = uia.GetFocusedElement() {
                let mut best_elem: IUIAutomationElement = elem.clone();
                let mut best_name = read_name(&elem);
                let mut best_ctrl = elem
                    .CurrentControlType()
                    .unwrap_or(UIA_CONTROLTYPE_ID(0));
                let mut is_pw = elem.CurrentIsPassword().map(|b| b.as_bool()).unwrap_or(false);

                // If focus landed on an inner Text/Custom node inside an Edit/ComboBox, climb up to the actual input!
                if !matches!(best_ctrl.0, 50003 | 50004) {
                    if let Ok(walker) = uia.ControlViewWalker() {
                        let mut cur = elem.clone();
                        for _ in 0..4 {
                            let Ok(parent) = walker.GetParentElement(&cur) else {
                                break;
                            };
                            let p_ctrl = parent
                                .CurrentControlType()
                                .unwrap_or(UIA_CONTROLTYPE_ID(0));
                            if p_ctrl.0 == 50032 {
                                break; // Window root
                            }
                            if parent.CurrentIsPassword().map(|b| b.as_bool()).unwrap_or(false) {
                                is_pw = true;
                            }
                            if matches!(p_ctrl.0, 50003 | 50004) {
                                let p_name = read_name(&parent);
                                best_elem = parent;
                                best_ctrl = p_ctrl;
                                if !p_name.is_empty() {
                                    best_name = p_name;
                                }
                                break;
                            }
                            cur = parent;
                        }
                    }
                }

                if matches!(best_ctrl.0, 50030 | 50032 | 50033) {
                    best_name.clear();
                }
                info.name = sanitize_uia_name(&best_name);
                info.control_type = control_type_name(best_ctrl.0).to_string();
                info.is_password = is_pw
                    || (is_password_input_control(best_ctrl.0)
                        && looks_like_password_field(&info.name));

                if info.app_name.is_empty() {
                    if let Ok(pid) = best_elem.CurrentProcessId() {
                        info.app_name = friendly_process_name(pid as u32);
                    }
                }

                if let Ok(rect) = best_elem.CurrentBoundingRectangle() {
                    let bw = rect.right - rect.left;
                    let bh = rect.bottom - rect.top;
                    if is_reasonable_input_rect(best_ctrl.0, bw, bh, monitor) {
                        info.element_rect = NormRect::from_pixels(
                            rect.left - monitor.left,
                            rect.top - monitor.top,
                            bw,
                            bh,
                            monitor.width as u32,
                            monitor.height as u32,
                        );
                    } else if matches!(best_ctrl.0, 50003 | 50004) && bw > 20 && bh > 220 {
                        // Browser omnibox / combobox sometimes reports input + full open dropdown height combined:
                        // clamp cleanly to the top single-line input strip (~44px)!
                        let strip_h = 44.min(bh);
                        if bw < (monitor.width as f32 * 0.96) as i32 {
                            info.element_rect = NormRect::from_pixels(
                                rect.left - monitor.left,
                                rect.top - monitor.top,
                                bw,
                                strip_h,
                                monitor.width as u32,
                                monitor.height as u32,
                            );
                        }
                    }
                }
            }
        }

        // If UIA returned a giant container or no bounding rect, locate the blinking Win32 text caret!
        if info.element_rect.is_none() {
            info.element_rect = focused_caret_rect(monitor);
        }

        info
    }

    /// Safely reads the current single-line value of the focused Edit/ComboBox via UIA `ValuePattern`
    /// so autocomplete, dead-key accents, and mid-string edits match what is actually in the field.
    /// Strictly returns `None` for any password/secret control!
    pub fn read_focused_value_if_safe(&self) -> Option<String> {
        use windows::Win32::UI::Accessibility::UIA_CONTROLTYPE_ID;

        let uia = self.automation.as_ref()?;
        unsafe {
            let elem = uia.GetFocusedElement().ok()?;
            if elem.CurrentIsPassword().map(|b| b.as_bool()).unwrap_or(false) {
                return None;
            }
            let mut target = elem.clone();
            let mut ctrl = elem.CurrentControlType().unwrap_or(UIA_CONTROLTYPE_ID(0));
            let mut name = read_name(&elem);
            if looks_like_password_field(&name) {
                return None;
            }

            if !matches!(ctrl.0, 50003 | 50004) {
                if let Ok(walker) = uia.ControlViewWalker() {
                    let mut cur = elem;
                    for _ in 0..3 {
                        let Ok(parent) = walker.GetParentElement(&cur) else {
                            break;
                        };
                        if parent.CurrentIsPassword().map(|b| b.as_bool()).unwrap_or(false) {
                            return None;
                        }
                        let p_name = read_name(&parent);
                        if looks_like_password_field(&p_name) {
                            return None;
                        }
                        let p_ctrl = parent.CurrentControlType().unwrap_or(UIA_CONTROLTYPE_ID(0));
                        if p_ctrl.0 == 50032 {
                            break;
                        }
                        if matches!(p_ctrl.0, 50003 | 50004) {
                            target = parent;
                            ctrl = p_ctrl;
                            name = p_name;
                            break;
                        }
                        cur = parent;
                    }
                }
            }

            if !matches!(ctrl.0, 50003 | 50004) || looks_like_password_field(&name) {
                return None;
            }
            let raw = read_value_pattern(&target)?;
            if raw.contains('\n') || raw.contains('\r') {
                return None;
            }
            let trimmed = raw.trim();
            if trimmed.is_empty() || trimmed.chars().count() > 140 {
                return None;
            }
            Some(trimmed.to_string())
        }
    }

    /// Scans Edit controls inside `hwnd` (bounded to at most 32 inputs for speed) to locate any
    /// password/secret input field currently visible on screen — INCLUDING password fields whose
    /// "Show password" checkbox was toggled on (turning `IsPassword` false while keeping their
    /// accessible label such as "Enter your password" / "Wachtwoord")!
    pub fn find_password_rects_in_window(
        &self,
        hwnd: usize,
        monitor: MonitorRect,
    ) -> Vec<NormRect> {
        use windows::core::VARIANT;
        use windows::Win32::Foundation::HWND;
        use windows::Win32::UI::Accessibility::{
            TreeScope_Descendants, UIA_ControlTypePropertyId, UIA_EditControlTypeId,
        };

        let mut rects = Vec::new();
        if hwnd == 0 || monitor.width <= 0 || monitor.height <= 0 {
            return rects;
        }
        let Some(ref uia) = self.automation else {
            return rects;
        };

        unsafe {
            let Ok(root) = uia.ElementFromHandle(HWND(hwnd as *mut core::ffi::c_void)) else {
                return rects;
            };
            let Ok(cond) =
                uia.CreatePropertyCondition(UIA_ControlTypePropertyId, &VARIANT::from(UIA_EditControlTypeId.0))
            else {
                return rects;
            };
            let Ok(arr) = root.FindAll(TreeScope_Descendants, &cond) else {
                return rects;
            };
            let count = arr.Length().unwrap_or(0).clamp(0, 32);
            for i in 0..count {
                let Ok(elem) = arr.GetElement(i) else {
                    continue;
                };
                if elem.CurrentIsOffscreen().map(|b| b.as_bool()).unwrap_or(false) {
                    continue;
                }
                let is_pw_flag = elem.CurrentIsPassword().map(|b| b.as_bool()).unwrap_or(false);
                let is_pw_label = if is_pw_flag {
                    true
                } else {
                    let name = read_name(&elem);
                    if looks_like_password_field(&name) {
                        true
                    } else {
                        let help = elem
                            .CurrentHelpText()
                            .map(|b| b.to_string())
                            .unwrap_or_default();
                        looks_like_password_field(&help)
                    }
                };
                if !is_pw_label {
                    continue;
                }
                if let Ok(r) = elem.CurrentBoundingRectangle() {
                    let bw = r.right - r.left;
                    let bh = r.bottom - r.top;
                    if !is_reasonable_input_rect(50004, bw, bh, monitor) {
                        continue;
                    }
                    // Ensure element actually sits inside the captured monitor
                    if r.right <= monitor.left
                        || r.left >= monitor.left + monitor.width
                        || r.bottom <= monitor.top
                        || r.top >= monitor.top + monitor.height
                    {
                        continue;
                    }
                    if let Some(nr) = NormRect::from_pixels(
                        r.left - monitor.left,
                        r.top - monitor.top,
                        bw,
                        bh,
                        monitor.width as u32,
                        monitor.height as u32,
                    ) {
                        rects.push(nr);
                    }
                }
            }
        }
        rects
    }
}

/// Rejects full-window / full-page container bounding boxes so highlights target real UI controls.
fn is_reasonable_element_rect(ctrl_id: i32, bw: i32, bh: i32, monitor: MonitorRect) -> bool {
    if bw <= 4 || bh <= 4 {
        return false;
    }
    // Never highlight a raw top-level Window or Pane container
    if matches!(ctrl_id, 50032 | 50033) {
        return false;
    }
    let mw = monitor.width.max(1) as f64;
    let mh = monitor.height.max(1) as f64;
    let w_frac = bw as f64 / mw;
    let h_frac = bh as f64 / mh;
    let area_frac = w_frac * h_frac;
    if area_frac > 0.25 {
        return false;
    }
    if w_frac > 0.82 && h_frac > 0.28 {
        return false;
    }
    // Document / Group / Custom boxes taller than ~260px are usually page containers, not controls
    if matches!(ctrl_id, 50030 | 50026 | 50025) && bh > 260 && h_frac > 0.22 {
        return false;
    }
    true
}

/// Even stricter bounding box check for keyboard-focused text input fields (prevents Edge/Chrome
/// omnibox popups or webpage containers from taking over the highlight box).
fn is_reasonable_input_rect(ctrl_id: i32, bw: i32, bh: i32, monitor: MonitorRect) -> bool {
    if !is_reasonable_element_rect(ctrl_id, bw, bh, monitor) {
        return false;
    }
    let mh = monitor.height.max(1) as f64;
    let h_frac = bh as f64 / mh;
    // Allow normal single-line inputs & multiline textareas, reject giant >35% screen height containers
    if h_frac > 0.35 {
        return false;
    }
    // For Edit/ComboBox, if taller than 220px it's likely an expanded autocomplete popup
    if matches!(ctrl_id, 50003 | 50004) && bh > 220 {
        return false;
    }
    true
}

#[cfg(windows)]
impl Drop for UiaInspector {
    fn drop(&mut self) {
        self.automation = None;
        if self.com_initialized {
            unsafe {
                windows::Win32::System::Com::CoUninitialize();
            }
        }
    }
}

#[cfg(windows)]
unsafe fn read_name(elem: &windows::Win32::UI::Accessibility::IUIAutomationElement) -> String {
    elem.CurrentName()
        .map(|bstr| bstr.to_string())
        .unwrap_or_default()
}

#[cfg(windows)]
unsafe fn read_value_pattern(
    elem: &windows::Win32::UI::Accessibility::IUIAutomationElement,
) -> Option<String> {
    use windows::Win32::UI::Accessibility::{IUIAutomationValuePattern, UIA_ValuePatternId};
    let pat: IUIAutomationValuePattern = elem.GetCurrentPatternAs(UIA_ValuePatternId).ok()?;
    let val = pat.CurrentValue().ok()?.to_string();
    if val.trim().is_empty() {
        None
    } else {
        Some(val)
    }
}

fn is_generic_column_cell_name(name: &str) -> bool {
    matches!(
        name.trim().to_ascii_lowercase().as_str(),
        "name"
            | "naam"
            | "date modified"
            | "gewijzigd op"
            | "date created"
            | "gemaakt op"
            | "type"
            | "item type"
            | "type item"
            | "size"
            | "grootte"
            | "status"
            | "authors"
            | "auteurs"
            | "tags"
    )
}

pub(crate) fn sanitize_uia_name(raw: &str) -> String {
    // Strip Private Use Area icon-font glyphs (FontAwesome / Segoe Fluent Icons / web button arrows)
    // and normalize whitespace cleanly before removing noisy status suffixes.
    let filtered: String = raw
        .chars()
        .map(|c| {
            if ('\u{E000}'..='\u{F8FF}').contains(&c) || matches!(c, '\r' | '\n' | '\u{00A0}') {
                ' '
            } else {
                c
            }
        })
        .collect();
    let mut cleaned = filtered.split_whitespace().collect::<Vec<_>>().join(" ");

    // Strip Chromium/Edge/Brave & Windows 11 Taskbar/Explorer noisy status suffixes (case-insensitive)
    let low = cleaned.to_lowercase();
    for marker in [
        " - geheugengebruik",
        " - memory usage",
        " - audio wordt afgespeeld",
        " - audio playing",
        " - gedempt",
        " - muted",
        " - vastgemaakt",
        " - pinned",
        " - angeheftet",
        " - épinglé",
        " - anclado",
        ", vastgemaakt",
        ", pinned",
        ", angeheftet",
        ", épinglé",
        ", anclado",
        " (pinned)",
        " (vastgemaakt)",
        " (angeheftet)",
        " (épinglé)",
        " (anclado)",
    ] {
        if let Some(idx) = low.find(marker) {
            if idx < cleaned.len() && cleaned.is_char_boundary(idx) {
                cleaned.truncate(idx);
                break;
            }
        }
    }

    // Generically strip Windows Taskbar window-count suffixes (" - 1 running window",
    // " - 4 running windows", " - 3 actieve vensters", " - 2 aktive Fenster", etc.)
    if let Some(dash_idx) = cleaned.rfind(" - ") {
        let tail = cleaned[dash_idx + 3..].trim().to_lowercase();
        let starts_digit = tail.chars().next().is_some_and(|c| c.is_ascii_digit());
        let is_win_count = starts_digit
            && (tail.contains("running window")
                || tail.contains("actief venster")
                || tail.contains("actieve venster")
                || tail.contains("geopend venster")
                || tail.contains("geopende venster")
                || tail.contains("aktive fenster")
                || tail.contains("aktives fenster")
                || tail.contains("fenêtre")
                || tail.contains("ventana"));
        if is_win_count {
            cleaned.truncate(dash_idx);
        }
    }

    let mut trimmed = cleaned
        .trim()
        .trim_end_matches([
            '-', '–', '—', ',', '→', '➜', '➔', '⟶', '›', '»', '▸', '▶', '▾', '▼', '↗', '↘', '←',
        ])
        .trim()
        .to_string();
    // Strip bare trailing Windows 11 taskbar " pinned" / " vastgemaakt" suffix (e.g. "Microsoft Edge pinned")
    for trail in [" pinned", " Pinned", " vastgemaakt", " Vastgemaakt"] {
        if let Some(base) = trimmed.strip_suffix(trail) {
            let b = base
                .trim()
                .trim_end_matches([
                    '-', '–', '—', ',', '→', '➜', '➔', '⟶', '›', '»', '▸', '▶', '▾', '▼', '↗', '↘',
                    '←',
                ])
                .trim();
            if !b.is_empty() {
                trimmed = b.to_string();
                break;
            }
        }
    }
    let cleaned = trimmed.trim().to_string();

    // Cap overly verbose web ARIA labels cleanly
    let chars: Vec<char> = cleaned.chars().collect();
    if chars.len() > 64 {
        chars[..64].iter().collect()
    } else {
        cleaned
    }
}

fn is_password_input_control(ctrl_id: i32) -> bool {
    matches!(
        ctrl_id,
        0      // Unknown
        | 50003 // ComboBox
        | 50004 // Edit
        | 50020 // Text (inner text node inside custom web input)
        | 50025 // Custom
        | 50026 // Group
    )
}

/// Returns true for Show/Hide password visibility toggle checkboxes & buttons.
pub(crate) fn looks_like_show_password_toggle(name: &str) -> bool {
    crate::local_ocr::looks_like_show_password_toggle(name)
}

pub(crate) fn looks_like_password_field(name: &str) -> bool {
    if crate::local_ocr::looks_like_password_action_or_toggle(name) {
        return false;
    }
    let l = name.to_lowercase();
    const PATTERNS: &[&str] = &[
        "wachtwoord",
        "wachtzin",
        "password",
        "passphrase",
        "passwort",
        "kennwort",
        "mot de passe",
        "contraseña",
        "contrasena",
        "clave",
        "hasło",
        "haslo",
        "şifre",
        "sifre",
        "пароль",
        "비밀번호",
        "パスワード",
        "密码",
        "pincode",
        "pin-code",
        "pin code",
        "passcode",
        "verificatiecode",
        "verification code",
        "beveiligingscode",
        "security code",
        "toegangscode",
        "secret",
        "otp",
        "2fa",
        "mfa",
        "cvv",
        "cvc",
        "api key",
        "api-key",
        "apikey",
        "access token",
        "bearer",
    ];
    PATTERNS.iter().any(|p| l.contains(p))
}

fn is_interactive_control(id: i32) -> bool {
    matches!(
        id,
        50000 // Button
        | 50002 // CheckBox
        | 50003 // ComboBox
        | 50004 // Edit
        | 50005 // Hyperlink
        | 50007 // ListItem
        | 50011 // MenuItem
        | 50013 // RadioButton
        | 50019 // TabItem
        | 50024 // TreeItem
        | 50029 // DataItem
        | 50031 // SplitButton
    )
}

fn control_type_name(id: i32) -> &'static str {
    match id {
        50000 => "Button",
        50001 => "Calendar",
        50002 => "CheckBox",
        50003 => "ComboBox",
        50004 => "Edit",
        50005 => "Hyperlink",
        50006 => "Image",
        50007 => "ListItem",
        50008 => "List",
        50009 => "Menu",
        50010 => "MenuBar",
        50011 => "MenuItem",
        50012 => "ProgressBar",
        50013 => "RadioButton",
        50014 => "ScrollBar",
        50015 => "Slider",
        50016 => "Spinner",
        50017 => "StatusBar",
        50018 => "Tab",
        50019 => "TabItem",
        50020 => "Text",
        50021 => "ToolBar",
        50022 => "ToolTip",
        50023 => "Tree",
        50024 => "TreeItem",
        50025 => "Custom",
        50026 => "Group",
        50027 => "Thumb",
        50028 => "DataGrid",
        50029 => "DataItem",
        50030 => "Document",
        50031 => "SplitButton",
        50032 => "Window",
        50033 => "Pane",
        50034 => "Header",
        50035 => "HeaderItem",
        50036 => "Table",
        50037 => "TitleBar",
        _ => "",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uia_rect_filters_reject_giant_windows_and_omnibox_dropdowns() {
        let mon = MonitorRect {
            left: 0,
            top: 0,
            width: 1920,
            height: 1080,
        };
        // Normal Edge address bar (Edit 50004): 920x36 -> ACCEPTED
        assert!(is_reasonable_input_rect(50004, 920, 36, mon));
        // Normal Google search bar (Edit 50004): 580x48 -> ACCEPTED
        assert!(is_reasonable_input_rect(50004, 580, 48, mon));
        // Normal textarea (Edit 50004): 500x140 -> ACCEPTED
        assert!(is_reasonable_input_rect(50004, 500, 140, mon));
        // Giant Edge window Pane (50033): 1300x800 -> REJECTED
        assert!(!is_reasonable_element_rect(50033, 1300, 800, mon));
        assert!(!is_reasonable_input_rect(50033, 1300, 800, mon));
        // Giant browser Document (50030): 1280x740 -> REJECTED
        assert!(!is_reasonable_element_rect(50030, 1280, 740, mon));
        // Expanded omnibox + autocomplete dropdown (Edit 50004): 780x420 -> REJECTED (triggers top-strip clamp)
        assert!(!is_reasonable_input_rect(50004, 780, 420, mon));
    }

    #[test]
    fn sanitize_uia_name_strips_pinned_taskbar_and_browser_noise() {
        assert_eq!(sanitize_uia_name("Microsoft Edge pinned"), "Microsoft Edge");
        assert_eq!(sanitize_uia_name("Documents (pinned)"), "Documents");
        assert_eq!(sanitize_uia_name("Documenten (vastgemaakt)"), "Documenten");
        assert_eq!(
            sanitize_uia_name("Microsoft Edge - 2 running windows"),
            "Microsoft Edge"
        );
        assert_eq!(
            sanitize_uia_name("Microsoft Edge - 4 running windows"),
            "Microsoft Edge"
        );
        assert_eq!(
            sanitize_uia_name("Microsoft Edge - 3 actieve vensters"),
            "Microsoft Edge"
        );
        assert_eq!(
            sanitize_uia_name("Microsoft Edge - Vastgemaakt"),
            "Microsoft Edge"
        );
        assert_eq!(
            sanitize_uia_name("Google Chrome, pinned"),
            "Google Chrome"
        );
        assert_eq!(
            sanitize_uia_name("GitHub - Memory usage"),
            "GitHub"
        );
        // Strip trailing icon-font PUA glyphs & decorative button arrows (fixes "'Bekijk de planning per dorp '")
        assert_eq!(
            sanitize_uia_name("Bekijk de planning per dorp →"),
            "Bekijk de planning per dorp"
        );
        assert_eq!(
            sanitize_uia_name("Bekijk de planning per dorp \u{E900}"),
            "Bekijk de planning per dorp"
        );
        assert_eq!(
            sanitize_uia_name("Volgende ›"),
            "Volgende"
        );
    }
}
