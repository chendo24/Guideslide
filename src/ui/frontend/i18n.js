/* ============================================================================
   GUIDESLIDE — 20-Language Internationalization (i18n)
   Auto-detects Windows display language via Rust Win32 API (`auto`), with full
   live switching across the 20 most popular languages (including RTL for Arabic).
   ============================================================================ */

(function () {
  const LANG_META = [
    { code: 'nl', native: 'Nederlands', rtl: false },
    { code: 'en', native: 'English', rtl: false },
    { code: 'de', native: 'Deutsch', rtl: false },
    { code: 'fr', native: 'Français', rtl: false },
    { code: 'es', native: 'Español', rtl: false },
    { code: 'pt', native: 'Português', rtl: false },
    { code: 'it', native: 'Italiano', rtl: false },
    { code: 'pl', native: 'Polski', rtl: false },
    { code: 'tr', native: 'Türkçe', rtl: false },
    { code: 'ru', native: 'Русский', rtl: false },
    { code: 'uk', native: 'Українська', rtl: false },
    { code: 'ar', native: 'العربية', rtl: true },
    { code: 'hi', native: 'हिन्दी', rtl: false },
    { code: 'zh', native: '简体中文', rtl: false },
    { code: 'ja', native: '日本語', rtl: false },
    { code: 'ko', native: '한국어', rtl: false },
    { code: 'id', native: 'Bahasa Indonesia', rtl: false },
    { code: 'vi', native: 'Tiếng Việt', rtl: false },
    { code: 'sv', native: 'Svenska', rtl: false },
    { code: 'da', native: 'Dansk', rtl: false },
  ];

  const DICT = {
    nl: {
      rec_label: 'Opname', rec_status: 'Opname', rec_paused: 'Pauze', rec_paused_hint: 'Opname gepauzeerd — klik op Hervat om verder te gaan',
      rec_stop: 'Stop', rec_stopping: 'Afronden…', rec_click_hint: "Klik op het scherm om dia's vast te leggen",
      rec_hint: "Klik op het scherm om dia's vast te leggen",
      drag_bar_title: 'Sleep om balk te verplaatsen', drag_bar_aria: 'Sleep opnamebalk',
      rec_manual_shot: 'Handmatige afbeelding maken', rec_pause_resume: 'Pauze / Hervat', rec_stop_title: 'Opname stoppen en opslaan',
      loading_guide: 'Handleiding laden…', loading_image: 'Afbeelding laden…',
      dia_one: 'dia', dia_many: "dia's", dia_badge: 'Dia',
      new_recording: 'Nieuwe opname', new_recording_tip: 'Start een compleet nieuwe handleiding',
      library: 'Bibliotheek', this_manual: 'Deze handleiding',
      add_note: '+ Notitie', add_note_tip: 'Notitie-dia toevoegen',
      cover_page: 'Voorblad', continue_recording: 'Verder opnemen',
      continue_recording_tip: "Extra dia's opnemen en toevoegen aan deze handleiding",
      settings: 'Instellingen', light: 'Licht', dark: 'Donker',
      theme_light: 'Lichte weergave', theme_dark: 'Donkere weergave',
      collapse_sidebar: 'Zijbalk inklappen', toggle_sidebar_tip: 'Zijbalk tonen / verbergen (Ctrl+\\)', toggle_sidebar_aria: 'Zijbalk tonen of verbergen',
      undo_tip: 'Ongedaan maken (Ctrl+Z)', undo_aria: 'Ongedaan maken',
      redo_tip: 'Opnieuw uitvoeren (Ctrl+Y)', redo_aria: 'Opnieuw uitvoeren',
      manual_title_aria: 'Titel van handleiding', slide_type_aria: 'Type dia', close: 'Sluiten',
      update_avail_short: 'Update beschikbaar', update_ready_tip: 'Er staat een nieuwe versie van GuideSlide klaar',
      saved: 'Opgeslagen', saving: 'Opslaan…', mode_slide: 'Dia', mode_document: 'Document',
      photo_check_btn: 'Foto-controle', photo_check: 'Foto-controle',
      photo_check_tip: "Controleer foto's met Windows OCR, herken gemiste knoppen en vind dubbele klikken",
      recognize_btn: 'Knop herkennen', recognize_btn_tip: 'Lees de knoptekst rond het klikpunt met Windows OCR',
      export: 'Exporteren', untitled_manual: 'Naamloze handleiding…',
      back_to_library: '← Bibliotheek', manuals: 'Handleidingen',
      library_sub: 'Al je handleidingen veilig en overzichtelijk op je eigen computer.',
      search_manual: 'Zoek een handleiding…', sort_manuals_aria: 'Sorteer handleidingen',
      sort_newest: 'Nieuwste eerst', sort_title: 'Titel (A–Z)', sort_steps: "Meeste dia's",
      saved_documents: 'Opgeslagen documenten',
      import_manual: 'Handleiding importeren…', import_manual_tip: 'Importeer een .guideslide-handleiding van een collega om direct verder te bewerken',
      empty_manual: '+ Lege handleiding',
      no_manuals_found: 'Nog geen handleidingen. Klik links op Nieuwe opname om te beginnen.',
      no_search_results: 'Geen handleidingen gevonden voor deze zoekopdracht.',
      clear_search: 'Zoekopdracht wissen', active_guide_badge: 'Geopend',
      guide_open: 'Openen', guide_duplicate: 'Dupliceren', guide_delete: 'Verwijderen',
      empty_page: 'Lege pagina', updated_prefix: 'Bijgewerkt',
      start_new_manual: 'Nieuwe handleiding',
      empty_desc: "Start een opname om direct dia's vast te leggen.",
      empty_lib_title: 'Geen handleidingen',
      empty_lib_sub: 'Start een opname of importeer een bestand.',
      start_recording: 'Start opname', view_example: 'Voorbeeld bekijken',
      cover_title_ph: 'Titel van je handleiding…', cover_sub_ph: 'Korte ondertitel…',
      cover_intro_ph: 'Schrijf een korte inleiding voor de lezer…', to_slide_1: 'Naar dia 1 →',
      ready_for_exports: 'Klaar voor Word, PDF, PowerPoint, Video & Web',
      kind_click: 'Klik', kind_right_click: 'Rechtsklik', kind_double_click: 'Dubbelklik', kind_drag: 'Slepen',
      kind_type: 'Typen', kind_shortcut: 'Sneltoets', kind_note: 'Notitie',
      step_up: 'Dia omhoog', step_down: 'Dia omlaag', step_drag_tip: 'Sleep om deze dia te verplaatsen', step_duplicate: 'Dupliceer dia', step_delete: 'Verwijder dia',
      slide_title_ph: 'Titel van deze dia…', slide_desc_ph: 'Voeg een korte uitleg toe voor de lezer…',
      slide_tip_ph: 'Tip of aandachtspunt toevoegen (optioneel)…',
      ignore: 'Negeer', hide_box: 'Kader verwijderen',
      blur_active_tip: 'Klik om vervaagvakken te bewerken', zoom_reset_tip: 'Klik om zoom terug te zetten naar 1.55×',
      tool_focus: 'Focus', tool_clickpoint: 'Klikpunt', tool_box: 'Kader', tool_blur: 'Vervaag',
      replace_photo: 'Andere foto', add_photo: 'Foto toevoegen of plakken (Ctrl+V)',
      toggle_circle_tip: 'Focuspunt (klikcirkel) op deze dia tonen of verbergen',
      circle_toggle: 'Cirkel', circle_on: 'Cirkel aan', circle_off: 'Cirkel uit', box_on: 'Kader aan', box_off: 'Kader uit',
      crop_full: 'Volledig', crop_window: 'Venster', crop_zoom: 'Zoom',
      clear_box: 'Wis kader', clear_boxes: 'Wis kaders', clear_blur: 'Wis vervaging', prev: 'Vorige', next: 'Volgende',
      prev_slide_tip: 'Vorige dia (Alt+←)', next_slide_tip: 'Volgende dia (Alt+→)',
      hint_click: 'Klik op de afbeelding om het focuspunt en de zoomfocus te verplaatsen.',
      hint_pan: 'Klik om te centreren of sleep over de afbeelding om het zoomgebied te verschuiven (zonder cirkel).',
      hint_focus: 'Klik op de afbeelding om het focuspunt te verplaatsen (zonder cirkel).',
      hint_box: 'Sleep een nieuw kader of versleep en schaal bestaande kaders (× verwijdert een kader).',
      hint_blur: 'Sleep een vak over namen, bedragen of gevoelige gegevens om ze onleesbaar te maken.',
      doc_edit_slide: 'Bewerk dia →', doc_add_note: '+ Notitie-dia',
      doc_click_edit: 'Klik op een afbeelding om het klikpunt of vervaging aan te passen',
      doc_hover_edit: 'Klik om afbeelding te bewerken',
      no_slides_yet: "Nog geen dia's in deze handleiding.",
      no_slides_export_hint: 'Voeg eerst minstens één dia toe (via Opnemen of + Notitie) om te kunnen exporteren.',
      export_title: 'Exporteren',
      export_sub: 'Kies het gewenste bestandstype — het gekozen sjabloon wordt automatisch toegepast.',
      exp_docx_title: 'Word (.docx)', exp_docx_desc: 'Bewerkbaar Word-document met genummerde stappen, afbeeldingen en jouw eigen sjabloon.',
      exp_pdf_title: 'PDF (.pdf)', exp_pdf_desc: 'Kant-en-klare handleiding met voorblad, genummerde afbeeldingen en paginanummers.',
      exp_pptx_title: 'PowerPoint (.pptx)', exp_pptx_desc: 'Presentatie waarin je elke afbeelding, cirkel en tekst nog los kunt aanpassen.',
      exp_mp4_title: 'Video (.mp4)', exp_mp4_desc: 'Automatische uitlegvideo met rustige zoom, klik-animatie en ondertiteling.',
      exp_html_title: 'Webpagina (.html)', exp_html_desc: 'Eén los bestand dat iedereen direct in de browser kan bekijken of uitprinten.',
      exp_gs_title: 'GuideSlide (.guideslide)', exp_gs_desc: "Deelbaar bestand met alle dia's en foto's zodat een collega verder kan werken.",
      video_settings_kicker: 'Video-instellingen (alleen voor .mp4)',
      q_hd: 'Standaard (HD)', q_hd_sub: 'Klein bestand · Snel',
      q_fhd: 'Scherp (Full HD)', q_fhd_sub: 'Aanbevolen',
      q_qhd: 'Extra scherp (2K)', q_qhd_sub: 'Hoogste kwaliteit',
      video_pace_kicker: 'Tempo per dia in video',
      pace_fast: 'Vlot (3s)', pace_normal: 'Normaal (4s)', pace_calm: 'Rustig (6s)',
      template_label: 'Sjabloon:', manage_templates: 'Sjablonen beheren…',
      settings_sub: 'Sjablonen, taal, opnamevoorkeuren en updates — alles blijft 100% lokaal op je eigen computer.',
      tab_templates: 'Sjablonen', tab_general: 'Algemeen & Opnemen', tab_updates: 'Updates',
      new_template: '+ Nieuw sjabloon', delete: 'Verwijderen',
      template_name: 'Naam van sjabloon', header_sender: 'Koptekst / afzender (optioneel)',
      accent_color: 'Accentkleur', custom_color: 'Eigen',
      logo_files_title: 'Logo & gekoppelde bestanden',
      logo_files_sub: 'Koppel voor dit sjabloon een eigen logo en optioneel een Word- of PowerPoint-bestand (wordt direct opgeslagen).',
      logo_label: 'Logo', no_logo: 'Geen logo ingesteld', choose_logo: 'Logo kiezen…',
      word_tpl_label: 'Word-sjabloon', default_layout: 'Standaard opmaak',
      pptx_tpl_label: 'PowerPoint-sjabloon', default_theme: 'Standaard thema',
      clear_tpl_files: 'Bestanden van dit sjabloon wissen',
      show_step_numbers: 'Toon het nummer naast elk klikpunt',
      language_label: 'Taal van de app', language_auto: 'Automatisch (systeemtaal)',
      rec_prefs_note: 'Deze voorkeuren gelden automatisch voor nieuwe opnames. Per losse dia kun je de uitsnede achteraf altijd nog aanpassen.',
      default_crop: 'Standaard uitsnede van afbeeldingen',
      crop_smart_opt: 'Zoom op klik (aanbevolen)', crop_window_opt: 'Actief venster', crop_full_opt: 'Volledig scherm',
      capture_typing_opt: 'Typen tijdens opname ook als dia herkennen (zet uit voor alleen klik-opnames)',
      capture_shortcuts: 'Sneltoetsen (zoals Ctrl+S en Ctrl+C) ook als dia opnemen',
      password_privacy_note: 'Wachtwoordvelden worden altijd automatisch onleesbaar gemaakt en nooit opgeslagen.',
      check_updates: 'Controleren op updates', open_releases: 'Bekijk releases op GitHub',
      auto_check_updates: 'Automatisch controleren op updates bij het opstarten',
      sha256_note: 'Elke update wordt automatisch op veiligheid gecontroleerd voordat GuideSlide bijwerkt.',
      export_settings: 'Instellingen exporteren', import_settings: 'Importeren…',
      export_settings_tip: "Sla alle sjablonen, logo's en voorkeuren op in 1 bestand om te delen met collega's",
      import_settings_tip: 'Laad een eerder geëxporteerd GuideSlide-instellingenbestand (.gsconfig) in één keer in',
      cancel: 'Annuleren', save_close: 'Opslaan & Sluiten', confirm_title: 'Bevestigen',
      drop_title: 'Laat los om te openen in GuideSlide',
      drop_sub: 'Ondersteunt .guideslide-handleidingen, .gsconfig-instellingen en afbeeldingen (.png / .jpg)',
      settings_saved_title: 'Instellingen opgeslagen', settings_saved_msg: 'Je voorkeuren zijn direct toegepast.',
      template_name_ph: 'Bijv. Standaard, Intern of Klant A',
      header_sender_ph: 'Optioneel: jouw naam, team of project',
      choose_word_tpl: 'Kies .dotx/.docx…', choose_pptx_tpl: 'Kies .potx/.pptx…',
      whats_new: 'Wat is er nieuw in deze versie?', update_now: 'Nu bijwerken & herstarten',
      updates_msix_badge: 'Automatisch via Microsoft Store ✓',
      updates_msix_desc: 'GuideSlide is geïnstalleerd via de Microsoft Store. Nieuwe versies worden automatisch en veilig door Microsoft bijgewerkt.',
      updates_checking: 'Controleren…', updates_checking_desc: 'Verbinding maken met het officiële GuideSlide-updatekanaal…',
      updates_offline: 'Geen verbinding', updates_uptodate: 'Up-to-date ✓', updates_ready: 'Gereed',
      updates_ready_desc: 'Klik op Controleren op updates om direct te kijken of er een nieuwere versie beschikbaar is.',
      open_file: 'Open bestand', open_folder: 'Open map', saved_suffix: 'opgeslagen',
      outline_blurred_suffix: 'vervaagd', outline_check_label: 'Controleer',
      confirm_del_guide_title: 'Handleiding verwijderen?',
      confirm_del_guide_ok: 'Definitief verwijderen',
      confirm_del_tpl_title: 'Sjabloon verwijderen?',
      admin_badge: 'Beheerder', admin_badge_tip: "GuideSlide draait nu als administrator zodat ook Windows-beheerprogramma's kunnen worden opgenomen",
      admin_details_summary: "Windows-beheerprogramma's opnemen (optioneel)",
      admin_details_desc: "Voor normale programma's (browser, Office, mail) heb je geen beheerdersrechten nodig. Alleen bij Windows-beheervensters (zoals Taakbeheer of installatiewizards) blokkeert Windows automatische klikopname uit veiligheid.",
      admin_active_badge: 'Actief als administrator ✓',
      relaunch_admin_btn: 'Opnieuw starten als administrator…',
      admin_msix_hint: "Gebruik tijdens het opnemen de cameraknop voor een losse foto, of klik in het Startmenu met rechts op GuideSlide → 'Als administrator uitvoeren'.",
      admin_elevated_dnd_hint: "In beheerdersmodus blokkeert Windows het slepen van bestanden vanuit Verkenner. Gebruik in plaats daarvan 'Handleiding importeren…' of 'Andere foto'.",
      rec_elevated_pill: 'Beheervenster actief — klik op de camera voor een dia',
      guide_lang_tooltip: 'Taal van deze handleiding wijzigen',
      translate_title: 'Taal van deze handleiding',
      translate_sub: 'Zet opgenomen stappen direct om of wijzig de export- en opnametaal — 100% lokaal.',
      translate_current: 'Huidige taal',
      translate_target: 'Doeltaal',
      translate_mode_quick_title: 'Opgenomen stappen direct omzetten',
      translate_mode_quick_badge: 'Direct · <1 sec',
      translate_mode_quick_desc: 'Zet automatisch opgenomen klik-, typ-, sleep- en sneltoetsstappen en Windows-appnamen direct om. Eigen notities en tips blijven ongewijzigd.',
      translate_mode_meta_title: 'Alleen taal voor export & verder opnemen',
      translate_mode_meta_desc: "Past alleen de taalkoppen bij Word/PDF/PPTX/HTML-export en nieuw op te nemen dia's aan. Bestaande teksten blijven exact zoals ze zijn.",
      translate_copy_title: 'Opslaan als nieuwe kopie in Bibliotheek',
      translate_copy_desc: 'Je originele handleiding blijft ongewijzigd bewaard en de kopie krijgt automatisch de taalcode (bijv. (EN)).',
      translate_apply_quick: 'Direct omzetten',
      translate_apply_meta: 'Taal instellen',
      translate_apply_copy_suffix: ' (kopie)',
      app_lang_link: 'App-taal wijzigen…',
    },

    en: {
      rec_label: 'Recording', rec_status: 'Recording', rec_paused: 'Paused', rec_paused_hint: 'Recording paused — click Resume to continue',
      rec_stop: 'Stop', rec_stopping: 'Finalizing…', rec_click_hint: 'Click on the screen to capture slides',
      rec_hint: 'Click on the screen to capture slides',
      drag_bar_title: 'Drag to move bar', drag_bar_aria: 'Drag recording bar',
      rec_manual_shot: 'Capture manual screenshot', rec_pause_resume: 'Pause / Resume', rec_stop_title: 'Stop recording and save',
      loading_guide: 'Loading guide…', loading_image: 'Loading image…',
      dia_one: 'slide', dia_many: 'slides', dia_badge: 'Slide',
      new_recording: 'New recording', new_recording_tip: 'Start a brand new guide',
      library: 'Library', this_manual: 'This guide',
      add_note: '+ Note', add_note_tip: 'Add a note slide',
      cover_page: 'Cover page', continue_recording: 'Continue recording',
      continue_recording_tip: 'Record additional slides into this guide',
      settings: 'Settings', light: 'Light', dark: 'Dark',
      theme_light: 'Light theme', theme_dark: 'Dark theme',
      collapse_sidebar: 'Collapse sidebar', toggle_sidebar_tip: 'Show / hide sidebar (Ctrl+\\)', toggle_sidebar_aria: 'Toggle sidebar',
      undo_tip: 'Undo (Ctrl+Z)', undo_aria: 'Undo',
      redo_tip: 'Redo (Ctrl+Y)', redo_aria: 'Redo',
      manual_title_aria: 'Guide title', slide_type_aria: 'Slide type', close: 'Close',
      update_avail_short: 'Update available', update_ready_tip: 'A newer version of GuideSlide is ready',
      saved: 'Saved', saving: 'Saving…', mode_slide: 'Slide', mode_document: 'Document',
      photo_check_btn: 'Photo check', photo_check: 'Photo check',
      photo_check_tip: 'Inspect screenshots with Windows OCR, read missed buttons, and flag duplicate clicks',
      recognize_btn: 'Recognize button', recognize_btn_tip: 'Read the button label around the click marker with Windows OCR',
      export: 'Export', untitled_manual: 'Untitled guide…',
      back_to_library: '← Library', manuals: 'Guides',
      library_sub: 'All your guides stored safely and neatly on your own computer.',
      search_manual: 'Search guides…', sort_manuals_aria: 'Sort guides',
      sort_newest: 'Newest first', sort_title: 'Title (A–Z)', sort_steps: 'Most slides',
      saved_documents: 'Saved documents',
      import_manual: 'Import guide…', import_manual_tip: 'Import a .guideslide file from a colleague to keep editing right away',
      empty_manual: '+ Blank guide',
      no_manuals_found: 'No guides yet. Click New recording on the left to begin.',
      no_search_results: 'No guides match your search.',
      clear_search: 'Clear search', active_guide_badge: 'Open',
      guide_open: 'Open', guide_duplicate: 'Duplicate', guide_delete: 'Delete',
      empty_page: 'Empty page', updated_prefix: 'Updated',
      start_new_manual: 'New guide',
      empty_desc: 'Start a recording to capture slides directly.',
      empty_lib_title: 'No guides yet',
      empty_lib_sub: 'Start a recording or import a file.',
      start_recording: 'Start recording', view_example: 'View example',
      cover_title_ph: 'Guide title…', cover_sub_ph: 'Short subtitle…',
      cover_intro_ph: 'Write a short introduction for the reader…', to_slide_1: 'Go to slide 1 →',
      ready_for_exports: 'Ready for Word, PDF, PowerPoint, Video & Web',
      kind_click: 'Click', kind_right_click: 'Right-click', kind_double_click: 'Double-click', kind_drag: 'Drag',
      kind_type: 'Type', kind_shortcut: 'Shortcut', kind_note: 'Note',
      step_up: 'Move slide up', step_down: 'Move slide down', step_drag_tip: 'Drag to reorder this slide', step_duplicate: 'Duplicate slide', step_delete: 'Delete slide',
      slide_title_ph: 'Slide title…', slide_desc_ph: 'Add a short explanation for the reader…',
      slide_tip_ph: 'Add a tip or note (optional)…',
      ignore: 'Dismiss', hide_box: 'Remove frame',
      blur_active_tip: 'Click to edit privacy blurs', zoom_reset_tip: 'Click to reset zoom to 1.55×',
      tool_focus: 'Focus', tool_clickpoint: 'Click point', tool_box: 'Frame', tool_blur: 'Blur',
      replace_photo: 'Replace image', add_photo: 'Add or paste image (Ctrl+V)',
      toggle_circle_tip: 'Show or hide the focus point (click circle) on this slide',
      circle_toggle: 'Circle', circle_on: 'Circle on', circle_off: 'Circle off', box_on: 'Frame on', box_off: 'Frame off',
      crop_full: 'Full', crop_window: 'Window', crop_zoom: 'Zoom',
      clear_box: 'Clear frame', clear_boxes: 'Clear frames', clear_blur: 'Clear blur', prev: 'Previous', next: 'Next',
      prev_slide_tip: 'Previous slide (Alt+←)', next_slide_tip: 'Next slide (Alt+→)',
      hint_click: 'Click on the image to move the focus point and zoom focus.',
      hint_pan: 'Click to center or drag across the image to pan the zoom area (without circle).',
      hint_focus: 'Click on the image to move the focus point (without circle).',
      hint_box: 'Drag to draw a new frame, or move and resize existing frames (× removes a frame).',
      hint_blur: 'Drag a box over sensitive details to blur them permanently.',
      doc_edit_slide: 'Edit slide →', doc_add_note: '+ Note slide',
      doc_click_edit: 'Click an image to adjust the focus point or privacy blur',
      doc_hover_edit: 'Click to edit image',
      no_slides_yet: 'No slides in this guide yet.',
      no_slides_export_hint: 'Add at least one slide (via Recording or + Note) before exporting.',
      export_title: 'Export',
      export_sub: 'Choose your format — the selected template is applied automatically.',
      exp_docx_title: 'Word (.docx)', exp_docx_desc: 'Editable Word document with numbered steps, screenshots, and your template.',
      exp_pdf_title: 'PDF (.pdf)', exp_pdf_desc: 'Ready-to-share guide with cover page, numbered screenshots, and page numbers.',
      exp_pptx_title: 'PowerPoint (.pptx)', exp_pptx_desc: 'Presentation where every image, marker, and text box stays editable.',
      exp_mp4_title: 'Video (.mp4)', exp_mp4_desc: 'Automated walkthrough video with smooth zoom, animations, and captions.',
      exp_html_title: 'Web page (.html)', exp_html_desc: 'One standalone file anyone can view or print right in their browser.',
      exp_gs_title: 'GuideSlide (.guideslide)', exp_gs_desc: 'Shareable file with all slides and images so a colleague can edit it further.',
      video_settings_kicker: 'Video settings (.mp4 only)',
      q_hd: 'Standard (HD)', q_hd_sub: 'Small file · Fast',
      q_fhd: 'Crisp (Full HD)', q_fhd_sub: 'Recommended',
      q_qhd: 'Ultra crisp (2K)', q_qhd_sub: 'Highest quality',
      video_pace_kicker: 'Pace per slide in video',
      pace_fast: 'Brisk (3s)', pace_normal: 'Normal (4s)', pace_calm: 'Calm (6s)',
      template_label: 'Template:', manage_templates: 'Manage templates…',
      settings_sub: 'Templates, language, recording preferences, and updates — everything stays 100% local on your PC.',
      tab_templates: 'Templates', tab_general: 'General & Recording', tab_updates: 'Updates',
      new_template: '+ New template', delete: 'Delete',
      template_name: 'Template name', header_sender: 'Header / sender (optional)',
      accent_color: 'Accent color', custom_color: 'Custom',
      logo_files_title: 'Logo & linked files',
      logo_files_sub: 'Attach a logo and optional Word or PowerPoint template for this profile (saved immediately).',
      logo_label: 'Logo', no_logo: 'No logo set', choose_logo: 'Choose logo…',
      word_tpl_label: 'Word template', default_layout: 'Default layout',
      pptx_tpl_label: 'PowerPoint theme', default_theme: 'Default theme',
      clear_tpl_files: 'Clear files for this template',
      show_step_numbers: 'Show step number next to each marker',
      language_label: 'App language', language_auto: 'Automatic (system language)',
      rec_prefs_note: 'These preferences apply automatically to new recordings. You can still adjust each slide afterwards.',
      default_crop: 'Default screenshot framing',
      crop_smart_opt: 'Smart zoom on click (recommended)', crop_window_opt: 'Active window', crop_full_opt: 'Full screen',
      capture_typing_opt: 'Also recognize typing during recording (turn off for click-only recordings)',
      capture_shortcuts: 'Also record keyboard shortcuts (like Ctrl+S and Ctrl+C) as slides',
      password_privacy_note: 'Password fields are always blurred automatically and never saved.',
      check_updates: 'Check for updates', open_releases: 'View releases on GitHub',
      auto_check_updates: 'Automatically check for updates on startup',
      sha256_note: 'Every update is automatically verified for safety before GuideSlide updates.',
      export_settings: 'Export settings', import_settings: 'Import…',
      export_settings_tip: 'Save all templates, logos, and preferences into 1 file to share with colleagues',
      import_settings_tip: 'Load a previously exported GuideSlide settings file (.gsconfig)',
      cancel: 'Cancel', save_close: 'Save & Close', confirm_title: 'Confirm',
      drop_title: 'Drop to open in GuideSlide',
      drop_sub: 'Supports .guideslide manuals, .gsconfig settings bundles, and images (.png / .jpg)',
      settings_saved_title: 'Settings saved', settings_saved_msg: 'Your preferences have been applied.',
      template_name_ph: 'E.g. Default, Internal, or Client A',
      header_sender_ph: 'Optional: your name, team, or project',
      choose_word_tpl: 'Choose .dotx/.docx…', choose_pptx_tpl: 'Choose .potx/.pptx…',
      whats_new: "What's new in this version?", update_now: 'Update & restart now',
      updates_msix_badge: 'Managed by Microsoft Store ✓',
      updates_msix_desc: 'GuideSlide is installed from the Microsoft Store. New versions are delivered automatically and securely by Microsoft.',
      updates_checking: 'Checking…', updates_checking_desc: 'Connecting to the official GuideSlide update channel…',
      updates_offline: 'No connection', updates_uptodate: 'Up to date ✓', updates_ready: 'Ready',
      updates_ready_desc: 'Click Check for updates to see whether a newer version is available.',
      open_file: 'Open file', open_folder: 'Open folder', saved_suffix: 'saved',
      outline_blurred_suffix: 'blurred', outline_check_label: 'Check',
      confirm_del_guide_title: 'Delete guide?',
      confirm_del_guide_ok: 'Delete permanently',
      confirm_del_tpl_title: 'Delete template?',
      admin_badge: 'Admin', admin_badge_tip: 'GuideSlide is running as administrator so elevated Windows tools can be recorded too',
      admin_details_summary: 'Recording Windows admin apps (optional)',
      admin_details_desc: 'Normal apps (browser, Office, email) never need administrator rights. Only elevated Windows tools (such as Task Manager or setup wizards) are isolated by Windows security.',
      admin_active_badge: 'Running as administrator ✓',
      relaunch_admin_btn: 'Restart as administrator…',
      admin_msix_hint: "Use the camera button on the recording bar for a manual slide, or right-click GuideSlide in Start → 'Run as administrator'.",
      admin_elevated_dnd_hint: "While elevated, Windows blocks drag-and-drop from File Explorer. Use 'Import guide…' or 'Replace image' instead.",
      rec_elevated_pill: 'Admin window active — click the camera button for a slide',
      guide_lang_tooltip: 'Change the language of this guide',
      translate_title: 'Guide language',
      translate_sub: 'Convert recorded steps instantly or change the export & recording language — 100% local.',
      translate_current: 'Current language',
      translate_target: 'Target language',
      translate_mode_quick_title: 'Convert recorded steps instantly',
      translate_mode_quick_badge: 'Instant · <1 sec',
      translate_mode_quick_desc: 'Instantly rewrites recorded click, typing, drag, and shortcut steps plus Windows app names. Custom notes and tips stay untouched.',
      translate_mode_meta_title: 'Language for exports & new steps only',
      translate_mode_meta_desc: 'Updates Word/PDF/PPTX/HTML export headings and future recorded steps without changing existing slide text.',
      translate_copy_title: 'Save as a new copy in Library',
      translate_copy_desc: 'Keeps your original guide intact and automatically appends the language tag (e.g. (EN)).',
      translate_apply_quick: 'Convert now',
      translate_apply_meta: 'Set language',
      translate_apply_copy_suffix: ' (copy)',
      app_lang_link: 'Change app language…',
    },

    de: {
      rec_label: 'Aufnahme', rec_status: 'Aufnahme', rec_paused: 'Pause', rec_stop: 'Stopp', rec_stopping: 'Wird beendet…',
      loading_guide: 'Anleitung wird geladen…', loading_image: 'Bild wird geladen…', rec_hint: 'Klicke auf den Bildschirm, um Folien aufzunehmen',
      dia_one: 'Folie', dia_many: 'Folien', dia_badge: 'Folie',
      new_recording: 'Neue Aufnahme', library: 'Bibliothek', this_manual: 'Diese Anleitung', add_note: '+ Notiz',
      cover_page: 'Deckblatt', continue_recording: 'Weiter aufnehmen', settings: 'Einstellungen', light: 'Hell', dark: 'Dunkel',
      update_avail_short: 'Update verfügbar', saved: 'Gespeichert', saving: 'Speichern…', mode_slide: 'Folie', mode_document: 'Dokument',
      photo_check_btn: 'Bildprüfung', photo_check: 'Bildprüfung', recognize_btn: 'Button erkennen',
      export: 'Exportieren', untitled_manual: 'Unbenannte Anleitung…', back_to_library: '← Bibliothek',
      manuals: 'Anleitungen', library_sub: 'Alle deine Anleitungen sicher und übersichtlich lokal auf deinem Computer.',
      search_manual: 'Anleitung suchen…', sort_newest: 'Neueste zuerst', sort_title: 'Titel (A–Z)', sort_steps: 'Meiste Folien',
      saved_documents: 'Gespeicherte Dokumente', import_manual: 'Anleitung importieren…', empty_manual: '+ Leere Anleitung',
      start_new_manual: 'Neue Anleitung starten', start_recording: 'Aufnahme starten', view_example: 'Beispiel ansehen',
      cover_title_ph: 'Titel der Anleitung…', cover_sub_ph: 'Kurzer Untertitel…', cover_intro_ph: 'Kurze Einleitung schreiben…', to_slide_1: 'Zu Folie 1 →',
      kind_click: 'Klick', kind_right_click: 'Rechtsklick', kind_double_click: 'Doppelklick', kind_drag: 'Ziehen', kind_type: 'Tippen', kind_shortcut: 'Tastenkürzel', kind_note: 'Notiz',
      slide_title_ph: 'Titel dieser Folie…', slide_desc_ph: 'Kurze Erklärung für den Leser hinzufügen…', slide_tip_ph: 'Tipp oder Hinweis (optional)…',
      ignore: 'Ignorieren', tool_focus: 'Fokus', tool_clickpoint: 'Klickpunkt', tool_box: 'Rahmen', tool_blur: 'Verpixeln',
      replace_photo: 'Anderes Bild', add_photo: 'Bild hinzufügen oder einfügen (Strg+V)',
      circle_toggle: 'Kreis', circle_on: 'Kreis an', circle_off: 'Kreis aus', box_on: 'Rahmen an', box_off: 'Rahmen aus',
      crop_full: 'Vollbild', crop_window: 'Fenster', crop_zoom: 'Zoom', clear_box: 'Rahmen löschen', clear_boxes: 'Rahmen löschen', clear_blur: 'Verpixelung löschen',
      prev: 'Zurück', next: 'Weiter', doc_edit_slide: 'Folie bearbeiten →', doc_add_note: '+ Notizfolie',
      export_title: 'Exportieren', export_sub: 'Wähle das gewünschte Format — die gewählte Vorlage wird automatisch angewendet.',
      exp_gs_title: 'GuideSlide (.guideslide)', exp_gs_desc: 'Teilbare Datei mit allen Folien und Bildern zur Weiterbearbeitung.',
      video_settings_kicker: 'Videoeinstellungen (nur .mp4)', video_pace_kicker: 'Tempo pro Folie im Video',
      pace_fast: 'Flott (3s)', pace_normal: 'Normal (4s)', pace_calm: 'Ruhig (6s)', template_label: 'Vorlage:', manage_templates: 'Vorlagen verwalten…',
      tab_templates: 'Vorlagen', tab_general: 'Allgemein & Aufnahme', tab_updates: 'Updates',
      new_template: '+ Neue Vorlage', delete: 'Löschen', template_name: 'Vorlagenname', header_sender: 'Kopfzeile / Absender (optional)',
      accent_color: 'Akzentfarbe', custom_color: 'Eigene', language_label: 'App-Sprache', language_auto: 'Automatisch (Systemsprache)',
      export_settings: 'Einstellungen exportieren', import_settings: 'Importieren…', cancel: 'Abbrechen', save_close: 'Speichern & Schließen', confirm_title: 'Bestätigen',
      drop_title: 'Loslassen zum Öffnen in GuideSlide', drop_sub: 'Unterstützt .guideslide, .gsconfig und Bilder (.png / .jpg)',
      check_updates: 'Nach Updates suchen', settings_saved_title: 'Einstellungen gespeichert', settings_saved_msg: 'Deine Einstellungen wurden übernommen.',
      guide_lang_tooltip: 'Sprache dieser Anleitung ändern',
      translate_title: 'Sprache dieser Anleitung',
      translate_sub: 'Aufgenommene Schritte sofort umstellen oder Export-Sprache wählen — 100% lokal.',
      translate_current: 'Aktuelle Sprache', translate_target: 'Zielsprache',
      translate_mode_quick_title: 'Aufgenommene Schritte sofort umstellen',
      translate_mode_quick_badge: 'Sofort · <1 Sek.',
      translate_mode_meta_title: 'Nur Sprache für Export & weitere Aufnahme',
      translate_copy_title: 'Als neue Kopie in der Bibliothek speichern',
      translate_apply_quick: 'Jetzt umstellen', translate_apply_meta: 'Sprache festlegen',
      translate_apply_copy_suffix: ' (Kopie)', app_lang_link: 'App-Sprache ändern…',
    },

    fr: {
      rec_label: 'Enregistrement', rec_status: 'Enregistrement', rec_paused: 'Pause', rec_stop: 'Arrêter', rec_stopping: 'Finalisation…',
      loading_guide: 'Chargement du guide…', loading_image: 'Chargement de l’image…', rec_hint: 'Cliquez sur l’écran pour capturer des diapositives',
      dia_one: 'diapositive', dia_many: 'diapositives', dia_badge: 'Diapo',
      new_recording: 'Nouvel enregistrement', library: 'Bibliothèque', this_manual: 'Ce guide', add_note: '+ Note',
      cover_page: 'Couverture', continue_recording: 'Continuer', settings: 'Paramètres', light: 'Clair', dark: 'Sombre',
      update_avail_short: 'Mise à jour disponible', saved: 'Enregistré', saving: 'Enregistrement…', mode_slide: 'Diapo', mode_document: 'Document',
      photo_check_btn: 'Contrôle photo', photo_check: 'Contrôle photo', recognize_btn: 'Lire le bouton',
      export: 'Exporter', untitled_manual: 'Guide sans titre…', back_to_library: '← Bibliothèque',
      manuals: 'Guides', library_sub: 'Tous vos guides conservés en sécurité sur votre ordinateur.',
      search_manual: 'Rechercher un guide…', sort_newest: 'Plus récents', sort_title: 'Titre (A–Z)', sort_steps: 'Plus de diapos',
      saved_documents: 'Documents enregistrés', import_manual: 'Importer un guide…', empty_manual: '+ Guide vierge',
      start_new_manual: 'Créer un nouveau guide', start_recording: 'Démarrer', view_example: 'Voir un exemple',
      cover_title_ph: 'Titre du guide…', cover_sub_ph: 'Sous-titre court…', cover_intro_ph: 'Rédigez une courte introduction…', to_slide_1: 'Aller à la diapo 1 →',
      kind_click: 'Clic', kind_right_click: 'Clic droit', kind_double_click: 'Double-clic', kind_drag: 'Glisser', kind_type: 'Saisie', kind_shortcut: 'Raccourci', kind_note: 'Note',
      slide_title_ph: 'Titre de cette diapo…', slide_desc_ph: 'Ajoutez une courte explication…', slide_tip_ph: 'Ajouter un conseil (optionnel)…',
      ignore: 'Ignorer', tool_focus: 'Focus', tool_clickpoint: 'Point de clic', tool_box: 'Cadre', tool_blur: 'Flouter',
      replace_photo: 'Changer l’image', add_photo: 'Ajouter ou coller une image (Ctrl+V)',
      circle_toggle: 'Cercle', circle_on: 'Cercle activé', circle_off: 'Cercle masqué', box_on: 'Cadre activé', box_off: 'Cadre masqué',
      crop_full: 'Plein écran', crop_window: 'Fenêtre', crop_zoom: 'Zoom', clear_box: 'Effacer le cadre', clear_boxes: 'Effacer les cadres', clear_blur: 'Effacer le flou',
      prev: 'Précédent', next: 'Suivant', doc_edit_slide: 'Modifier →', doc_add_note: '+ Diapo note',
      export_title: 'Exporter', export_sub: 'Choisissez le format — le modèle sélectionné est appliqué automatiquement.',
      exp_gs_title: 'GuideSlide (.guideslide)', exp_gs_desc: 'Fichier partageable avec toutes les diapos et images pour co-édition.',
      video_settings_kicker: 'Paramètres vidéo (.mp4 uniquement)', video_pace_kicker: 'Rythme par diapo',
      pace_fast: 'Rapide (3s)', pace_normal: 'Normal (4s)', pace_calm: 'Calme (6s)', template_label: 'Modèle :', manage_templates: 'Gérer les modèles…',
      tab_templates: 'Modèles', tab_general: 'Général & Capture', tab_updates: 'Mises à jour',
      new_template: '+ Nouveau modèle', delete: 'Supprimer', template_name: 'Nom du modèle', header_sender: 'En-tête / expéditeur (optionnel)',
      accent_color: 'Couleur d’accent', custom_color: 'Perso', language_label: 'Langue de l’application', language_auto: 'Automatique (langue système)',
      export_settings: 'Exporter les paramètres', import_settings: 'Importer…', cancel: 'Annuler', save_close: 'Enregistrer', confirm_title: 'Confirmer',
      drop_title: 'Déposez pour ouvrir dans GuideSlide', drop_sub: 'Prend en charge .guideslide, .gsconfig et images (.png / .jpg)',
      check_updates: 'Vérifier les mises à jour', settings_saved_title: 'Paramètres enregistrés', settings_saved_msg: 'Vos préférences sont appliquées.',
      guide_lang_tooltip: 'Changer la langue de ce guide',
      translate_title: 'Langue de ce guide',
      translate_sub: 'Convertissez les étapes instantanément ou modifiez la langue d’export — 100% en local.',
      translate_current: 'Langue actuelle', translate_target: 'Langue cible',
      translate_mode_quick_title: 'Convertir instantanément les étapes',
      translate_mode_quick_badge: 'Instantané · <1 s',
      translate_mode_meta_title: 'Langue pour l’export et la suite uniquement',
      translate_copy_title: 'Enregistrer comme copie dans la Bibliothèque',
      translate_apply_quick: 'Convertir', translate_apply_meta: 'Définir la langue',
      translate_apply_copy_suffix: ' (copie)', app_lang_link: 'Langue de l’app…',
    },

    es: {
      rec_label: 'Grabando', rec_status: 'Grabando', rec_paused: 'Pausa', rec_stop: 'Detener', rec_hint: 'Haz clic en la pantalla para capturar diapositivas',
      dia_one: 'diapositiva', dia_many: 'diapositivas', dia_badge: 'Diapositiva',
      new_recording: 'Nueva grabación', library: 'Biblioteca', this_manual: 'Esta guía', add_note: '+ Nota',
      cover_page: 'Portada', continue_recording: 'Seguir grabando', settings: 'Configuración', light: 'Claro', dark: 'Oscuro',
      update_avail_short: 'Actualización disponible', saved: 'Guardado', saving: 'Guardando…', mode_slide: 'Diapositiva', mode_document: 'Documento',
      photo_check_btn: 'Revisión de fotos', photo_check: 'Revisión de fotos', recognize_btn: 'Detectar botón',
      export: 'Exportar', untitled_manual: 'Guía sin título…', back_to_library: '← Biblioteca',
      manuals: 'Guías', library_sub: 'Todas tus guías guardadas de forma segura en tu equipo.',
      search_manual: 'Buscar una guía…', saved_documents: 'Documentos guardados', import_manual: 'Importar guía…', empty_manual: '+ Guía vacía',
      start_new_manual: 'Crear una nueva guía', start_recording: 'Iniciar grabación', view_example: 'Ver ejemplo',
      kind_click: 'Clic', kind_right_click: 'Clic derecho', kind_double_click: 'Doble clic', kind_drag: 'Arrastrar', kind_type: 'Escribir', kind_shortcut: 'Atajo', kind_note: 'Nota',
      slide_title_ph: 'Título de esta diapositiva…', slide_desc_ph: 'Añade una breve explicación…', slide_tip_ph: 'Añadir consejo o nota (opcional)…',
      tool_focus: 'Enfoque', tool_clickpoint: 'Punto', tool_box: 'Marco', tool_blur: 'Desenfocar', replace_photo: 'Cambiar imagen',
      circle_toggle: 'Círculo', circle_on: 'Círculo sí', circle_off: 'Círculo no', box_on: 'Marco sí', box_off: 'Marco no',
      crop_full: 'Completa', crop_window: 'Ventana', crop_zoom: 'Zoom', clear_box: 'Quitar marco', clear_boxes: 'Quitar marcos', clear_blur: 'Quitar desenfoque',
      prev: 'Anterior', next: 'Siguiente', doc_edit_slide: 'Editar →', doc_add_note: '+ Diapositiva de nota',
      export_title: 'Exportar', template_label: 'Plantilla:', manage_templates: 'Gestionar plantillas…',
      tab_templates: 'Plantillas', tab_general: 'General y Grabación', tab_updates: 'Actualizaciones',
      language_label: 'Idioma de la aplicación', language_auto: 'Automático (idioma del sistema)',
      export_settings: 'Exportar configuración', import_settings: 'Importar…', cancel: 'Cancelar', save_close: 'Guardar y cerrar', confirm_title: 'Confirmar',
      drop_title: 'Suelta para abrir en GuideSlide', check_updates: 'Buscar actualizaciones',
    },

    pt: {
      rec_label: 'Gravando', rec_status: 'Gravando', rec_paused: 'Pausado', rec_stop: 'Parar', rec_hint: 'Clique na tela para capturar slides',
      dia_one: 'slide', dia_many: 'slides', dia_badge: 'Slide',
      new_recording: 'Nova gravação', library: 'Biblioteca', this_manual: 'Este guia', add_note: '+ Nota',
      cover_page: 'Capa', continue_recording: 'Continuar gravando', settings: 'Configurações', light: 'Claro', dark: 'Escuro',
      update_avail_short: 'Atualização disponível', saved: 'Salvo', saving: 'Salvando…', mode_slide: 'Slide', mode_document: 'Documento',
      photo_check_btn: 'Verificar fotos', photo_check: 'Verificar fotos', recognize_btn: 'Reconhecer botão',
      export: 'Exportar', manuals: 'Guias', import_manual: 'Importar guia…', empty_manual: '+ Guia vazio',
      kind_click: 'Clique', kind_right_click: 'Botão direito', kind_double_click: 'Duplo clique', kind_drag: 'Arrastar', kind_type: 'Digitar', kind_shortcut: 'Atalho', kind_note: 'Nota',
      tool_focus: 'Foco', tool_clickpoint: 'Ponto', tool_box: 'Moldura', tool_blur: 'Desfocar', replace_photo: 'Trocar imagem',
      circle_on: 'Círculo ativo', circle_off: 'Círculo oculto', box_on: 'Moldura ativa', box_off: 'Moldura oculta',
      crop_full: 'Tela cheia', crop_window: 'Janela', crop_zoom: 'Zoom', prev: 'Anterior', next: 'Próximo',
      export_title: 'Exportar', template_label: 'Modelo:', manage_templates: 'Gerenciar modelos…',
      tab_templates: 'Modelos', tab_general: 'Geral e Gravação', tab_updates: 'Atualizações',
      language_label: 'Idioma do aplicativo', language_auto: 'Automático (idioma do sistema)',
      export_settings: 'Exportar configurações', import_settings: 'Importar…', cancel: 'Cancelar', save_close: 'Salvar e fechar', confirm_title: 'Confirmar',
      check_updates: 'Verificar atualizações',
    },

    it: {
      rec_label: 'Registrazione', rec_status: 'Registrazione', rec_paused: 'Pausa', rec_stop: 'Ferma', dia_one: 'diapositiva', dia_many: 'diapositive', dia_badge: 'Diapo',
      new_recording: 'Nuova registrazione', library: 'Libreria', this_manual: 'Questa guida', add_note: '+ Nota',
      cover_page: 'Copertina', continue_recording: 'Continua', settings: 'Impostazioni', light: 'Chiaro', dark: 'Scuro',
      saved: 'Salvato', saving: 'Salvataggio…', mode_slide: 'Diapo', mode_document: 'Documento',
      photo_check_btn: 'Controllo foto', photo_check: 'Controllo foto', recognize_btn: 'Riconosci pulsante',
      export: 'Esporta', manuals: 'Guide', import_manual: 'Importa guida…', empty_manual: '+ Guida vuota',
      kind_click: 'Clic', kind_right_click: 'Clic destro', kind_double_click: 'Doppio clic', kind_drag: 'Trascina', kind_type: 'Testo', kind_shortcut: 'Scorciatoia', kind_note: 'Nota',
      tool_focus: 'Focus', tool_clickpoint: 'Punto', tool_box: 'Riquadro', tool_blur: 'Sfoca', replace_photo: 'Cambia foto',
      crop_full: 'Intero', crop_window: 'Finestra', crop_zoom: 'Zoom', prev: 'Precedente', next: 'Successiva',
      export_title: 'Esporta', tab_templates: 'Modelli', tab_general: 'Generale e Cattura', tab_updates: 'Aggiornamenti',
      language_label: "Lingua dell'app", language_auto: 'Automatica (lingua di sistema)',
      export_settings: 'Esporta impostazioni', import_settings: 'Importa…', cancel: 'Annulla', save_close: 'Salva e chiudi',
      check_updates: 'Cerca aggiornamenti',
    },

    pl: {
      rec_label: 'Nagrywanie', rec_status: 'Nagrywanie', rec_paused: 'Pauza', rec_stop: 'Stop', dia_one: 'slajd', dia_many: 'slajdów', dia_badge: 'Slajd',
      new_recording: 'Nowe nagranie', library: 'Biblioteka', this_manual: 'Ten poradnik', add_note: '+ Notatka',
      cover_page: 'Okładka', continue_recording: 'Kontynuuj', settings: 'Ustawienia', light: 'Jasny', dark: 'Ciemny',
      saved: 'Zapisano', saving: 'Zapisywanie…', mode_slide: 'Slajd', mode_document: 'Dokument',
      photo_check_btn: 'Sprawdź zdjęcia', photo_check: 'Sprawdź zdjęcia', recognize_btn: 'Rozpoznaj przycisk',
      export: 'Eksportuj', manuals: 'Poradniki', import_manual: 'Importuj poradnik…', empty_manual: '+ Pusty poradnik',
      tool_focus: 'Fokus', tool_box: 'Ramka', tool_blur: 'Rozmyj', replace_photo: 'Zmień obraz',
      prev: 'Poprzedni', next: 'Następny',
      export_title: 'Eksportuj', tab_templates: 'Szablony', tab_general: 'Ogólne i Nagrywanie', tab_updates: 'Aktualizacje',
      language_label: 'Język aplikacji', language_auto: 'Automatyczny (język systemu)',
      export_settings: 'Eksportuj ustawienia', import_settings: 'Importuj…', cancel: 'Anuluj', save_close: 'Zapisz i zamknij',
      check_updates: 'Sprawdź aktualizacje',
    },

    tr: {
      rec_label: 'Kayıt', rec_status: 'Kayıt', rec_paused: 'Duraklatıldı', rec_stop: 'Durdur', dia_one: 'slayt', dia_many: 'slayt', dia_badge: 'Slayt',
      new_recording: 'Yeni kayıt', library: 'Kitaplık', this_manual: 'Bu kılavuz', add_note: '+ Not',
      cover_page: 'Kapak', continue_recording: 'Kayda devam et', settings: 'Ayarlar', light: 'Açık', dark: 'Koyu',
      saved: 'Kaydedildi', saving: 'Kaydediliyor…', mode_slide: 'Slayt', mode_document: 'Belge',
      photo_check_btn: 'Fotoğraf kontrolü', photo_check: 'Fotoğraf kontrolü', recognize_btn: 'Düğmeyi tanı',
      export: 'Dışa Aktar', manuals: 'Kılavuzlar', import_manual: 'Kılavuz içe aktar…', empty_manual: '+ Boş kılavuz',
      tool_focus: 'Odak', tool_box: 'Çerçeve', tool_blur: 'Bulanıklaştır', replace_photo: 'Görseli değiştir',
      prev: 'Önceki', next: 'Sonraki',
      export_title: 'Dışa Aktar', tab_templates: 'Şablonlar', tab_general: 'Genel ve Kayıt', tab_updates: 'Güncellemeler',
      language_label: 'Uygulama dili', language_auto: 'Otomatik (sistem dili)',
      export_settings: 'Ayarları dışa aktar', import_settings: 'İçe aktar…', cancel: 'İptal', save_close: 'Kaydet ve Kapat',
      check_updates: 'Güncellemeleri denetle',
    },

    ru: {
      rec_label: 'Запись', rec_status: 'Запись', rec_paused: 'Пауза', rec_stop: 'Стоп', dia_one: 'слайд', dia_many: 'слайдов', dia_badge: 'Слайд',
      new_recording: 'Новая запись', library: 'Библиотека', this_manual: 'Это руководство', add_note: '+ Заметка',
      cover_page: 'Обложка', continue_recording: 'Продолжить запись', settings: 'Настройки', light: 'Светлая', dark: 'Тёмная',
      saved: 'Сохранено', saving: 'Сохранение…', mode_slide: 'Слайд', mode_document: 'Документ',
      photo_check_btn: 'Проверка снимков', photo_check: 'Проверка снимков', recognize_btn: 'Распознать кнопку',
      export: 'Экспорт', manuals: 'Руководства', import_manual: 'Импорт руководства…', empty_manual: '+ Пустое руководство',
      tool_focus: 'Фокус', tool_box: 'Рамка', tool_blur: 'Размытие', replace_photo: 'Заменить фото',
      prev: 'Назад', next: 'Далее',
      export_title: 'Экспорт', tab_templates: 'Шаблоны', tab_general: 'Общие и Запись', tab_updates: 'Обновления',
      language_label: 'Язык приложения', language_auto: 'Автоматически (язык системы)',
      export_settings: 'Экспорт настроек', import_settings: 'Импорт…', cancel: 'Отмена', save_close: 'Сохранить и закрыть',
      check_updates: 'Проверить обновления',
    },

    uk: {
      rec_label: 'Запис', rec_status: 'Запис', rec_paused: 'Пауза', rec_stop: 'Стоп', dia_one: 'слайд', dia_many: 'слайдів', dia_badge: 'Слайд',
      new_recording: 'Новий запис', library: 'Бібліотека', this_manual: 'Цей посібник', add_note: '+ Нотатка',
      cover_page: 'Обкладинка', continue_recording: 'Продовжити запис', settings: 'Налаштування', light: 'Світла', dark: 'Темна',
      saved: 'Збережено', saving: 'Збереження…', mode_slide: 'Слайд', mode_document: 'Документ',
      photo_check_btn: 'Перевірка знімків', photo_check: 'Перевірка знімків', recognize_btn: 'Розпізнати кнопку',
      export: 'Експорт', manuals: 'Посібники', import_manual: 'Імпортувати посібник…', empty_manual: '+ Порожній посібник',
      tool_focus: 'Фокус', tool_box: 'Рамка', tool_blur: 'Розмиття', replace_photo: 'Замінити фото',
      prev: 'Назад', next: 'Далі',
      export_title: 'Експорт', tab_templates: 'Шаблони', tab_general: 'Загальні та Запис', tab_updates: 'Оновлення',
      language_label: 'Мова додатку', language_auto: 'Автоматично (мова системи)',
      export_settings: 'Експорт налаштувань', import_settings: 'Імпорт…', cancel: 'Скасувати', save_close: 'Зберегти й закрити',
      check_updates: 'Перевірити оновлення',
    },

    ar: {
      rec_label: 'تسجيل', rec_status: 'تسجيل', rec_paused: 'متوقف مؤقتًا', rec_stop: 'إيقاف', dia_one: 'شريحة', dia_many: 'شرائح', dia_badge: 'شريحة',
      new_recording: 'تسجيل جديد', library: 'المكتبة', this_manual: 'هذا الدليل', add_note: '+ ملاحظة',
      cover_page: 'الغلاف', continue_recording: 'متابعة التسجيل', settings: 'الإعدادات', light: 'فاتح', dark: 'داكن',
      saved: 'تم الحفظ', saving: 'جارٍ الحفظ…', mode_slide: 'شريحة', mode_document: 'مستند',
      photo_check_btn: 'فحص الصور', photo_check: 'فحص الصور', recognize_btn: 'التعرف على الزر',
      export: 'تصدير', manuals: 'الأدلة', import_manual: 'استيراد دليل…', empty_manual: '+ دليل فارغ',
      tool_focus: 'تركيز', tool_box: 'إطار', tool_blur: 'تمويه', replace_photo: 'استبدال الصورة',
      prev: 'السابق', next: 'التالي',
      export_title: 'تصدير', tab_templates: 'القوالب', tab_general: 'عام والتسجيل', tab_updates: 'التحديثات',
      language_label: 'لغة التطبيق', language_auto: 'تلقائي (لغة النظام)',
      export_settings: 'تصدير الإعدادات', import_settings: 'استيراد…', cancel: 'إلغاء', save_close: 'حفظ وإغلاق',
      check_updates: 'التحقق من التحديثات',
    },

    hi: {
      rec_label: 'रिकॉर्डिंग', rec_status: 'रिकॉर्डिंग', rec_paused: 'रुका हुआ', rec_stop: 'रोकें', dia_one: 'स्लाइड', dia_many: 'स्लाइड्स', dia_badge: 'स्लाइड',
      new_recording: 'नई रिकॉर्डिंग', library: 'लाइब्रेरी', this_manual: 'यह गाइड', add_note: '+ नोट',
      cover_page: 'कवर पेज', continue_recording: 'रिकॉर्डिंग जारी रखें', settings: 'सेटिंग्स', light: 'लाइट', dark: 'डार्क',
      saved: 'सहेजा गया', saving: 'सहेज रहा है…', mode_slide: 'स्लाइड', mode_document: 'दस्तावेज़',
      photo_check_btn: 'फ़ोटो जांच', photo_check: 'फ़ोटो जांच', recognize_btn: 'बटन पहचानें',
      export: 'एक्सपोर्ट', manuals: 'गाइड्स', import_manual: 'गाइड इम्पोर्ट करें…', empty_manual: '+ खाली गाइड',
      tool_focus: 'फ़ोकस', tool_box: 'फ़्रेम', tool_blur: 'ब्लर', replace_photo: 'फ़ोटो बदलें',
      prev: 'पिछला', next: 'अगला',
      export_title: 'एक्सपोर्ट', tab_templates: 'टेम्पलेट्स', tab_general: 'सामान्य और रिकॉर्डिंग', tab_updates: 'अपडेट्स',
      language_label: 'ऐप की भाषा', language_auto: 'स्वचालित (सिस्टम भाषा)',
      export_settings: 'सेटिंग्स एक्सपोर्ट करें', import_settings: 'इम्पोर्ट…', cancel: 'रद्द करें', save_close: 'सहेजें और बंद करें',
      check_updates: 'अपडेट जांचें',
    },

    zh: {
      rec_label: '录制中', rec_status: '录制中', rec_paused: '已暂停', rec_stop: '停止', dia_one: '页', dia_many: '页', dia_badge: '幻灯片',
      new_recording: '新建录制', library: '文档库', this_manual: '当前指南', add_note: '+ 备注',
      cover_page: '封面', continue_recording: '继续录制', settings: '设置', light: '浅色', dark: '深色',
      saved: '已保存', saving: '正在保存…', mode_slide: '单页', mode_document: '全文',
      photo_check_btn: '截图检查', photo_check: '截图检查', recognize_btn: '识别按钮',
      export: '导出', manuals: '指南列表', import_manual: '导入指南…', empty_manual: '+ 空白指南',
      tool_focus: '聚焦', tool_box: '高亮框', tool_blur: '模糊打码', replace_photo: '替换图片',
      prev: '上一页', next: '下一页',
      export_title: '导出', tab_templates: '模板', tab_general: '通用与录制', tab_updates: '更新',
      language_label: '界面语言', language_auto: '自动（跟随系统语言）',
      export_settings: '导出设置', import_settings: '导入…', cancel: '取消', save_close: '保存并关闭',
      check_updates: '检查更新',
    },

    ja: {
      rec_label: '録画中', rec_status: '録画中', rec_paused: '一時停止', rec_stop: '停止', dia_one: 'スライド', dia_many: 'スライド', dia_badge: 'スライド',
      new_recording: '新規録画', library: 'ライブラリ', this_manual: 'このマニュアル', add_note: '+ メモ',
      cover_page: '表紙', continue_recording: '続けて録画', settings: '設定', light: 'ライト', dark: 'ダーク',
      saved: '保存済み', saving: '保存中…', mode_slide: 'スライド', mode_document: 'ドキュメント',
      photo_check_btn: '画像チェック', photo_check: '画像チェック', recognize_btn: 'ボタン認識',
      export: 'エクスポート', manuals: 'マニュアル一覧', import_manual: 'マニュアルをインポート…', empty_manual: '+ 空のマニュアル',
      tool_focus: 'フォーカス', tool_box: '枠線', tool_blur: 'ぼかし', replace_photo: '画像を置換',
      prev: '前へ', next: '次へ',
      export_title: 'エクスポート', tab_templates: 'テンプレート', tab_general: '一般と録画', tab_updates: 'アップデート',
      language_label: 'アプリの言語', language_auto: '自動（システム言語）',
      export_settings: '設定をエクスポート', import_settings: 'インポート…', cancel: 'キャンセル', save_close: '保存して閉じる',
      check_updates: 'アップデートを確認',
    },

    ko: {
      rec_label: '녹화 중', rec_status: '녹화 중', rec_paused: '일시정지', rec_stop: '중지', dia_one: '슬라이드', dia_many: '슬라이드', dia_badge: '슬라이드',
      new_recording: '새 녹화', library: '라이브러리', this_manual: '현재 가이드', add_note: '+ 메모',
      cover_page: '표지', continue_recording: '이어 녹화', settings: '설정', light: '라이트', dark: '다크',
      saved: '저장됨', saving: '저장 중…', mode_slide: '슬라이드', mode_document: '문서',
      photo_check_btn: '스크린샷 검사', photo_check: '스크린샷 검사', recognize_btn: '버튼 인식',
      export: '내보내기', manuals: '가이드 목록', import_manual: '가이드 가져오기…', empty_manual: '+ 빈 가이드',
      tool_focus: '포커스', tool_box: '강조 테두리', tool_blur: '블러', replace_photo: '이미지 교체',
      prev: '이전', next: '다음',
      export_title: '내보내기', tab_templates: '템플릿', tab_general: '일반 및 녹화', tab_updates: '업데이트',
      language_label: '앱 언어', language_auto: '자동 (시스템 언어)',
      export_settings: '설정 내보내기', import_settings: '가져오기…', cancel: '취소', save_close: '저장 후 닫기',
      check_updates: '업데이트 확인',
    },

    id: {
      rec_label: 'Merekam', rec_status: 'Merekam', rec_paused: 'Jeda', rec_stop: 'Berhenti', dia_one: 'slide', dia_many: 'slide', dia_badge: 'Slide',
      new_recording: 'Rekaman baru', library: 'Pustaka', this_manual: 'Panduan ini', add_note: '+ Catatan',
      cover_page: 'Sampul', continue_recording: 'Lanjut merekam', settings: 'Pengaturan', light: 'Terang', dark: 'Gelap',
      saved: 'Tersimpan', saving: 'Menyimpan…', mode_slide: 'Slide', mode_document: 'Dokumen',
      photo_check_btn: 'Periksa foto', photo_check: 'Periksa foto', recognize_btn: 'Kenali tombol',
      export: 'Ekspor', manuals: 'Panduan', import_manual: 'Impor panduan…', empty_manual: '+ Panduan kosong',
      tool_focus: 'Fokus', tool_box: 'Bingkai', tool_blur: 'Buramkan', replace_photo: 'Ganti gambar',
      prev: 'Sebelumnya', next: 'Berikutnya',
      export_title: 'Ekspor', tab_templates: 'Templat', tab_general: 'Umum & Rekaman', tab_updates: 'Pembaruan',
      language_label: 'Bahasa aplikasi', language_auto: 'Otomatis (bahasa sistem)',
      export_settings: 'Ekspor pengaturan', import_settings: 'Impor…', cancel: 'Batal', save_close: 'Simpan & Tutup',
      check_updates: 'Periksa pembaruan',
    },

    vi: {
      rec_label: 'Đang ghi', rec_status: 'Đang ghi', rec_paused: 'Tạm dừng', rec_stop: 'Dừng', dia_one: 'trang', dia_many: 'trang', dia_badge: 'Trang',
      new_recording: 'Ghi mới', library: 'Thư viện', this_manual: 'Hướng dẫn này', add_note: '+ Ghi chú',
      cover_page: 'Trang bìa', continue_recording: 'Ghi tiếp', settings: 'Cài đặt', light: 'Sáng', dark: 'Tối',
      saved: 'Đã lưu', saving: 'Đang lưu…', mode_slide: 'Trang', mode_document: 'Tài liệu',
      photo_check_btn: 'Kiểm tra ảnh', photo_check: 'Kiểm tra ảnh', recognize_btn: 'Nhận diện nút',
      export: 'Xuất', manuals: 'Hướng dẫn', import_manual: 'Nhập hướng dẫn…', empty_manual: '+ Hướng dẫn trống',
      tool_focus: 'Tiêu điểm', tool_box: 'Khung', tool_blur: 'Làm mờ', replace_photo: 'Đổi ảnh',
      prev: 'Trước', next: 'Tiếp',
      export_title: 'Xuất', tab_templates: 'Mẫu', tab_general: 'Chung & Ghi hình', tab_updates: 'Cập nhật',
      language_label: 'Ngôn ngữ ứng dụng', language_auto: 'Tự động (ngôn ngữ hệ thống)',
      export_settings: 'Xuất cài đặt', import_settings: 'Nhập…', cancel: 'Hủy', save_close: 'Lưu & Đóng',
      check_updates: 'Kiểm tra cập nhật',
    },

    sv: {
      rec_label: 'Spelar in', rec_status: 'Spelar in', rec_paused: 'Pausad', rec_stop: 'Stoppa', dia_one: 'bild', dia_many: 'bilder', dia_badge: 'Bild',
      new_recording: 'Ny inspelning', library: 'Bibliotek', this_manual: 'Denna guide', add_note: '+ Anteckning',
      cover_page: 'Framsida', continue_recording: 'Fortsätt spela in', settings: 'Inställningar', light: 'Ljus', dark: 'Mörk',
      saved: 'Sparad', saving: 'Sparar…', mode_slide: 'Bild', mode_document: 'Dokument',
      photo_check_btn: 'Bildkontroll', photo_check: 'Bildkontroll', recognize_btn: 'Läs knapp',
      export: 'Exportera', manuals: 'Guider', import_manual: 'Importera guide…', empty_manual: '+ Tom guide',
      tool_focus: 'Fokus', tool_box: 'Ram', tool_blur: 'Sudda', replace_photo: 'Byt bild',
      prev: 'Föregående', next: 'Nästa',
      export_title: 'Exportera', tab_templates: 'Mallar', tab_general: 'Allmänt & Inspelning', tab_updates: 'Uppdateringar',
      language_label: 'Appspråk', language_auto: 'Automatiskt (systemspråk)',
      export_settings: 'Exportera inställningar', import_settings: 'Importera…', cancel: 'Avbryt', save_close: 'Spara & stäng',
      check_updates: 'Sök efter uppdateringar',
    },

    da: {
      rec_label: 'Optager', rec_status: 'Optager', rec_paused: 'Pause', rec_stop: 'Stop', dia_one: 'dias', dia_many: 'dias', dia_badge: 'Dias',
      new_recording: 'Ny optagelse', library: 'Bibliotek', this_manual: 'Denne vejledning', add_note: '+ Note',
      cover_page: 'Forside', continue_recording: 'Fortsæt optagelse', settings: 'Indstillinger', light: 'Lys', dark: 'Mørk',
      saved: 'Gemt', saving: 'Gemmer…', mode_slide: 'Dias', mode_document: 'Dokument',
      photo_check_btn: 'Billedtjek', photo_check: 'Billedtjek', recognize_btn: 'Genkend knap',
      export: 'Eksporter', manuals: 'Vejledninger', import_manual: 'Importer vejledning…', empty_manual: '+ Tom vejledning',
      tool_focus: 'Fokus', tool_box: 'Ramme', tool_blur: 'Slør', replace_photo: 'Skift billede',
      prev: 'Forrige', next: 'Næste',
      export_title: 'Eksporter', tab_templates: 'Skabeloner', tab_general: 'Generelt & Optagelse', tab_updates: 'Opdateringer',
      language_label: 'Appsprog', language_auto: 'Automatisk (systemsprog)',
      export_settings: 'Eksporter indstillinger', import_settings: 'Importer…', cancel: 'Annuller', save_close: 'Gem & luk',
      check_updates: 'Søg efter opdateringer',
    },
  };

  let activeLang = 'nl';

  function resolveLang(code) {
    const c = String(code || 'en').toLowerCase().split(/[-_]/)[0];
    return DICT[c] ? c : 'en';
  }

  function t(key, fallback) {
    const table = DICT[activeLang] || DICT.en;
    if (table && Object.prototype.hasOwnProperty.call(table, key)) return table[key];
    if (DICT.en && Object.prototype.hasOwnProperty.call(DICT.en, key)) return DICT.en[key];
    if (DICT.nl && Object.prototype.hasOwnProperty.call(DICT.nl, key)) return DICT.nl[key];
    return fallback !== undefined ? fallback : key;
  }

  function applyDomTranslations(langCode, detectedSysLang) {
    activeLang = resolveLang(langCode);
    const meta = LANG_META.find((m) => m.code === activeLang) || LANG_META[1];
    document.documentElement.lang = activeLang;
    document.documentElement.dir = meta.rtl ? 'rtl' : 'ltr';

    document.querySelectorAll('[data-i18n]').forEach((el) => {
      const k = el.getAttribute('data-i18n');
      if (k) el.textContent = t(k, el.textContent);
    });
    document.querySelectorAll('[data-i18n-placeholder]').forEach((el) => {
      const k = el.getAttribute('data-i18n-placeholder');
      if (k) el.setAttribute('placeholder', t(k, el.getAttribute('placeholder') || ''));
    });
    document.querySelectorAll('[data-i18n-title]').forEach((el) => {
      const k = el.getAttribute('data-i18n-title');
      if (k) el.setAttribute('title', t(k, el.getAttribute('title') || ''));
    });
    document.querySelectorAll('[data-i18n-aria-label]').forEach((el) => {
      const k = el.getAttribute('data-i18n-aria-label');
      if (k) el.setAttribute('aria-label', t(k, el.getAttribute('aria-label') || ''));
    });

    const autoOpt = document.querySelector('#setLanguage option[value="auto"]');
    if (autoOpt) {
      const sysMeta = LANG_META.find((m) => m.code === resolveLang(detectedSysLang || activeLang));
      autoOpt.textContent = sysMeta
        ? `${t('language_auto')} (${sysMeta.native})`
        : t('language_auto');
    }

    // Force customizable <select><selectedcontent> controls to re-clone updated <option> labels
    document.querySelectorAll('select.craft-select').forEach((sel) => {
      const idx = sel.selectedIndex;
      if (idx >= 0) {
        sel.selectedIndex = -1;
        sel.selectedIndex = idx;
      }
    });
  }

  function populateLanguageSelect(selectEl, detectedSysLang) {
    if (!selectEl) return;
    const sysMeta = LANG_META.find((m) => m.code === resolveLang(detectedSysLang || activeLang));
    const autoText = sysMeta
      ? `${t('language_auto')} (${sysMeta.native})`
      : t('language_auto');
    if (selectEl.dataset.populated === '1' && selectEl.options.length === LANG_META.length + 1) {
      const autoOpt = selectEl.querySelector('option[value="auto"]');
      if (autoOpt) autoOpt.textContent = autoText;
      return;
    }
    const prev = selectEl.value || 'auto';
    selectEl.innerHTML = '<button><selectedcontent></selectedcontent></button>';
    const autoOpt = document.createElement('option');
    autoOpt.value = 'auto';
    autoOpt.textContent = autoText;
    selectEl.appendChild(autoOpt);

    LANG_META.forEach((m) => {
      const opt = document.createElement('option');
      opt.value = m.code;
      opt.textContent = m.native;
      selectEl.appendChild(opt);
    });
    selectEl.dataset.populated = '1';
    selectEl.value = prev;
  }

  function getLangMeta(code) {
    const norm = resolveLang(code);
    return LANG_META.find((m) => m.code === norm) || LANG_META[1];
  }

  function populateGuideLanguageSelect(selectEl) {
    if (!selectEl) return;
    if (selectEl.dataset.populated === '1' && selectEl.options.length === LANG_META.length) {
      return;
    }
    const prev = selectEl.value || 'en';
    selectEl.innerHTML = '<button><selectedcontent></selectedcontent></button>';
    LANG_META.forEach((m) => {
      const opt = document.createElement('option');
      opt.value = m.code;
      opt.textContent = `${m.native} (${m.code.toUpperCase()})`;
      selectEl.appendChild(opt);
    });
    selectEl.dataset.populated = '1';
    if (LANG_META.some((m) => m.code === prev)) {
      selectEl.value = prev;
    }
  }

  window.GS_I18N = {
    LANG_META,
    t,
    getLang: () => activeLang,
    getLangMeta,
    applyDomTranslations,
    populateLanguageSelect,
    populateGuideLanguageSelect,
  };
})();
