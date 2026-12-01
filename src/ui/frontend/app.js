/* ============================================================================
   GUIDESLIDE STUDIO 2.0 — 60fps Interactive Frontend Controller
   ============================================================================ */

const state = {
  project: null,
  projectDirName: '',
  settings: null,
  library: [],
  recording: false,
  paused: false,
  aiInstalled: false,
  aiInstalledPresets: [],

  view: 'editor', // 'library' | 'editor'
  selectedStepId: null,
  editingOverview: false,
  tool: 'move', // 'move' | 'blur'
  imgRev: 1,
  draggingStepId: null,
  blurDrag: null,
  pendingConfirm: null,
  lastRecordedLabel: '',
};

const KIND_LABELS = {
  LeftClick: 'Klik',
  RightClick: 'Rechtsklik',
  DoubleClick: 'Dubbelklik',
  TypeText: 'Typen',
  Shortcut: 'Sneltoets',
  ManualNote: 'Notitie',
};

function sendIpc(cmd, payload = {}) {
  if (window.ipc && window.ipc.postMessage) {
    window.ipc.postMessage(JSON.stringify({ cmd, payload }));
  }
}

/* --- Modern Web Guidance: Dialog Light-Dismiss & Top-Layer Exit Fallback --- */
let supportsDisplayTransition;
function canTransitionDisplay() {
  if (supportsDisplayTransition !== undefined) return supportsDisplayTransition;
  if (!window.CSS?.supports?.('transition-behavior', 'allow-discrete') || !document.body) {
    return false;
  }
  const probe = document.createElement('div');
  probe.style.cssText = 'transition: display 1s allow-discrete !important; display: block;';
  document.body.appendChild(probe);
  getComputedStyle(probe).display;
  probe.style.display = 'none';
  supportsDisplayTransition = getComputedStyle(probe).display === 'block';
  probe.remove();
  return supportsDisplayTransition;
}

function supportsTopLayerExit() {
  return Boolean(window.CSS?.supports?.('overlay', 'auto') && canTransitionDisplay());
}

async function closeDialogAnimated(dialog) {
  if (!dialog || !dialog.open) return;
  if (!supportsTopLayerExit()) {
    dialog.setAttribute('data-closing', '');
    const anims = dialog.getAnimations({ subtree: true });
    if (anims.length > 0) {
      await Promise.race([
        Promise.allSettled(anims.map((a) => a.finished)),
        new Promise((r) => setTimeout(r, 400)),
      ]);
    }
    if (!dialog.hasAttribute('data-closing')) return;
    dialog.removeAttribute('data-closing');
  }
  dialog.close();
}

function wireDialogs() {
  document.querySelectorAll('dialog').forEach((dlg) => {
    dlg.addEventListener('cancel', (ev) => {
      ev.preventDefault();
      closeDialogAnimated(dlg);
    });
    if (!('closedBy' in HTMLDialogElement.prototype)) {
      dlg.addEventListener('click', (event) => {
        if (event.target !== dlg) return;
        const rect = dlg.getBoundingClientRect();
        const inside =
          rect.top <= event.clientY &&
          event.clientY <= rect.top + rect.height &&
          rect.left <= event.clientX &&
          event.clientX <= rect.left + rect.width;
        if (!inside) closeDialogAnimated(dlg);
      });
    }
  });

  document.querySelectorAll('[data-close-dialog]').forEach((btn) => {
    btn.addEventListener('click', () => {
      const dlg = document.getElementById(btn.dataset.closeDialog);
      closeDialogAnimated(dlg);
    });
  });
}

/* --- Rust -> JS Event Receiver --- */
window.__gs_receive = function (msg) {
  const { type, data } = msg;
  switch (type) {
    case 'state':
      state.project = data.project;
      state.projectDirName = data.project_dir_name;
      state.settings = data.settings;
      state.library = data.library || [];
      state.recording = Boolean(data.recording);
      state.paused = Boolean(data.paused);
      state.aiInstalled = Boolean(data.ai_installed);
      state.aiInstalledPresets = data.ai_installed_presets || [];
      state.imgRev++;
      ensureSelectionValid();
      applyBrandingAndTheme();
      renderAll();
      break;
    case 'library':
      state.library = data || [];
      renderLibrary();
      document.getElementById('libCountChip').textContent = state.library.length;
      break;
    case 'select_step':
      state.selectedStepId = data.id;
      state.editingOverview = false;
      renderEditor();
      break;
    case 'switch_view':
      state.view = data.view;
      renderViewVisibility();
      if (data.modal === 'export') {
        syncExportDialogValues();
        document.getElementById('exportDialog').showModal();
      } else if (data.modal === 'settings') {
        syncSettingsDialogValues();
        if (data.stab) {
          document.querySelectorAll('#settingsTabs .modal-tab').forEach((t) => {
            t.classList.toggle('active', t.dataset.stab === data.stab);
          });
          document.querySelectorAll('.stab-panel').forEach((p) => {
            p.hidden = p.id !== `stab-${data.stab}`;
          });
        }
        document.getElementById('settingsDialog').showModal();
      }
      break;
    case 'preview_recording_bar':
      state.recording = Boolean(data.active);
      state.paused = false;
      state.lastRecordedLabel = "Klik op '+ Nieuwe factuur' (FactuurPortaal)";
      renderAll();
      break;
    case 'force_theme':
      if (state.settings) {
        state.settings.dark_mode = Boolean(data.dark);
        applyBrandingAndTheme();
      }
      break;
    case 'recorded_step':
      state.lastRecordedLabel = data.label || '';
      document.getElementById('recLast').textContent = state.lastRecordedLabel;
      break;
    case 'progress':
      showProgress(data.progress, data.text);
      break;
    case 'export_done':
      hideProgress();
      showToast('success', `${data.label} opgeslagen`, data.path, [
        { label: 'Open bestand', onClick: () => sendIpc('open_path', { path: data.path }) },
        { label: 'Open map', onClick: () => sendIpc('open_path', { path: data.folder }) },
      ]);
      break;
    case 'ai_install_done':
      hideProgress();
      showToast('success', 'Lokale AI klaar!', data.message);
      break;
    case 'ollama_models':
      hideProgress();
      renderOllamaChips(data.models || []);
      break;
    case 'toast':
      hideProgress();
      showToast(data.kind || 'info', data.title || '', data.message || '');
      break;
    case 'error':
      hideProgress();
      showToast('error', 'Melding', data.message || 'Er ging iets mis.');
      break;
  }
};

function ensureSelectionValid() {
  const steps = state.project?.steps || [];
  if (steps.length === 0) {
    state.selectedStepId = null;
    return;
  }
  if (!state.selectedStepId || !steps.some((s) => s.id === state.selectedStepId)) {
    state.selectedStepId = steps[0].id;
  }
}

function getSelectedStep() {
  if (!state.project || !state.selectedStepId) return null;
  const idx = state.project.steps.findIndex((s) => s.id === state.selectedStepId);
  if (idx < 0) return null;
  return { step: state.project.steps[idx], idx };
}

function applyBrandingAndTheme() {
  if (!state.settings) return;
  const root = document.documentElement;
  root.dataset.theme = state.settings.dark_mode ? 'dark' : 'light';
  const [r, g, b] = state.settings.branding.accent_color || [37, 99, 235];
  root.style.setProperty('--accent-r', r);
  root.style.setProperty('--accent-g', g);
  root.style.setProperty('--accent-b', b);

  document.getElementById('iconSun').toggleAttribute('hidden', !state.settings.dark_mode);
  document.getElementById('iconMoon').toggleAttribute('hidden', Boolean(state.settings.dark_mode));
  const lbl = document.getElementById('themeToggleLabel');
  if (lbl) lbl.textContent = state.settings.dark_mode ? 'Licht' : 'Donker';
}

function renderAll() {
  // Toggle frameless recorder mode vs full Studio
  document.body.classList.toggle('recording-mode', state.recording);
  document.getElementById('recorderPill').hidden = !state.recording;
  document.getElementById('studioShell').hidden = state.recording;

  if (state.recording) {
    renderRecorderPill();
    return;
  }

  // Header state
  const titleInput = document.getElementById('headerTitleInput');
  if (document.activeElement !== titleInput && state.project) {
    titleInput.value = state.project.title || '';
  }
  document.getElementById('libCountChip').textContent = state.library.length;

  // All-in-One AI Pill state
  const aiDot = document.getElementById('aiStatusDot');
  const aiLbl = document.getElementById('aiPrimaryLabel');
  const prov = state.settings?.ai?.provider;
  const aiReady = prov !== 'BuiltInLocal' || state.aiInstalled;
  aiDot.classList.toggle('ready', aiReady);
  aiLbl.textContent = aiReady ? 'Verbeter tekst' : 'Lokale AI ophalen';
  document.getElementById('libAiBanner').hidden = state.aiInstalled || prov !== 'BuiltInLocal';

  renderViewVisibility();
  renderLibrary();
  renderEditor();
  syncSettingsDialogValues();
  syncExportDialogValues();
}

function renderRecorderPill() {
  const count = state.project?.steps?.length || 0;
  document.getElementById('recCounter').textContent = `${count} ${count === 1 ? 'stap' : 'stappen'}`;
  document.getElementById('recDot').classList.toggle('paused', state.paused);
  document.getElementById('recLabel').textContent = state.paused ? 'PAUZE' : 'OPNAME';
  document.getElementById('iconPause').toggleAttribute('hidden', Boolean(state.paused));
  document.getElementById('iconResume').toggleAttribute('hidden', !state.paused);
  if (state.lastRecordedLabel) {
    document.getElementById('recLast').textContent = state.lastRecordedLabel;
  }
}

function renderViewVisibility() {
  const isLib = state.view === 'library';
  document.getElementById('libraryView').hidden = !isLib;
  document.getElementById('editorView').hidden = isLib;
  document.getElementById('navLibrary').classList.toggle('active', isLib);
  document.getElementById('navEditor').classList.toggle('active', !isLib);
  document.getElementById('headerTitleInput').hidden = isLib;
}

/* --- LIBRARY RENDERING --- */
function renderLibrary() {
  const grid = document.getElementById('libraryGrid');
  const q = (document.getElementById('libSearch').value || '').trim().toLowerCase();
  const list = state.library.filter(
    (item) =>
      !q ||
      item.title.toLowerCase().includes(q) ||
      (item.subtitle || '').toLowerCase().includes(q)
  );

  grid.innerHTML = '';
  if (list.length === 0) {
    grid.innerHTML = `<div class="muted-text" style="grid-column:1/-1;padding:32px;text-align:center">Geen handleidingen gevonden. Klik op <strong>Nieuwe opname</strong> om te beginnen!</div>`;
    return;
  }

  for (const item of list) {
    const isCurrent = item.dir_name === state.projectDirName;
    const card = document.createElement('article');
    card.className = 'guide-card' + (isCurrent ? ' current' : '');

    const coverHtml = item.has_cover
      ? `<img src="/api/cover/${encodeURIComponent(item.dir_name)}?v=${state.imgRev}" alt="">`
      : `<div class="guide-cover-placeholder">
          <svg width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.6"><rect x="3" y="3" width="18" height="18" rx="3"/><circle cx="12" cy="12" r="3"/></svg>
          <span>Nog geen screenshots</span>
        </div>`;

    card.innerHTML = `
      <div class="guide-cover">
        ${coverHtml}
        <span class="guide-step-pill">${item.step_count} ${item.step_count === 1 ? 'stap' : 'stappen'}</span>
      </div>
      <div class="guide-card-body">
        <div class="guide-card-title"></div>
        <div class="guide-card-meta">Bijgewerkt: ${escapeHtml(item.updated_label)}</div>
      </div>
      <div class="guide-card-foot">
        <button type="button" class="btn btn-ink" style="height:28px;padding:0 11px;font-size:12px" data-open>Openen</button>
        <div style="display:flex;gap:4px">
          <button type="button" class="step-icon-btn" data-dup title="Dupliceren">
            <svg width="13" height="13" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round"><rect x="9" y="9" width="13" height="13" rx="2"/><path d="M5 15H4a2 2 0 0 1-2-2V4a2 2 0 0 1 2-2h9a2 2 0 0 1 2 2v1"/></svg>
          </button>
          <button type="button" class="step-icon-btn del" data-del title="Verwijderen">
            <svg width="13" height="13" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round"><path d="M3 6h18"/><path d="M19 6v14c0 1-1 2-2 2H7c-1 0-2-1-2-2V6"/><path d="M8 6V4c0-1 1-2 2-2h4c1 0 2 1 2 2v2"/></svg>
          </button>
        </div>
      </div>
    `;

    card.querySelector('.guide-card-title').textContent = item.title;
    const openFn = () => sendIpc('open_library_guide', { dir_name: item.dir_name });
    card.querySelector('.guide-cover').addEventListener('click', openFn);
    card.querySelector('.guide-card-title').addEventListener('click', openFn);
    card.querySelector('[data-open]').addEventListener('click', openFn);
    card.querySelector('[data-dup]').addEventListener('click', () =>
      sendIpc('duplicate_library_guide', { dir_name: item.dir_name })
    );
    card.querySelector('[data-del]').addEventListener('click', () => {
      openConfirm(
        'Handleiding verwijderen?',
        `Weet je zeker dat je "${item.title}" definitief uit je bibliotheek wilt verwijderen?`,
        'Definitief verwijderen',
        () => sendIpc('delete_library_guide', { dir_name: item.dir_name })
      );
    });

    grid.appendChild(card);
  }
}

/* --- EDITOR RENDERING --- */
function renderEditor() {
  if (!state.project) return;
  const steps = state.project.steps || [];

  document.getElementById('sidebarGuideTitle').textContent = state.project.title || 'Naamloze handleiding';
  document.getElementById('sidebarGuideMeta').textContent = `${steps.length} ${steps.length === 1 ? 'stap' : 'stappen'}`;
  document.getElementById('stepCountLabel').textContent = steps.length;
  document.getElementById('btnSelectOverview').classList.toggle('active', state.editingOverview);
  document.getElementById('btnClearAll').disabled = steps.length === 0;

  renderStepList(steps);
  renderStage(steps);
  renderInspector(steps);
}

function renderStepList(steps) {
  const listEl = document.getElementById('stepList');
  listEl.innerHTML = '';

  if (steps.length === 0) {
    listEl.innerHTML = `<div class="muted-text" style="padding:20px 10px;text-align:center;font-size:12px">Nog geen stappen.<br>Klik op <strong>Opnemen</strong> of <strong>+ Notitie</strong>.</div>`;
    return;
  }

  steps.forEach((step, idx) => {
    const active = !state.editingOverview && step.id === state.selectedStepId;
    const card = document.createElement('div');
    card.className = 'step-card' + (active ? ' active' : '') + (step.flagged_misclick ? ' flagged' : '');
    card.draggable = true;
    card.dataset.id = step.id;

    const hasShot = Boolean(step.screenshot_file);
    const thumbInner = hasShot
      ? `<img src="/api/shot/${step.id}?thumb=1&v=${state.imgRev}" alt="" loading="lazy">` +
        (step.show_click_indicator && step.click_pos
          ? `<span class="step-thumb-dot" style="left:${step.click_pos[0] * 100}%;top:${step.click_pos[1] * 100}%"></span>`
          : '')
      : `<svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" style="color:var(--text-muted)"><path d="M14 2H6a2 2 0 0 0-2 2v16a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2V8z"/><polyline points="14 2 14 8 20 8"/></svg>`;

    card.innerHTML = `
      <div class="step-card-top">
        <div class="step-thumb-wrap">
          ${thumbInner}
          <span class="step-num-badge">${idx + 1}</span>
        </div>
        <div class="step-card-info">
          <div class="step-card-title"></div>
          <div class="step-card-tags">
            <span class="kind-tag">${KIND_LABELS[step.kind] || step.kind}</span>
            ${step.blur_rects && step.blur_rects.length ? `<span class="blur-tag">${step.blur_rects.length} blur</span>` : ''}
            ${step.flagged_misclick ? `<span class="warn-tag">Mis-klik?</span>` : ''}
          </div>
        </div>
      </div>
      <div class="step-card-actions">
        <div class="step-move-btns">
          <button type="button" class="step-icon-btn" data-up ${idx === 0 ? 'disabled' : ''} title="Stap omhoog">
            <svg width="13" height="13" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.2" stroke-linecap="round" stroke-linejoin="round"><polyline points="18 15 12 9 6 15"/></svg>
          </button>
          <button type="button" class="step-icon-btn" data-down ${idx === steps.length - 1 ? 'disabled' : ''} title="Stap omlaag">
            <svg width="13" height="13" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.2" stroke-linecap="round" stroke-linejoin="round"><polyline points="6 9 12 15 18 9"/></svg>
          </button>
          <button type="button" class="step-icon-btn" data-dup title="Dupliceer stap">
            <svg width="13" height="13" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round"><rect x="9" y="9" width="13" height="13" rx="2"/><path d="M5 15H4a2 2 0 0 1-2-2V4a2 2 0 0 1 2-2h9a2 2 0 0 1 2 2v1"/></svg>
          </button>
        </div>
        <button type="button" class="step-icon-btn del" data-del title="Verwijder stap">
          <svg width="13" height="13" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round"><path d="M3 6h18"/><path d="M19 6v14c0 1-1 2-2 2H7c-1 0-2-1-2-2V6"/><path d="M8 6V4c0-1 1-2 2-2h4c1 0 2 1 2 2v2"/></svg>
        </button>
      </div>
    `;

    card.querySelector('.step-card-title').textContent = step.title || `Stap ${idx + 1}`;

    card.addEventListener('click', (e) => {
      if (e.target.closest('button')) return;
      state.selectedStepId = step.id;
      state.editingOverview = false;
      renderEditor();
    });

    card.querySelector('[data-up]').addEventListener('click', () => moveStep(idx, idx - 1));
    card.querySelector('[data-down]').addEventListener('click', () => moveStep(idx, idx + 1));
    card.querySelector('[data-dup]').addEventListener('click', () => sendIpc('duplicate_step', { id: step.id }));
    card.querySelector('[data-del]').addEventListener('click', () => sendIpc('delete_step', { id: step.id }));

    // Drag & Drop reordering
    card.addEventListener('dragstart', (e) => {
      state.draggingStepId = step.id;
      card.classList.add('dragging');
      e.dataTransfer.effectAllowed = 'move';
    });
    card.addEventListener('dragend', () => {
      state.draggingStepId = null;
      listEl.querySelectorAll('.step-card').forEach((c) => c.classList.remove('dragging', 'drag-over'));
    });
    card.addEventListener('dragover', (e) => {
      e.preventDefault();
      if (state.draggingStepId && state.draggingStepId !== step.id) {
        card.classList.add('drag-over');
      }
    });
    card.addEventListener('dragleave', () => card.classList.remove('drag-over'));
    card.addEventListener('drop', (e) => {
      e.preventDefault();
      card.classList.remove('drag-over');
      if (!state.draggingStepId || state.draggingStepId === step.id) return;
      const fromIdx = steps.findIndex((s) => s.id === state.draggingStepId);
      const toIdx = steps.findIndex((s) => s.id === step.id);
      if (fromIdx >= 0 && toIdx >= 0) moveStep(fromIdx, toIdx);
    });

    listEl.appendChild(card);
  });
}

function moveStep(fromIdx, toIdx) {
  const steps = state.project?.steps || [];
  if (toIdx < 0 || toIdx >= steps.length) return;
  const ids = steps.map((s) => s.id);
  const [moved] = ids.splice(fromIdx, 1);
  ids.splice(toIdx, 0, moved);
  sendIpc('reorder_steps', { ids });
}

/* --- STAGE RENDERING & 60FPS INTERACTIVE CROP/CLICK/BLUR --- */
function computeNormalizedCrop(step) {
  if (step.crop_mode === 'ActiveWindow' && step.ui_info?.window_rect) {
    const w = step.ui_info.window_rect;
    if (w.w > 0.1 && w.h > 0.1) {
      // Keep uniform zoom scale so preview never stretches non-16:9 windows
      const side = Math.min(1.0, Math.max(w.w, w.h));
      const cx = w.x + w.w * 0.5;
      const cy = w.y + w.h * 0.5;
      return {
        x: Math.min(1 - side, Math.max(0, cx - side * 0.5)),
        y: Math.min(1 - side, Math.max(0, cy - side * 0.5)),
        w: side,
        h: side,
      };
    }
  }
  if (step.crop_mode === 'SmartZoom') {
    const zoom = Math.min(3.5, Math.max(1.0, step.zoom_level || 1.0));
    if (zoom > 1.02) {
      const cw = 1 / zoom;
      const ch = 1 / zoom;
      let cx = 0.5, cy = 0.5;
      if (step.click_pos) {
        [cx, cy] = step.click_pos;
      } else if (step.ui_info?.element_rect) {
        const er = step.ui_info.element_rect;
        cx = er.x + er.w * 0.5;
        cy = er.y + er.h * 0.5;
      }
      const x = Math.min(1 - cw, Math.max(0, cx - cw / 2));
      const y = Math.min(1 - ch, Math.max(0, cy - ch / 2));
      return { x, y, w: cw, h: ch };
    }
  }
  return { x: 0, y: 0, w: 1, h: 1 };
}

function renderStage(steps) {
  const emptyEl = document.getElementById('emptyStage');
  const ovEl = document.getElementById('overviewStageCard');
  const noteEl = document.getElementById('noteStageCard');
  const shotEl = document.getElementById('shotViewport');
  const toolbar = document.getElementById('stageToolbar');
  const stepper = document.getElementById('stepperPill');

  emptyEl.hidden = true;
  ovEl.hidden = true;
  noteEl.hidden = true;
  shotEl.hidden = true;

  if (state.editingOverview) {
    toolbar.style.opacity = '0.35';
    toolbar.style.pointerEvents = 'none';
    ovEl.hidden = false;
    document.getElementById('ovBrandPill').textContent = (state.settings?.branding?.company_name || 'HANDLEIDING').toUpperCase();
    document.getElementById('ovPreviewTitle').textContent = state.project.title || 'Naamloze handleiding';
    document.getElementById('ovPreviewSub').textContent = state.project.subtitle || '';
    document.getElementById('ovPreviewIntro').textContent = state.project.introduction || '';
    document.getElementById('ovPreviewFooter').textContent = `${steps.length} stappen • Klaar voor PDF, PowerPoint, MP4 & HTML`;
    stepper.hidden = true;
    document.getElementById('stageHint').textContent = 'Bewerk de titel, ondertitel en inleiding in het rechterpaneel.';
    return;
  }

  const sel = getSelectedStep();
  if (!sel) {
    toolbar.style.opacity = '0.35';
    toolbar.style.pointerEvents = 'none';
    emptyEl.hidden = false;
    stepper.hidden = true;
    document.getElementById('stageHint').textContent = '';
    return;
  }

  const { step, idx } = sel;
  stepper.hidden = false;
  document.getElementById('stepperText').textContent = `${idx + 1} / ${steps.length}`;
  document.getElementById('btnPrevStep').disabled = idx === 0;
  document.getElementById('btnNextStep').disabled = idx === steps.length - 1;

  if (!step.screenshot_file) {
    toolbar.style.opacity = '0.35';
    toolbar.style.pointerEvents = 'none';
    noteEl.hidden = false;
    document.getElementById('notePreviewTitle').textContent = step.title;
    document.getElementById('notePreviewDesc').textContent = step.description;
    document.getElementById('stageHint').textContent = 'Tekst-tussenstap zonder screenshot.';
    return;
  }

  toolbar.style.opacity = '1';
  toolbar.style.pointerEvents = 'auto';
  shotEl.hidden = false;

  // Sync toolbar controls
  document.getElementById('toolMoveClick').classList.toggle('active', state.tool === 'move');
  document.getElementById('toolDrawBlur').classList.toggle('active', state.tool === 'blur');
  document.querySelectorAll('#cropGroup [data-crop]').forEach((b) => {
    b.classList.toggle('active', b.dataset.crop === step.crop_mode);
  });
  const zoomCtrl = document.getElementById('zoomControl');
  zoomCtrl.hidden = step.crop_mode !== 'SmartZoom';
  document.getElementById('zoomSlider').value = step.zoom_level || 1.55;
  document.getElementById('zoomVal').textContent = `${(step.zoom_level || 1.55).toFixed(2)}×`;

  const blurCount = (step.blur_rects || []).length;
  document.getElementById('btnClearBlurs').hidden = blurCount === 0;
  document.getElementById('blurCount').textContent = blurCount;

  document.getElementById('stageHint').textContent =
    state.tool === 'move'
      ? 'Klik ergens op de screenshot om het klik-cirkeltje direct te verplaatsen.'
      : 'Sleep een rechthoek over klantnamen, IBANs of gevoelige tekst om ze permanent te blurren.';

  // Update image source if changed
  const img = document.getElementById('stageImage');
  const nextSrc = `/api/shot/${step.id}?v=${state.imgRev}`;
  if (img.dataset.srcKey !== nextSrc) {
    img.dataset.srcKey = nextSrc;
    img.src = nextSrc;
  }

  applyStageOverlays(step, idx + 1);
}

function applyStageOverlays(step, stepNum) {
  const crop = computeNormalizedCrop(step);
  const img = document.getElementById('stageImage');

  // Visually zoom/pan the image cleanly inside .shot-crop-mask!
  const sx = 1 / crop.w;
  const sy = 1 / crop.h;
  img.style.transform = `scale(${sx}, ${sy}) translate(${-crop.x * 100}%, ${-crop.y * 100}%)`;

  const mapPt = (nx, ny) => [
    (nx - crop.x) / crop.w,
    (ny - crop.y) / crop.h,
  ];
  const mapRect = (r) => {
    const x0 = Math.max(0, Math.min(1, (r.x - crop.x) / crop.w));
    const y0 = Math.max(0, Math.min(1, (r.y - crop.y) / crop.h));
    const x1 = Math.max(0, Math.min(1, (r.x + r.w - crop.x) / crop.w));
    const y1 = Math.max(0, Math.min(1, (r.y + r.h - crop.y) / crop.h));
    if (x1 - x0 < 0.004 || y1 - y0 < 0.004) return null;
    return { x: x0, y: y0, w: x1 - x0, h: y1 - y0 };
  };

  // Element highlight box
  const hl = document.getElementById('elementHighlight');
  const er = step.show_element_highlight && step.ui_info?.element_rect ? mapRect(step.ui_info.element_rect) : null;
  if (er) {
    hl.hidden = false;
    hl.style.left = `${er.x * 100}%`;
    hl.style.top = `${er.y * 100}%`;
    hl.style.width = `${er.w * 100}%`;
    hl.style.height = `${er.h * 100}%`;
  } else {
    hl.hidden = true;
  }

  // Click circle + auto-flipping badge (NEVER clipped at top/right!)
  const marker = document.getElementById('clickMarker');
  const badge = document.getElementById('clickBadge');
  if (step.show_click_indicator && step.click_pos) {
    const [mx, my] = mapPt(step.click_pos[0], step.click_pos[1]);
    const cx = Math.min(0.98, Math.max(0.02, mx));
    const cy = Math.min(0.98, Math.max(0.02, my));
    marker.hidden = false;
    marker.style.left = `${cx * 100}%`;
    marker.style.top = `${cy * 100}%`;
    badge.hidden = !state.settings?.branding?.show_step_numbers;
    badge.textContent = stepNum;
    badge.classList.toggle('flip-bottom', cy < 0.14);
    badge.classList.toggle('flip-left', cx > 0.88);
  } else {
    marker.hidden = true;
  }

  // Interactive blur boxes (shown with delete X in blur tool mode)
  const blurLayer = document.getElementById('blurLayer');
  blurLayer.innerHTML = '';
  if (state.tool === 'blur' && step.blur_rects) {
    step.blur_rects.forEach((br, bi) => {
      const m = mapRect(br);
      if (!m) return;
      const box = document.createElement('div');
      box.className = 'blur-box';
      box.style.left = `${m.x * 100}%`;
      box.style.top = `${m.y * 100}%`;
      box.style.width = `${m.w * 100}%`;
      box.style.height = `${m.h * 100}%`;
      const del = document.createElement('button');
      del.type = 'button';
      del.className = 'blur-box-del';
      del.textContent = '×';
      del.title = 'Verwijder deze blur';
      del.addEventListener('click', (ev) => {
        ev.stopPropagation();
        const next = step.blur_rects.filter((_, idx) => idx !== bi);
        step.blur_rects = next;
        sendIpc('update_step', { id: step.id, blur_rects: next });
      });
      box.appendChild(del);
      blurLayer.appendChild(box);
    });
  }
}

/* --- RIGHT INSPECTOR --- */
function renderInspector() {
  const ovInsp = document.getElementById('overviewInspector');
  const stInsp = document.getElementById('stepInspector');

  if (state.editingOverview) {
    ovInsp.hidden = false;
    stInsp.hidden = true;
    setValSafe('ovTitleInput', state.project.title || '');
    setValSafe('ovSubInput', state.project.subtitle || '');
    setValSafe('ovIntroInput', state.project.introduction || '');
    return;
  }

  ovInsp.hidden = true;
  const sel = getSelectedStep();
  if (!sel) {
    stInsp.hidden = true;
    return;
  }
  stInsp.hidden = false;
  const { step, idx } = sel;

  document.getElementById('inspStepNum').textContent = idx + 1;
  document.getElementById('inspStepHeading').textContent = `Stap ${idx + 1}`;
  document.getElementById('inspKind').value = step.kind;
  document.getElementById('misclickAlert').hidden = !step.flagged_misclick;

  setValSafe('inspTitle', step.title || '');
  setValSafe('inspDesc', step.description || '');
  setValSafe('inspTip', step.tip || '');

  const showTyped = step.kind === 'TypeText' || step.kind === 'Shortcut' || Boolean(step.typed_text);
  document.getElementById('typedGroup').hidden = !showTyped;
  setValSafe('inspTyped', step.typed_text || '');
  document.getElementById('inspMaskTyped').checked = Boolean(step.mask_typed_text);

  document.getElementById('inspShowClick').checked = Boolean(step.show_click_indicator);
  document.getElementById('inspShowHighlight').checked = Boolean(step.show_element_highlight);
  document.getElementById('inspDuration').value = step.duration_secs || 4.0;
  document.getElementById('inspDurationVal').textContent = `${(step.duration_secs || 4.0).toFixed(1)}s`;

  document.getElementById('uiaApp').textContent = step.ui_info?.app_name || '—';
  document.getElementById('uiaName').textContent = step.ui_info?.name || '—';
  document.getElementById('uiaType').textContent = step.ui_info?.control_type || '—';
  document.getElementById('uiaPasswordBadge').hidden = !step.ui_info?.is_password;
  document.getElementById('btnVisionStep').disabled = !step.screenshot_file;
}

function setValSafe(id, value) {
  const el = document.getElementById(id);
  if (el && document.activeElement !== el) {
    el.value = value;
  }
}

/* --- SETTINGS & EXPORT DIALOG SYNC --- */
function syncSettingsDialogValues() {
  if (!state.settings) return;
  const s = state.settings;
  const prov = s.ai.provider === 'OllamaLocal' ? 'OllamaLocal' : 'BuiltInLocal';
  s.ai.provider = prov;

  document.querySelectorAll('#providerGrid .provider-card').forEach((btn) => {
    btn.classList.toggle('active', btn.dataset.provider === prov);
  });
  ['BuiltInLocal', 'OllamaLocal'].forEach((p) => {
    const el = document.getElementById(`panel${p}`);
    if (el) el.hidden = p !== prov;
  });

  document.querySelectorAll('input[name="builtinPreset"]').forEach((r) => {
    r.checked = r.value === s.ai.builtin_preset;
  });

  const installedCur = state.aiInstalledPresets.includes(s.ai.builtin_preset);
  const badge = document.getElementById('settingsAiBadge');
  badge.classList.toggle('ready', installedCur);
  badge.textContent = installedCur ? 'Gedownload & klaar (100% lokaal)' : 'Nog niet gedownload';
  document.getElementById('btnSettingsInstallAiText').textContent = installedCur
    ? 'Opnieuw controleren'
    : 'Download lokaal model (.gguf)';

  setValSafe('setOllamaUrl', s.ai.endpoint_url || 'http://localhost:11434');
  setValSafe('setOllamaModel', s.ai.model_name || 'gemma3:4b');
  setValSafe('setAiTone', s.ai.tone || '');

  setValSafe('setCompany', s.branding.company_name || 'Guideslide');
  const hex = rgbToHex(s.branding.accent_color);
  document.getElementById('setAccentCustom').value = hex;
  document.querySelectorAll('#accentSwatches .swatch').forEach((sw) => {
    sw.classList.toggle('active', sw.dataset.color.toLowerCase() === hex.toLowerCase());
  });
  document.getElementById('setIndicatorStyle').value = s.branding.indicator_style || 'CircleAndBadge';
  document.getElementById('setShowNumbers').checked = Boolean(s.branding.show_step_numbers);

  // Sync imported logo / template UI
  const hasLogo = Boolean(s.branding.logo_path);
  const hasTpl = Boolean(s.branding.docx_template_path);
  const srcName = s.branding.template_source_name;
  document.getElementById('brandLogoPreview').hidden = !hasLogo;
  if (hasLogo) {
    document.getElementById('brandLogoImg').src = `/api/brand/logo?v=${state.imgRev}`;
  }
  document.getElementById('btnSettingsClearBrand').hidden = !hasLogo && !hasTpl && !srcName;
  const tplBadge = document.getElementById('brandTemplateBadge');
  if (hasTpl && srcName) {
    tplBadge.hidden = false;
    tplBadge.textContent = `Word-sjabloon actief: ${srcName} (${s.branding.font_name || 'Segoe UI'}) — Word-exports worden direct hierin geplaatst!`;
  } else if (srcName) {
    tplBadge.hidden = false;
    tplBadge.textContent = `Huisstijl geïmporteerd uit: ${srcName}`;
  } else {
    tplBadge.hidden = true;
  }

  document.getElementById('setDefCrop').value = s.default_crop_mode || 'SmartZoom';
  document.getElementById('setDefZoom').value = s.default_zoom_level || 1.55;
  document.getElementById('setDefZoomVal').textContent = `${(s.default_zoom_level || 1.55).toFixed(2)}×`;
  document.getElementById('setDefDur').value = s.default_step_duration || 4.0;
  document.getElementById('setDefDurVal').textContent = `${(s.default_step_duration || 4.0).toFixed(1)}s`;
  document.getElementById('setAutoBlurPw').checked = Boolean(s.auto_blur_passwords);
  document.getElementById('setCaptureShortcuts').checked = Boolean(s.capture_shortcuts);
}

function syncExportDialogValues() {
  if (!state.settings) return;
  const mp4q = state.settings.mp4_quality || 'FullHd1080p';
  document.querySelectorAll('#mp4QualityCards .q-card').forEach((c) => {
    c.classList.toggle('active', c.dataset.mp4q === mp4q);
  });
  const iq = String(state.settings.export_image_quality || 92);
  document.querySelectorAll('#imgQualitySeg [data-imgq]').forEach((b) => {
    b.classList.toggle('active', b.dataset.imgq === iq);
  });
  const b = state.settings.branding || {};
  const statusEl = document.getElementById('exportTemplateStatus');
  const docxDesc = document.getElementById('docxCardDesc');
  if (b.docx_template_path && b.template_source_name) {
    statusEl.textContent = `Word-sjabloon actief: ${b.template_source_name}`;
    docxDesc.textContent = `Exporteert direct in jouw eigen sjabloon '${b.template_source_name}' met behoud van kop- en voettekst!`;
  } else if (b.template_source_name) {
    statusEl.textContent = `Huisstijl actief uit: ${b.template_source_name}`;
    docxDesc.textContent = 'Volledig bewerkbaar Word-bestand met genummerde stappen, screenshots & jouw huisstijl.';
  } else {
    statusEl.textContent = 'Standaard Guideslide opmaak actief';
    docxDesc.textContent = 'Volledig bewerkbaar Word-bestand met genummerde stappen, screenshots & eigen sjabloon-injectie.';
  }
}

function renderOllamaChips(models) {
  const wrap = document.getElementById('ollamaChips');
  wrap.innerHTML = '';
  if (!models.length) {
    wrap.innerHTML = '<span class="muted-text">Geen lokale Ollama-modellen gevonden.</span>';
    return;
  }
  for (const m of models) {
    const b = document.createElement('button');
    b.type = 'button';
    b.className = 'micro-btn';
    b.textContent = m;
    b.addEventListener('click', () => {
      document.getElementById('setOllamaModel').value = m;
      state.settings.ai.model_name = m;
    });
    wrap.appendChild(b);
  }
}

/* --- PROGRESS & TOASTS --- */
function showProgress(frac, text) {
  const pill = document.getElementById('progressPill');
  pill.hidden = false;
  document.getElementById('progressText').textContent = text || 'Bezig…';
  const pct = Math.round(Math.min(1, Math.max(0.03, frac || 0.1)) * 100);
  document.getElementById('progressBarFill').style.width = `${pct}%`;
  document.getElementById('progressPct').textContent = `${pct}%`;
}

function hideProgress() {
  document.getElementById('progressPill').hidden = true;
}

function showToast(kind, title, message, actions = []) {
  const stack = document.getElementById('toastStack');
  const el = document.createElement('div');
  el.className = `toast ${kind}`;
  el.innerHTML = `
    <div class="toast-title"></div>
    <div class="toast-msg"></div>
  `;
  el.querySelector('.toast-title').textContent = title;
  el.querySelector('.toast-msg').textContent = message;

  if (actions.length) {
    const row = document.createElement('div');
    row.className = 'toast-actions';
    actions.forEach((a) => {
      const b = document.createElement('button');
      b.type = 'button';
      b.className = 'micro-btn';
      b.textContent = a.label;
      b.addEventListener('click', a.onClick);
      row.appendChild(b);
    });
    el.appendChild(row);
  }

  stack.appendChild(el);
  setTimeout(() => el.remove(), actions.length ? 9000 : 4800);
}

function openConfirm(title, message, okText, onConfirm) {
  document.getElementById('confirmTitle').textContent = title;
  document.getElementById('confirmMessage').textContent = message;
  document.getElementById('btnConfirmOk').textContent = okText;
  state.pendingConfirm = onConfirm;
  document.getElementById('confirmDialog').showModal();
}

/* --- HELPERS --- */
function rgbToHex([r, g, b]) {
  return '#' + [r, g, b].map((v) => v.toString(16).padStart(2, '0')).join('');
}
function hexToRgb(hex) {
  const c = hex.replace('#', '');
  return [
    parseInt(c.slice(0, 2), 16) || 37,
    parseInt(c.slice(2, 4), 16) || 99,
    parseInt(c.slice(4, 6), 16) || 235,
  ];
}
function escapeHtml(s) {
  return String(s).replace(/&/g, '&amp;').replace(/</g, '&lt;').replace(/>/g, '&gt;');
}

function debounce(fn, ms) {
  let t;
  return (...args) => {
    clearTimeout(t);
    t = setTimeout(() => fn(...args), ms);
  };
}

/* --- EVENT WIRING --- */
function wireEvents() {
  wireDialogs();

  // Floating recorder controls
  document.getElementById('dragGrip').addEventListener('mousedown', () => sendIpc('drag_window'));
  document.getElementById('btnRecPause').addEventListener('click', () => sendIpc('toggle_pause'));
  document.getElementById('btnRecShot').addEventListener('click', () => sendIpc('manual_screenshot'));
  document.getElementById('btnRecStop').addEventListener('click', () => sendIpc('stop_recording'));

  // Top nav & actions
  document.getElementById('navLibrary').addEventListener('click', () => {
    state.view = 'library';
    renderViewVisibility();
    renderLibrary();
  });
  document.getElementById('navEditor').addEventListener('click', () => {
    state.view = 'editor';
    renderViewVisibility();
  });

  document.getElementById('btnRecord').addEventListener('click', () => sendIpc('start_recording', { new_guide: false }));
  document.getElementById('btnEmptyRecord').addEventListener('click', () => sendIpc('start_recording', { new_guide: false }));
  document.getElementById('btnEmptyDemo').addEventListener('click', () => sendIpc('load_demo_guide'));
  document.getElementById('btnSaveNow').addEventListener('click', () => sendIpc('save_now'));

  // Header title live edit
  const saveMetaDebounced = debounce(() => {
    if (!state.project) return;
    sendIpc('update_project_meta', {
      title: state.project.title,
      subtitle: state.project.subtitle,
      introduction: state.project.introduction,
    });
  }, 300);

  document.getElementById('headerTitleInput').addEventListener('input', (e) => {
    if (!state.project) return;
    state.project.title = e.target.value;
    document.getElementById('sidebarGuideTitle').textContent = e.target.value || 'Naamloze handleiding';
    document.getElementById('ovPreviewTitle').textContent = e.target.value || 'Naamloze handleiding';
    saveMetaDebounced();
  });

  // All-in-One AI primary button
  document.getElementById('btnAiPrimary').addEventListener('click', () => {
    if (state.settings?.ai?.provider === 'BuiltInLocal' && !state.aiInstalled) {
      sendIpc('install_builtin_ai', { preset: state.settings.ai.builtin_preset });
    } else {
      sendIpc('polish_ai');
    }
  });
  document.getElementById('btnBannerInstallAi').addEventListener('click', () => {
    sendIpc('install_builtin_ai', { preset: state.settings?.ai?.builtin_preset || 'Qwen05B' });
  });
  document.getElementById('btnOfflinePolish').addEventListener('click', () => sendIpc('smart_offline_polish'));

  // Theme toggle
  document.getElementById('btnThemeToggle').addEventListener('click', () => {
    if (!state.settings) return;
    state.settings.dark_mode = !state.settings.dark_mode;
    applyBrandingAndTheme();
    sendIpc('update_settings', state.settings);
  });

  // Modals open
  document.getElementById('btnOpenExport').addEventListener('click', () => {
    syncExportDialogValues();
    document.getElementById('exportDialog').showModal();
  });
  document.getElementById('btnOpenSettings').addEventListener('click', () => {
    syncSettingsDialogValues();
    document.getElementById('settingsDialog').showModal();
  });

  // Confirm modal OK
  document.getElementById('btnConfirmOk').addEventListener('click', () => {
    const fn = state.pendingConfirm;
    state.pendingConfirm = null;
    closeDialogAnimated(document.getElementById('confirmDialog'));
    if (fn) fn();
  });

  // Library actions
  document.getElementById('libSearch').addEventListener('input', renderLibrary);
  document.getElementById('btnLibNewRecord').addEventListener('click', () => sendIpc('start_recording', { new_guide: true }));
  document.getElementById('btnLibNewEmpty').addEventListener('click', () => sendIpc('create_new_guide', { title: 'Nieuwe handleiding' }));
  document.getElementById('btnLibLoadDemo').addEventListener('click', () => sendIpc('load_demo_guide'));
  document.getElementById('btnLibOpenFile').addEventListener('click', () => sendIpc('open_project_file'));

  // Sidebar actions
  document.getElementById('btnSelectOverview').addEventListener('click', () => {
    state.editingOverview = true;
    renderEditor();
  });
  document.getElementById('btnAddNote').addEventListener('click', () => sendIpc('add_note_step'));
  document.getElementById('btnClearAll').addEventListener('click', () => {
    const n = state.project?.steps?.length || 0;
    if (!n) return;
    openConfirm(
      'Alle stappen in één keer wissen?',
      `Alle ${n} stappen in "${state.project.title}" worden verwijderd. Daarna kun je direct opnieuw opnemen.`,
      'Ja, alles wissen',
      () => sendIpc('clear_all_steps')
    );
  });

  // Stage tools & crop
  document.getElementById('toolMoveClick').addEventListener('click', () => {
    state.tool = 'move';
    renderEditor();
  });
  document.getElementById('toolDrawBlur').addEventListener('click', () => {
    state.tool = 'blur';
    renderEditor();
  });

  document.querySelectorAll('#cropGroup [data-crop]').forEach((btn) => {
    btn.addEventListener('click', () => {
      const sel = getSelectedStep();
      if (!sel) return;
      sel.step.crop_mode = btn.dataset.crop;
      sendIpc('update_step', { id: sel.step.id, crop_mode: sel.step.crop_mode });
      renderStage(state.project.steps);
    });
  });

  document.getElementById('zoomSlider').addEventListener('input', (e) => {
    const sel = getSelectedStep();
    if (!sel) return;
    sel.step.zoom_level = parseFloat(e.target.value);
    document.getElementById('zoomVal').textContent = `${sel.step.zoom_level.toFixed(2)}×`;
    applyStageOverlays(sel.step, sel.idx + 1);
  });
  document.getElementById('zoomSlider').addEventListener('change', (e) => {
    const sel = getSelectedStep();
    if (!sel) return;
    sendIpc('update_step', { id: sel.step.id, zoom_level: parseFloat(e.target.value) });
  });

  document.getElementById('btnClearBlurs').addEventListener('click', () => {
    const sel = getSelectedStep();
    if (!sel) return;
    sel.step.blur_rects = [];
    sendIpc('update_step', { id: sel.step.id, blur_rects: [] });
  });

  // Stepper buttons
  document.getElementById('btnPrevStep').addEventListener('click', () => stepBy(-1));
  document.getElementById('btnNextStep').addEventListener('click', () => stepBy(1));

  // Interactive Screenshot Click & Drag-to-Blur!
  const mask = document.getElementById('shotCropMask');
  const dragBox = document.getElementById('dragBlurPreview');

  function screenToOrig(clientX, clientY, step) {
    const rect = mask.getBoundingClientRect();
    const u = Math.min(1, Math.max(0, (clientX - rect.left) / Math.max(1, rect.width)));
    const v = Math.min(1, Math.max(0, (clientY - rect.top) / Math.max(1, rect.height)));
    const crop = computeNormalizedCrop(step);
    return {
      u,
      v,
      ox: Math.min(1, Math.max(0, crop.x + u * crop.w)),
      oy: Math.min(1, Math.max(0, crop.y + v * crop.h)),
    };
  }

  mask.addEventListener('mousedown', (ev) => {
    if (ev.target.closest('.blur-box-del')) return;
    const sel = getSelectedStep();
    if (!sel || !sel.step.screenshot_file) return;
    const pt = screenToOrig(ev.clientX, ev.clientY, sel.step);

    if (state.tool === 'move') {
      sel.step.click_pos = [pt.ox, pt.oy];
      sel.step.show_click_indicator = true;
      applyStageOverlays(sel.step, sel.idx + 1);
      sendIpc('update_step', {
        id: sel.step.id,
        click_pos: [pt.ox, pt.oy],
        show_click_indicator: true,
      });
    } else if (state.tool === 'blur') {
      state.blurDrag = { start: pt, cur: pt };
      dragBox.hidden = false;
      updateDragPreview();
    }
  });

  window.addEventListener('mousemove', (ev) => {
    if (!state.blurDrag) return;
    const sel = getSelectedStep();
    if (!sel) return;
    state.blurDrag.cur = screenToOrig(ev.clientX, ev.clientY, sel.step);
    updateDragPreview();
  });

  window.addEventListener('mouseup', () => {
    if (!state.blurDrag) return;
    const { start, cur } = state.blurDrag;
    state.blurDrag = null;
    dragBox.hidden = true;
    const sel = getSelectedStep();
    if (!sel) return;
    const x = Math.min(start.ox, cur.ox);
    const y = Math.min(start.oy, cur.oy);
    const w = Math.abs(cur.ox - start.ox);
    const h = Math.abs(cur.oy - start.oy);
    if (w > 0.008 && h > 0.008) {
      const next = [...(sel.step.blur_rects || []), { x, y, w, h }];
      sel.step.blur_rects = next;
      sendIpc('update_step', { id: sel.step.id, blur_rects: next });
    }
  });

  function updateDragPreview() {
    const { start, cur } = state.blurDrag;
    const x = Math.min(start.u, cur.u);
    const y = Math.min(start.v, cur.v);
    const w = Math.abs(cur.u - start.u);
    const h = Math.abs(cur.v - start.v);
    dragBox.style.left = `${x * 100}%`;
    dragBox.style.top = `${y * 100}%`;
    dragBox.style.width = `${w * 100}%`;
    dragBox.style.height = `${h * 100}%`;
  }

  // Overview inspector fields
  ['ovTitleInput', 'ovSubInput', 'ovIntroInput'].forEach((id) => {
    document.getElementById(id).addEventListener('input', () => {
      if (!state.project) return;
      state.project.title = document.getElementById('ovTitleInput').value;
      state.project.subtitle = document.getElementById('ovSubInput').value;
      state.project.introduction = document.getElementById('ovIntroInput').value;
      document.getElementById('headerTitleInput').value = state.project.title;
      document.getElementById('sidebarGuideTitle').textContent = state.project.title;
      document.getElementById('ovPreviewTitle').textContent = state.project.title;
      document.getElementById('ovPreviewSub').textContent = state.project.subtitle;
      document.getElementById('ovPreviewIntro').textContent = state.project.introduction;
      saveMetaDebounced();
    });
  });

  // Step inspector fields (debounced auto-save!)
  const saveStepText = debounce((step) => {
    sendIpc('update_step', {
      id: step.id,
      title: step.title,
      description: step.description,
      tip: step.tip,
      typed_text: step.typed_text,
    });
  }, 260);

  document.getElementById('inspTitle').addEventListener('input', (e) => {
    const sel = getSelectedStep();
    if (!sel) return;
    sel.step.title = e.target.value;
    const cardTitle = document.querySelector(`.step-card[data-id="${sel.step.id}"] .step-card-title`);
    if (cardTitle) cardTitle.textContent = sel.step.title || `Stap ${sel.idx + 1}`;
    document.getElementById('notePreviewTitle').textContent = sel.step.title;
    saveStepText(sel.step);
  });
  document.getElementById('inspDesc').addEventListener('input', (e) => {
    const sel = getSelectedStep();
    if (!sel) return;
    sel.step.description = e.target.value;
    document.getElementById('notePreviewDesc').textContent = sel.step.description;
    saveStepText(sel.step);
  });
  document.getElementById('inspTip').addEventListener('input', (e) => {
    const sel = getSelectedStep();
    if (!sel) return;
    sel.step.tip = e.target.value;
    saveStepText(sel.step);
  });
  document.getElementById('inspTyped').addEventListener('input', (e) => {
    const sel = getSelectedStep();
    if (!sel) return;
    sel.step.typed_text = e.target.value || null;
    saveStepText(sel.step);
  });

  document.getElementById('inspKind').addEventListener('change', (e) => {
    const sel = getSelectedStep();
    if (!sel) return;
    sel.step.kind = e.target.value;
    sendIpc('update_step', { id: sel.step.id, kind: sel.step.kind });
    renderEditor();
  });
  document.getElementById('inspMaskTyped').addEventListener('change', (e) => {
    const sel = getSelectedStep();
    if (!sel) return;
    sel.step.mask_typed_text = e.target.checked;
    sendIpc('update_step', { id: sel.step.id, mask_typed_text: sel.step.mask_typed_text });
  });
  document.getElementById('inspShowClick').addEventListener('change', (e) => {
    const sel = getSelectedStep();
    if (!sel) return;
    sel.step.show_click_indicator = e.target.checked;
    applyStageOverlays(sel.step, sel.idx + 1);
    sendIpc('update_step', { id: sel.step.id, show_click_indicator: sel.step.show_click_indicator });
  });
  document.getElementById('inspShowHighlight').addEventListener('change', (e) => {
    const sel = getSelectedStep();
    if (!sel) return;
    sel.step.show_element_highlight = e.target.checked;
    applyStageOverlays(sel.step, sel.idx + 1);
    sendIpc('update_step', { id: sel.step.id, show_element_highlight: sel.step.show_element_highlight });
  });
  document.getElementById('inspDuration').addEventListener('input', (e) => {
    const sel = getSelectedStep();
    if (!sel) return;
    sel.step.duration_secs = parseFloat(e.target.value);
    document.getElementById('inspDurationVal').textContent = `${sel.step.duration_secs.toFixed(1)}s`;
  });
  document.getElementById('inspDuration').addEventListener('change', (e) => {
    const sel = getSelectedStep();
    if (!sel) return;
    sendIpc('update_step', { id: sel.step.id, duration_secs: parseFloat(e.target.value) });
  });
  document.getElementById('btnDismissMisclick').addEventListener('click', () => {
    const sel = getSelectedStep();
    if (!sel) return;
    sel.step.flagged_misclick = false;
    sendIpc('update_step', { id: sel.step.id, flagged_misclick: false });
    renderEditor();
  });
  document.getElementById('btnVisionStep').addEventListener('click', () => {
    const sel = getSelectedStep();
    if (sel) sendIpc('vision_step', { id: sel.step.id });
  });

  // Export Studio modal controls
  document.querySelectorAll('#mp4QualityCards .q-card').forEach((card) => {
    card.addEventListener('click', () => {
      if (!state.settings) return;
      state.settings.mp4_quality = card.dataset.mp4q;
      syncExportDialogValues();
      sendIpc('update_settings', state.settings);
    });
  });
  document.querySelectorAll('#imgQualitySeg [data-imgq]').forEach((btn) => {
    btn.addEventListener('click', () => {
      if (!state.settings) return;
      state.settings.export_image_quality = parseInt(btn.dataset.imgq, 10);
      syncExportDialogValues();
      sendIpc('update_settings', state.settings);
    });
  });

  const exportDlg = document.getElementById('exportDialog');
  document.getElementById('btnDoExportDocx').addEventListener('click', () => {
    closeDialogAnimated(exportDlg);
    sendIpc('export_docx', { image_quality: state.settings?.export_image_quality || 92 });
  });
  document.getElementById('btnExportImportBrand').addEventListener('click', () => {
    sendIpc('import_brand');
  });
  document.getElementById('btnSettingsImportBrand').addEventListener('click', () => {
    sendIpc('import_brand');
  });
  document.getElementById('btnSettingsClearBrand').addEventListener('click', () => {
    sendIpc('clear_brand');
  });
  document.getElementById('btnDoExportPdf').addEventListener('click', () => {
    closeDialogAnimated(exportDlg);
    sendIpc('export_pdf', { image_quality: state.settings?.export_image_quality || 92 });
  });
  document.getElementById('btnDoExportPptx').addEventListener('click', () => {
    closeDialogAnimated(exportDlg);
    sendIpc('export_pptx');
  });
  document.getElementById('btnDoExportMp4').addEventListener('click', () => {
    closeDialogAnimated(exportDlg);
    sendIpc('export_mp4', { quality: state.settings?.mp4_quality || 'FullHd1080p' });
  });
  document.getElementById('btnDoExportHtml').addEventListener('click', () => {
    closeDialogAnimated(exportDlg);
    sendIpc('export_html', { image_quality: state.settings?.export_image_quality || 92 });
  });

  // Settings dialog tabs & inputs
  document.querySelectorAll('#settingsTabs .modal-tab').forEach((tab) => {
    tab.addEventListener('click', () => {
      document.querySelectorAll('#settingsTabs .modal-tab').forEach((t) => t.classList.remove('active'));
      tab.classList.add('active');
      document.querySelectorAll('.stab-panel').forEach((p) => (p.hidden = true));
      document.getElementById(`stab-${tab.dataset.stab}`).hidden = false;
    });
  });

  // Compact responsive pane switcher (Canvas / Details / Steps on narrow windows)
  document.querySelectorAll('#compactPaneBar [data-pane]').forEach((btn) => {
    btn.addEventListener('click', () => {
      const pane = btn.dataset.pane;
      document.getElementById('editorView').dataset.compactPane = pane;
      document.querySelectorAll('#compactPaneBar [data-pane]').forEach((b) => {
        b.classList.toggle('active', b.dataset.pane === pane);
      });
      if (pane === 'canvas') {
        const sel = getSelectedStep();
        if (sel) requestAnimationFrame(() => applyStageOverlays(sel.step, sel.idx + 1));
      }
    });
  });

  document.querySelectorAll('#providerGrid .provider-card').forEach((btn) => {
    btn.addEventListener('click', () => {
      if (!state.settings) return;
      state.settings.ai.provider = btn.dataset.provider;
      if (btn.dataset.provider === 'OllamaLocal' && !state.settings.ai.endpoint_url) {
        state.settings.ai.endpoint_url = 'http://localhost:11434';
      }
      syncSettingsDialogValues();
    });
  });

  document.querySelectorAll('input[name="builtinPreset"]').forEach((r) => {
    r.addEventListener('change', () => {
      if (!state.settings) return;
      state.settings.ai.builtin_preset = r.value;
      syncSettingsDialogValues();
    });
  });

  document.getElementById('btnSettingsInstallAi').addEventListener('click', () => {
    const preset = state.settings?.ai?.builtin_preset || 'Qwen05B';
    sendIpc('install_builtin_ai', { preset });
  });

  document.getElementById('btnFetchOllama').addEventListener('click', () => {
    sendIpc('list_ollama_models', { endpoint: document.getElementById('setOllamaUrl').value });
  });

  document.querySelectorAll('#accentSwatches .swatch').forEach((sw) => {
    sw.addEventListener('click', () => {
      if (!state.settings) return;
      state.settings.branding.accent_color = hexToRgb(sw.dataset.color);
      applyBrandingAndTheme();
      syncSettingsDialogValues();
    });
  });
  document.getElementById('setAccentCustom').addEventListener('input', (e) => {
    if (!state.settings) return;
    state.settings.branding.accent_color = hexToRgb(e.target.value);
    applyBrandingAndTheme();
  });

  document.getElementById('setDefZoom').addEventListener('input', (e) => {
    document.getElementById('setDefZoomVal').textContent = `${parseFloat(e.target.value).toFixed(2)}×`;
  });
  document.getElementById('setDefDur').addEventListener('input', (e) => {
    document.getElementById('setDefDurVal').textContent = `${parseFloat(e.target.value).toFixed(1)}s`;
  });

  document.getElementById('btnSaveSettings').addEventListener('click', () => {
    if (!state.settings) return;
    const s = state.settings;
    if (s.ai.provider === 'OllamaLocal') {
      s.ai.endpoint_url = document.getElementById('setOllamaUrl').value;
      s.ai.model_name = document.getElementById('setOllamaModel').value;
    }
    s.ai.tone = document.getElementById('setAiTone').value;

    s.branding.company_name = document.getElementById('setCompany').value;
    s.branding.indicator_style = document.getElementById('setIndicatorStyle').value;
    s.branding.show_step_numbers = document.getElementById('setShowNumbers').checked;

    s.default_crop_mode = document.getElementById('setDefCrop').value;
    s.default_zoom_level = parseFloat(document.getElementById('setDefZoom').value);
    s.default_step_duration = parseFloat(document.getElementById('setDefDur').value);
    s.auto_blur_passwords = document.getElementById('setAutoBlurPw').checked;
    s.capture_shortcuts = document.getElementById('setCaptureShortcuts').checked;

    sendIpc('update_settings', s);
    closeDialogAnimated(document.getElementById('settingsDialog'));
    showToast('success', 'Instellingen opgeslagen', 'Je voorkeuren zijn direct toegepast.');
  });

  // Keyboard shortcuts
  document.addEventListener('keydown', (e) => {
    if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === 's') {
      e.preventDefault();
      sendIpc('save_now');
    } else if (e.altKey && e.key === 'ArrowLeft') {
      e.preventDefault();
      stepBy(-1);
    } else if (e.altKey && e.key === 'ArrowRight') {
      e.preventDefault();
      stepBy(1);
    }
  });
}

function stepBy(delta) {
  const steps = state.project?.steps || [];
  if (!steps.length) return;
  const sel = getSelectedStep();
  const nextIdx = Math.min(steps.length - 1, Math.max(0, (sel ? sel.idx : 0) + delta));
  state.selectedStepId = steps[nextIdx].id;
  state.editingOverview = false;
  renderEditor();
}

document.addEventListener('DOMContentLoaded', () => {
  wireEvents();
  sendIpc('init');
});
