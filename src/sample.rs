use crate::model::{BrandingConfig, CropMode, NormRect, Project, Step, StepKind, UiElementInfo};
use crate::render::{draw_filled_rect, draw_rect_outline, draw_text_rgba, FontSet};
use chrono::Local;
use image::{Rgba, RgbaImage};
use std::fs;
use std::path::Path;
use uuid::Uuid;

/// Creates a realistic Dutch demo guide with clean rendered app screenshots
/// so the user can test editing and all exports (PDF, PPTX, MP4, HTML) right away.
pub fn create_demo_project(project_dir: &Path, branding: BrandingConfig) -> Result<Project, String> {
    let shots_dir = project_dir.join("screenshots");
    fs::create_dir_all(&shots_dir).map_err(|e| e.to_string())?;

    let mut project = Project::new("Nieuwe factuur aanmaken & versturen", branding);
    project.subtitle = "Korte werkinstructie voor FactuurPortaal".to_string();
    project.introduction =
        "In deze handleiding zie je stap voor stap hoe je een nieuwe verkoopfactuur aanmaakt, de klantgegevens invult en deze direct als PDF naar de klant verstuurt.".to_string();

    let fonts = FontSet::global();
    let w = 1280u32;
    let h = 720u32;

    // Step 1: Click "+ Nieuwe factuur"
    let img1 = draw_mock_app(&fonts, w, h, 1);
    let f1 = "screenshots/demo_step_01.png".to_string();
    img1.save(project_dir.join(&f1))
        .map_err(|e| format!("Kon demo screenshot 1 niet opslaan: {e}"))?;
    let btn1 = NormRect::from_pixels(980, 92, 230, 46, w, h);
    let mut s1 = Step {
        id: Uuid::new_v4().to_string(),
        kind: StepKind::LeftClick,
        title: "Klik op '+ Nieuwe factuur'".to_string(),
        description: "Open FactuurPortaal en klik rechtsboven op de blauwe knop '+ Nieuwe factuur' om een nieuwe conceptfactuur te starten.".to_string(),
        tip: "Je kunt ook vanaf het dashboard direct op Ctrl+N drukken.".to_string(),
        timestamp: Local::now(),
        screenshot_file: Some(f1),
        image_width: w,
        image_height: h,
        click_pos: btn1.map(|r| r.center()),
        drag_to_pos: None,
        ui_info: UiElementInfo {
            name: "+ Nieuwe factuur".to_string(),
            control_type: "Button".to_string(),
            app_name: "FactuurPortaal".to_string(),
            window_title: "FactuurPortaal - Overzicht".to_string(),
            is_password: false,
            element_rect: btn1,
            window_rect: Some(NormRect::new(0.0, 0.0, 1.0, 1.0)),
        },
        typed_text: None,
        clipboard_text: None,
        mask_typed_text: false,
        crop_mode: CropMode::SmartZoom,
        zoom_level: 1.45,
        show_click_indicator: false,
        show_field_highlight: Some(true),
        highlight_rects: btn1.into_iter().collect(),
        blur_rects: vec![],
        duration_secs: 4.0,
        flagged_misclick: false,
        check_note: String::new(),
    };
    // Demo privacy blur over sensitive IBAN in sidebar
    if let Some(iban_blur) = NormRect::from_pixels(310, 425, 240, 28, w, h) {
        s1.blur_rects.push(iban_blur);
    }

    // Step 2: Type customer name
    let img2 = draw_mock_app(&fonts, w, h, 2);
    let f2 = "screenshots/demo_step_02.png".to_string();
    img2.save(project_dir.join(&f2))
        .map_err(|e| format!("Kon demo screenshot 2 niet opslaan: {e}"))?;
    let field2 = NormRect::from_pixels(330, 215, 420, 44, w, h);
    let s2 = Step {
        id: Uuid::new_v4().to_string(),
        kind: StepKind::TypeText,
        title: "Vul het veld 'Klantnaam' in".to_string(),
        description: "Klik in het invoerveld 'Klantnaam' en typ de bedrijfsnaam van de klant, bijvoorbeeld 'Bakkerij De Korenaar B.V.'.".to_string(),
        tip: "Bestaande klanten verschijnen automatisch zodra je de eerste drie letters typt.".to_string(),
        timestamp: Local::now(),
        screenshot_file: Some(f2),
        image_width: w,
        image_height: h,
        click_pos: field2.map(|r| r.center()),
        drag_to_pos: None,
        ui_info: UiElementInfo {
            name: "Klantnaam".to_string(),
            control_type: "Edit".to_string(),
            app_name: "FactuurPortaal".to_string(),
            window_title: "FactuurPortaal - Nieuwe factuur".to_string(),
            is_password: false,
            element_rect: field2,
            window_rect: Some(NormRect::new(0.0, 0.0, 1.0, 1.0)),
        },
        typed_text: Some("Bakkerij De Korenaar B.V.".to_string()),
        clipboard_text: None,
        mask_typed_text: false,
        crop_mode: CropMode::SmartZoom,
        zoom_level: 1.5,
        show_click_indicator: false,
        show_field_highlight: Some(true),
        highlight_rects: field2.into_iter().collect(),
        blur_rects: vec![],
        duration_secs: 4.5,
        flagged_misclick: false,
        check_note: String::new(),
    };

    // Step 3: Check "BTW 21% automatisch berekenen"
    let img3 = draw_mock_app(&fonts, w, h, 3);
    let f3 = "screenshots/demo_step_03.png".to_string();
    img3.save(project_dir.join(&f3))
        .map_err(|e| format!("Kon demo screenshot 3 niet opslaan: {e}"))?;
    let chk3 = NormRect::from_pixels(330, 392, 310, 34, w, h);
    let s3 = Step {
        id: Uuid::new_v4().to_string(),
        kind: StepKind::LeftClick,
        title: "Vink 'BTW 21% berekenen' aan".to_string(),
        description: "Controleer het bedrag en zet het selectievakje 'BTW 21% automatisch berekenen' aan zodat het totaalbedrag direct klopt.".to_string(),
        tip: "Voor buitenlandse B2B-klanten laat je dit vinkje uit (BTW verlegd).".to_string(),
        timestamp: Local::now(),
        screenshot_file: Some(f3),
        image_width: w,
        image_height: h,
        click_pos: NormRect::from_pixels(336, 397, 24, 24, w, h).map(|r| r.center()),
        drag_to_pos: None,
        ui_info: UiElementInfo {
            name: "BTW 21% automatisch berekenen".to_string(),
            control_type: "CheckBox".to_string(),
            app_name: "FactuurPortaal".to_string(),
            window_title: "FactuurPortaal - Nieuwe factuur".to_string(),
            is_password: false,
            element_rect: chk3,
            window_rect: Some(NormRect::new(0.0, 0.0, 1.0, 1.0)),
        },
        typed_text: None,
        clipboard_text: None,
        mask_typed_text: false,
        crop_mode: CropMode::SmartZoom,
        zoom_level: 1.55,
        show_click_indicator: true,
        show_field_highlight: Some(false),
        highlight_rects: vec![],
        blur_rects: vec![],
        duration_secs: 4.0,
        flagged_misclick: false,
        check_note: String::new(),
    };

    // Step 4: Click "Verstuur factuur"
    let img4 = draw_mock_app(&fonts, w, h, 4);
    let f4 = "screenshots/demo_step_04.png".to_string();
    img4.save(project_dir.join(&f4))
        .map_err(|e| format!("Kon demo screenshot 4 niet opslaan: {e}"))?;
    let btn4 = NormRect::from_pixels(940, 588, 260, 50, w, h);
    let s4 = Step {
        id: Uuid::new_v4().to_string(),
        kind: StepKind::LeftClick,
        title: "Klik op 'Definitief versturen'".to_string(),
        description: "Klik rechtsonder op de groene knop 'Definitief versturen'. De factuur wordt automatisch als PDF gemaild en opgeslagen in het archief.".to_string(),
        tip: "Na verzending krijgt de factuur direct een definitief factuurnummer.".to_string(),
        timestamp: Local::now(),
        screenshot_file: Some(f4),
        image_width: w,
        image_height: h,
        click_pos: btn4.map(|r| r.center()),
        drag_to_pos: None,
        ui_info: UiElementInfo {
            name: "Definitief versturen".to_string(),
            control_type: "Button".to_string(),
            app_name: "FactuurPortaal".to_string(),
            window_title: "FactuurPortaal - Nieuwe factuur".to_string(),
            is_password: false,
            element_rect: btn4,
            window_rect: Some(NormRect::new(0.0, 0.0, 1.0, 1.0)),
        },
        typed_text: None,
        clipboard_text: None,
        mask_typed_text: false,
        crop_mode: CropMode::FullScreen,
        zoom_level: 1.0,
        show_click_indicator: false,
        show_field_highlight: Some(true),
        highlight_rects: btn4.into_iter().collect(),
        blur_rects: vec![],
        duration_secs: 4.5,
        flagged_misclick: false,
        check_note: String::new(),
    };

    project.steps = vec![s1, s2, s3, s4];
    project.save_to_dir(project_dir)?;
    Ok(project)
}

fn draw_mock_app(fonts: &FontSet, w: u32, h: u32, stage: u8) -> RgbaImage {
    let mut img = RgbaImage::from_pixel(w, h, Rgba([244, 246, 251, 255]));

    // Top app bar
    draw_filled_rect(&mut img, 0, 0, w as i32, 60, Rgba([15, 23, 42, 255]));
    draw_text_rgba(
        &mut img,
        fonts,
        true,
        22.0,
        24,
        18,
        "FactuurPortaal",
        Rgba([255, 255, 255, 255]),
    );
    draw_text_rgba(
        &mut img,
        fonts,
        false,
        15.0,
        1040,
        21,
        "Admin • Boekjaar 2026",
        Rgba([148, 163, 184, 255]),
    );

    // Left navigation sidebar
    draw_filled_rect(&mut img, 0, 60, 250, (h - 60) as i32, Rgba([255, 255, 255, 255]));
    draw_filled_rect(&mut img, 249, 60, 1, (h - 60) as i32, Rgba([226, 232, 240, 255]));
    let nav_items = ["Dashboard", "Facturen", "Klanten", "Offertes", "Rapportages", "Instellingen"];
    for (i, item) in nav_items.iter().enumerate() {
        let y = 92 + (i as i32) * 52;
        if i == 1 {
            draw_filled_rect(&mut img, 16, y - 6, 218, 40, Rgba([239, 246, 255, 255]));
            draw_text_rgba(&mut img, fonts, true, 16.0, 34, y + 5, item, Rgba([37, 99, 235, 255]));
        } else {
            draw_text_rgba(&mut img, fonts, false, 16.0, 34, y + 5, item, Rgba([71, 85, 105, 255]));
        }
    }

    if stage == 1 {
        // Overview screen
        draw_text_rgba(&mut img, fonts, true, 28.0, 290, 96, "Facturenoverzicht", Rgba([15, 23, 42, 255]));
        draw_text_rgba(&mut img, fonts, false, 15.0, 290, 134, "Beheer openstaande en betaalde verkoopfacturen.", Rgba([100, 116, 139, 255]));

        // "+ Nieuwe factuur" button
        draw_filled_rect(&mut img, 980, 92, 230, 46, Rgba([37, 99, 235, 255]));
        draw_text_rgba(&mut img, fonts, true, 17.0, 1018, 105, "+ Nieuwe factuur", Rgba([255, 255, 255, 255]));

        // Table card
        draw_filled_rect(&mut img, 290, 180, 920, 470, Rgba([255, 255, 255, 255]));
        draw_rect_outline(&mut img, 290, 180, 920, 470, 1, Rgba([226, 232, 240, 255]));
        draw_filled_rect(&mut img, 290, 180, 920, 44, Rgba([248, 250, 252, 255]));
        draw_text_rgba(&mut img, fonts, true, 14.0, 315, 195, "FACTUURNR", Rgba([100, 116, 139, 255]));
        draw_text_rgba(&mut img, fonts, true, 14.0, 500, 195, "KLANT", Rgba([100, 116, 139, 255]));
        draw_text_rgba(&mut img, fonts, true, 14.0, 840, 195, "BEDRAG", Rgba([100, 116, 139, 255]));
        draw_text_rgba(&mut img, fonts, true, 14.0, 1030, 195, "STATUS", Rgba([100, 116, 139, 255]));

        let rows = [
            ("2026-0141", "Studio Noord B.V.", "€ 1.450,00", "Betaald", Rgba([22, 163, 74, 255])),
            ("2026-0142", "Jansen Installatie", "€ 890,00", "Verzonden", Rgba([37, 99, 235, 255])),
            ("2026-0143", "Vries Logistics", "€ 3.210,00", "Concept", Rgba([217, 119, 6, 255])),
        ];
        for (idx, (nr, klant, bedrag, status, scol)) in rows.iter().enumerate() {
            let y = 248 + (idx as i32) * 58;
            draw_text_rgba(&mut img, fonts, true, 15.0, 315, y, nr, Rgba([15, 23, 42, 255]));
            draw_text_rgba(&mut img, fonts, false, 15.0, 500, y, klant, Rgba([51, 65, 85, 255]));
            draw_text_rgba(&mut img, fonts, false, 15.0, 840, y, bedrag, Rgba([15, 23, 42, 255]));
            draw_text_rgba(&mut img, fonts, true, 14.0, 1030, y, status, *scol);
            draw_filled_rect(&mut img, 305, y + 36, 890, 1, Rgba([241, 245, 249, 255]));
        }

        // Sensitive bank account row (to showcase privacy blur!)
        draw_text_rgba(
            &mut img,
            fonts,
            false,
            14.0,
            315,
            430,
            "IBAN: NL91 ABNA 0417 1643 00",
            Rgba([71, 85, 105, 255]),
        );
    } else {
        // Create Invoice Form
        draw_text_rgba(&mut img, fonts, true, 28.0, 290, 92, "Nieuwe factuur aanmaken", Rgba([15, 23, 42, 255]));
        draw_filled_rect(&mut img, 290, 150, 920, 510, Rgba([255, 255, 255, 255]));
        draw_rect_outline(&mut img, 290, 150, 920, 510, 1, Rgba([226, 232, 240, 255]));

        // Customer input field
        draw_text_rgba(&mut img, fonts, true, 15.0, 330, 188, "Klantnaam *", Rgba([51, 65, 85, 255]));
        let field_border = if stage == 2 {
            Rgba([37, 99, 235, 255])
        } else {
            Rgba([203, 213, 225, 255])
        };
        draw_filled_rect(&mut img, 330, 215, 420, 44, Rgba([255, 255, 255, 255]));
        draw_rect_outline(&mut img, 330, 215, 420, 44, 2, field_border);
        let cust_text = if stage >= 2 {
            "Bakkerij De Korenaar B.V."
        } else {
            "Zoek of typ klantnaam..."
        };
        draw_text_rgba(&mut img, fonts, false, 16.0, 344, 228, cust_text, Rgba([15, 23, 42, 255]));

        // Description + amount fields
        draw_text_rgba(&mut img, fonts, true, 15.0, 330, 286, "Omschrijving", Rgba([51, 65, 85, 255]));
        draw_filled_rect(&mut img, 330, 312, 540, 42, Rgba([248, 250, 252, 255]));
        draw_rect_outline(&mut img, 330, 312, 540, 42, 1, Rgba([203, 213, 225, 255]));
        draw_text_rgba(&mut img, fonts, false, 15.0, 344, 324, "Maandelijks onderhoud & support - november", Rgba([30, 41, 59, 255]));

        draw_text_rgba(&mut img, fonts, true, 15.0, 900, 286, "Bedrag (excl. BTW)", Rgba([51, 65, 85, 255]));
        draw_filled_rect(&mut img, 900, 312, 260, 42, Rgba([248, 250, 252, 255]));
        draw_rect_outline(&mut img, 900, 312, 260, 42, 1, Rgba([203, 213, 225, 255]));
        draw_text_rgba(&mut img, fonts, true, 16.0, 916, 324, "€ 650,00", Rgba([15, 23, 42, 255]));

        // Checkbox (Stage 3 clicks the unchecked box; Stage 4 shows it checked with updated total!)
        let checked = stage >= 4;
        draw_filled_rect(
            &mut img,
            336,
            397,
            24,
            24,
            if checked {
                Rgba([37, 99, 235, 255])
            } else {
                Rgba([255, 255, 255, 255])
            },
        );
        draw_rect_outline(&mut img, 336, 397, 24, 24, 2, Rgba([37, 99, 235, 255]));
        if checked {
            draw_text_rgba(&mut img, fonts, true, 17.0, 342, 399, "V", Rgba([255, 255, 255, 255]));
        }
        draw_text_rgba(
            &mut img,
            fonts,
            false,
            16.0,
            372,
            400,
            "BTW 21% automatisch berekenen",
            Rgba([15, 23, 42, 255]),
        );

        // Totals box
        draw_filled_rect(&mut img, 840, 440, 320, 110, Rgba([248, 250, 252, 255]));
        draw_rect_outline(&mut img, 840, 440, 320, 110, 1, Rgba([226, 232, 240, 255]));
        draw_text_rgba(&mut img, fonts, false, 15.0, 860, 456, "Subtotaal:       € 650,00", Rgba([71, 85, 105, 255]));
        let btw_line = if checked { "BTW (21%):      € 136,50" } else { "BTW (0%):        € 0,00" };
        let tot_line = if checked { "Totaal:           € 786,50" } else { "Totaal:           € 650,00" };
        draw_text_rgba(&mut img, fonts, false, 15.0, 860, 484, btw_line, Rgba([71, 85, 105, 255]));
        draw_text_rgba(&mut img, fonts, true, 18.0, 860, 514, tot_line, Rgba([15, 23, 42, 255]));

        // Bottom buttons
        draw_filled_rect(&mut img, 760, 588, 160, 50, Rgba([241, 245, 249, 255]));
        draw_text_rgba(&mut img, fonts, true, 16.0, 795, 604, "Opslaan", Rgba([71, 85, 105, 255]));

        draw_filled_rect(&mut img, 940, 588, 260, 50, Rgba([5, 150, 105, 255]));
        draw_text_rgba(
            &mut img,
            fonts,
            true,
            17.0,
            986,
            604,
            "Definitief versturen",
            Rgba([255, 255, 255, 255]),
        );
    }

    img
}
