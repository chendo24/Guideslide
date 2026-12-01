/* ============================================================================
   GUIDESLIDE 5.0 — Reinvented Craft-First Living Document Frontend Controller
   Document-first inline editing, Stap | Document modes, collapsible rail,
   native popovers & slide-over Opties drawer. 100% local, zero jargon.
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
  canUndo: false,
  canRedo: false,

  view: 'editor',        // 'library' | 'editor'
  editorMode: 'step',    // 'step' | 'document'
  selectedStepId: null,
  lastSelectedStepIdx: 0,
  editingOverview: false,
  railCollapsed: false,
  railOverlayOpen: false,

  tool: 'move',          // 'move' | 'blur'
  imgRev: 1,
  draggingStepId: null,
  blurDrag: null,
  pendingConfirm: null,
  lastRecordedLabel: '',
  outlineSignature: '',
  stageLoadToken: 0,
};

const preloadedShots = new Map();

function stepShotKey(step) {
  const blurSig = (step.blur_rects || [])
    .map((b) => `${b.x.toFixed(3)},${b.y.toFixed(3)},${b.w.toFixed(3)},${b.h.toFixed(3)}`)
    .join(';');
  return `${state.projectDirName}|${step.screenshot_file || ''}|${blurSig}`;
}

function stepShotUrl(step, thumb = false) {
  const k = encodeURIComponent(stepShotKey(step));
  return `/api/shot/${step.id}?${thumb ? 'thumb=1&' : ''}k=${k}`;
}

function preloadShot(url) {
  if (!url || preloadedShots.has(url)) return;
  if (preloadedShots.size > 40) {
    const firstKey = preloadedShots.keys().next().value;
    if (firstKey) preloadedShots.delete(firstKey);
  }
  const loader = new Image();
  loader.decoding = 'async';
  loader.src = url;
  const markReady = () => preloadedShots.set(url, loader);
  if (typeof loader.decode === 'function') {
    loader.decode().then(markReady).catch(() => {
      if (loader.complete && loader.naturalWidth > 0) markReady();
    });
  } else {
    loader.onload = markReady;
  }
}

function prefetchAdjacentShots(steps, idx) {
  for (const offset of [1, -1, 2]) {
    const neighbor = steps[idx + offset];
    if (neighbor && neighbor.screenshot_file) {
      preloadShot(stepShotUrl(neighbor, false));
    }
  }
}

const KIND_LABELS = {
  LeftClick: 'Klik',
  RightClick: 'Rechtsklik',
  DoubleClick: 'Dubbelklik',
  TypeText: 'Typen',
  Shortcut: 'Sneltoets',
  ManualNote: 'Notitie',
};

const CTRL_TYPE_NL = {
  Button: 'Knop',
  Edit: 'Invoerveld',
  MenuItem: 'Menu-optie',
  TabItem: 'Tabblad',
  CheckBox: 'Selectievakje',
  RadioButton: 'Keuzerondje',
  ComboBox: 'Keuzemenu',
  Hyperlink: 'Link',
  ListItem: 'Lijstitem',
  TreeItem: 'Onderdeel',
  SplitButton: 'Keuzeknop',
  DataItem: 'Tabelcel',
  Document: 'Document',
};

const SUPPORTS_FIELD_SIZING = Boolean(window.CSS?.supports?.('field-sizing', 'content'));

function sendIpc(cmd, payload = {}) {
  if (window.ipc && window.ipc.postMessage) {
    window.ipc.postMessage(JSON.stringify({ cmd, payload }));
  }
}

function autoResizeFallback(el) {
  if (!el || SUPPORTS_FIELD_SIZING) return;
  el.style.height = 'auto';
  el.style.height = `${el.scrollHeight}px`;
}

function refreshFallbackTextareas(scope = document) {
  if (SUPPORTS_FIELD_SIZING) return;
  scope.querySelectorAll('textarea.inline-field').forEach(autoResizeFallback);
}

/* --- Dialog Light-Dismiss & Top-Layer Exit Fallback --- */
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

function hidePopoverSafe(id) {
  const el = document.getElementById(id);
  if (el && typeof el.hidePopover === 'function') {
    try { el.hidePopover(); } catch (_) {}
  }
}

function showPopoverSafe(id) {
  const el = document.getElementById(id);
  if (el && typeof el.showPopover === 'function') {
    try { el.showPopover(); } catch (_) {}
  }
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

/* --- Left Rail Collapse & Narrow Overlay --- */
function isNarrowViewport() {
  return window.innerWidth <= 1020;
}

function syncRailClasses() {
  const app = document.getElementById('studioShell');
  const backdrop = document.getElementById('railBackdrop');
  if (isNarrowViewport()) {
    app.classList.remove('rail-collapsed');
    app.classList.toggle('rail-open-overlay', state.railOverlayOpen);
    backdrop.hidden = !state.railOverlayOpen;
  } else {
    state.railOverlayOpen = false;
    app.classList.remove('rail-open-overlay');
    app.classList.toggle('rail-collapsed', state.railCollapsed);
    backdrop.hidden = true;
  }
}

function toggleRail() {
  if (isNarrowViewport()) {
    state.railOverlayOpen = !state.railOverlayOpen;
  } else {
    state.railCollapsed = !state.railCollapsed;
  }
  syncRailClasses();
}

function closeRailOverlayIfNarrow() {
  if (isNarrowViewport() && state.railOverlayOpen) {
    state.railOverlayOpen = false;
    syncRailClasses();
  }
}

function setSaveChipState(saved) {
  const lbl = document.getElementById('saveChipLabel');
  if (lbl) lbl.textContent = saved ? 'Opgeslagen' : 'Opslaan…';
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
      state.canUndo = Boolean(data.can_undo);
      state.canRedo = Boolean(data.can_redo);
      state.imgRev++;
      ensureSelectionValid();
      applyBrandingAndTheme();
      renderAll();
      setSaveChipState(true);
      break;
    case 'history':
      state.canUndo = Boolean(data.can_undo);
      state.canRedo = Boolean(data.can_redo);
      syncHistoryButtons();
      break;
    case 'library':
      state.library = data || [];
      renderLibrary();
      document.getElementById('libCountChip').textContent = state.library.length;
      break;
    case 'select_step':
      state.selectedStepId = data.id;
      state.editingOverview = false;
      state.view = 'editor';
      renderViewVisibility();
      renderEditor();
      break;
    case 'switch_view':
      state.view = data.view || 'editor';
      if (data.mode === 'document' || data.mode === 'step') {
        state.editorMode = data.mode;
      }
      if (typeof data.step_index === 'number' && state.project?.steps?.[data.step_index]) {
        state.selectedStepId = state.project.steps[data.step_index].id;
        state.editingOverview = false;
      }
      renderViewVisibility();
      renderEditor();
      if (data.modal === 'export') {
        syncExportDialogValues();
        document.getElementById('exportDialog').showModal();
      } else if (data.modal === 'settings') {
        openSettingsModal(data.stab || 'branding');
      } else if (data.drawer === 'options') {
        requestAnimationFrame(() => showPopoverSafe('optionsDrawer'));
      } else if (data.popover === 'ai') {
        requestAnimationFrame(() => showPopoverSafe('aiPopover'));
      } else if (data.open_select) {
        requestAnimationFrame(() => {
          const selEl = document.getElementById(data.open_select);
          if (selEl) {
            selEl.focus();
            if (typeof selEl.showPicker === 'function') {
              try { selEl.showPicker(); } catch (_) {}
            }
          }
        });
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
      showProgress(data.progress, data.text, Boolean(data.cancellable));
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
      showToast('success', 'Schrijfhulp klaar!', data.message);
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
    state.lastSelectedStepIdx = 0;
    return;
  }
  const idx = state.selectedStepId
    ? steps.findIndex((s) => s.id === state.selectedStepId)
    : -1;
  if (idx >= 0) {
    state.lastSelectedStepIdx = idx;
  } else {
    const fallbackIdx = Math.min(Math.max(0, state.lastSelectedStepIdx || 0), steps.length - 1);
    state.selectedStepId = steps[fallbackIdx].id;
    state.lastSelectedStepIdx = fallbackIdx;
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
  const dark = Boolean(state.settings.dark_mode);
  root.dataset.theme = dark ? 'dark' : 'light';

  const [r, g, b] = state.settings.branding.accent_color || [43, 89, 240];
  root.style.setProperty('--accent-r', r);
  root.style.setProperty('--accent-g', g);
  root.style.setProperty('--accent-b', b);

  document.getElementById('btnThemeLight').classList.toggle('active', !dark);
  document.getElementById('btnThemeDark').classList.toggle('active', dark);
}

function renderAll() {
  document.body.classList.toggle('recording-mode', state.recording);
  document.getElementById('recorderPill').hidden = !state.recording;
  document.getElementById('studioShell').hidden = state.recording;

  if (state.recording) {
    renderRecorderPill();
    return;
  }

  const titleInput = document.getElementById('headerTitleInput');
  if (document.activeElement !== titleInput && state.project) {
    titleInput.value = state.project.title || '';
  }
  document.getElementById('libCountChip').textContent = state.library.length;

  syncAiMenuState();
  syncHistoryButtons();
  syncRailClasses();
  renderViewVisibility();
  renderLibrary();
  renderEditor();
  syncSettingsDialogValues();
  syncExportDialogValues();
}

function syncAiMenuState() {
  const aiReady = Boolean(state.aiInstalled);
  document.getElementById('aiStatusDot').classList.toggle('ready', aiReady);

  const popStatus = document.getElementById('popAiStatus');
  popStatus.classList.toggle('ready', aiReady);
  popStatus.textContent = aiReady ? 'Klaar op deze pc' : 'Nog niet gedownload';

  const primaryTitle = document.getElementById('popAiPrimaryTitle');
  const primarySub = document.getElementById('popAiPrimarySub');
  const preset = state.settings?.ai?.builtin_preset || 'Qwen05B';
  const sizeLabel = preset === 'Qwen15B' ? '~1 GB' : '~400 MB';

  if (aiReady) {
    primaryTitle.textContent = 'Alle teksten herschrijven';
    primarySub.textContent = 'Maakt heldere titels, uitleg en tips op je eigen pc';
  } else {
    primaryTitle.textContent = 'Schrijfhulp downloaden';
    primarySub.textContent = `Eenmalig ${sizeLabel} • Alles op je eigen computer`;
  }
}

function renderRecorderPill() {
  const count = state.project?.steps?.length || 0;
  document.getElementById('recCounter').textContent = `${count} ${count === 1 ? 'stap' : 'stappen'}`;
  document.getElementById('recDot').classList.toggle('paused', state.paused);
  document.getElementById('recLabel').textContent = state.paused ? 'Pauze' : 'Opname';
  document.getElementById('iconPause').toggleAttribute('hidden', Boolean(state.paused));
  document.getElementById('iconResume').toggleAttribute('hidden', !state.paused);
  if (state.lastRecordedLabel) {
    document.getElementById('recLast').textContent = state.lastRecordedLabel;
  }
}

function syncHistoryButtons() {
  const undoBtn = document.getElementById('btnUndo');
  const redoBtn = document.getElementById('btnRedo');
  if (undoBtn) undoBtn.disabled = !state.canUndo;
  if (redoBtn) redoBtn.disabled = !state.canRedo;
}

function renderViewVisibility() {
  const isLib = state.view === 'library';
  document.getElementById('libraryView').hidden = !isLib;
  document.getElementById('editorView').hidden = isLib;
  document.getElementById('navLibrary').classList.toggle('active', isLib);

  document.getElementById('undoRedoGroup').hidden = isLib;
  document.getElementById('editorBreadcrumb').hidden = isLib;
  document.getElementById('libraryBreadcrumb').hidden = !isLib;
  document.getElementById('editorModeWrap').hidden = isLib;
  document.getElementById('editorHeaderActions').hidden = isLib;

  document.getElementById('modeStepBtn').classList.toggle('active', state.editorMode === 'step');
  document.getElementById('modeDocBtn').classList.toggle('active', state.editorMode === 'document');
}

/* ============================================================================
   BIBLIOTHEEK GALLERY (Warm Craft Document Desk)
   ============================================================================ */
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
    grid.innerHTML = `<div class="muted-text" style="grid-column:1/-1;padding:36px 16px;text-align:center">Geen handleidingen gevonden. Klik op <strong>Nieuwe opname starten</strong> om te beginnen.</div>`;
    return;
  }

  for (const item of list) {
    const card = document.createElement('article');
    card.className = 'guide-card';
    card.tabIndex = 0;

    const coverHtml = item.has_cover
      ? `<img src="/api/cover/${encodeURIComponent(item.dir_name)}?v=${state.imgRev}" alt="" loading="lazy">`
      : `<div class="guide-cover-placeholder">
           <svg width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.6"><rect x="3" y="3" width="18" height="18" rx="3"/><circle cx="12" cy="12" r="3"/></svg>
           <span>Lege pagina</span>
         </div>`;

    card.innerHTML = `
      <div class="guide-cover">
        ${coverHtml}
        <span class="guide-step-pill">${item.step_count} ${item.step_count === 1 ? 'stap' : 'stappen'}</span>
        <div class="guide-hover-actions">
          <button type="button" class="guide-float-btn" data-dup title="Dupliceren" aria-label="Dupliceren">
            <svg width="13" height="13" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round"><rect x="9" y="9" width="13" height="13" rx="2"/><path d="M5 15H4a2 2 0 0 1-2-2V4a2 2 0 0 1 2-2h9a2 2 0 0 1 2 2v1"/></svg>
          </button>
          <button type="button" class="guide-float-btn del" data-del title="Verwijderen" aria-label="Verwijderen">
            <svg width="13" height="13" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round"><path d="M3 6h18"/><path d="M19 6v14c0 1-1 2-2 2H7c-1 0-2-1-2-2V6"/><path d="M8 6V4c0-1 1-2 2-2h4c1 0 2 1 2 2v2"/></svg>
          </button>
        </div>
      </div>
      <div class="guide-card-body">
        <div class="guide-card-title"></div>
        <div class="guide-card-meta">Bijgewerkt · ${escapeHtml(item.updated_label)}</div>
      </div>
    `;

    card.querySelector('.guide-card-title').textContent = item.title;

    const openFn = () => {
      state.view = 'editor';
      sendIpc('open_library_guide', { dir_name: item.dir_name });
    };

    card.addEventListener('click', (e) => {
      if (e.target.closest('button')) return;
      openFn();
    });
    card.addEventListener('keydown', (e) => {
      if (e.key === 'Enter' || e.key === ' ') {
        e.preventDefault();
        openFn();
      }
    });
    card.querySelector('[data-dup]').addEventListener('click', (e) => {
      e.stopPropagation();
      sendIpc('duplicate_library_guide', { dir_name: item.dir_name });
    });
    card.querySelector('[data-del]').addEventListener('click', (e) => {
      e.stopPropagation();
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

/* ============================================================================
   EDITOR RENDERING (Left Outline + Focused Paper Sheet / Scrolling Document)
   ============================================================================ */
function renderEditor() {
  if (!state.project) return;
  const steps = state.project.steps || [];

  document.getElementById('sidebarGuideTitle').textContent = state.project.title || 'Naamloze handleiding';
  document.getElementById('sidebarGuideMeta').textContent = `Voorblad · ${steps.length} ${steps.length === 1 ? 'stap' : 'stappen'}`;
  document.getElementById('btnSelectOverview').classList.toggle(
    'active',
    state.view === 'editor' && state.editorMode === 'step' && state.editingOverview
  );
  document.getElementById('btnClearAll').disabled = steps.length === 0;

  renderOutlineList(steps);

  const emptyEl = document.getElementById('emptyStage');
  const focusEl = document.getElementById('focusStage');
  const docEl = document.getElementById('documentStage');

  if (steps.length === 0 && !state.editingOverview) {
    emptyEl.hidden = false;
    focusEl.hidden = true;
    docEl.hidden = true;
    syncOptionsDrawer(null);
    return;
  }

  emptyEl.hidden = true;

  if (state.editorMode === 'document') {
    focusEl.hidden = true;
    docEl.hidden = false;
    renderDocumentView(steps);
    syncOptionsDrawer(getSelectedStep());
  } else {
    docEl.hidden = true;
    focusEl.hidden = false;
    renderFocusStage(steps);
    syncOptionsDrawer(state.editingOverview ? null : getSelectedStep());
  }
}

function renderOutlineList(steps) {
  const listEl = document.getElementById('stepList');

  if (steps.length === 0) {
    state.outlineSignature = '';
    listEl.innerHTML = `<div class="muted-text" style="padding:18px 8px;text-align:center;font-size:12px">Nog geen stappen.<br>Start een <strong>Nieuwe opname</strong> of voeg een notitie toe.</div>`;
    return;
  }

  // Fast structural signature: when only the active step changes, update `.active` in-place
  // instead of nuking the DOM and re-fetching every sidebar thumbnail!
  const sig = steps
    .map((s) => `${s.id}|${s.title}|${s.kind}|${s.flagged_misclick ? 1 : 0}|${stepShotKey(s)}|${s.show_click_indicator ? 1 : 0}|${s.click_pos ? `${s.click_pos[0].toFixed(2)},${s.click_pos[1].toFixed(2)}` : ''}`)
    .join('\n');

  if (sig === state.outlineSignature && listEl.children.length === steps.length) {
    syncOutlineSelection();
    return;
  }
  state.outlineSignature = sig;

  const prevScroll = listEl.scrollTop;
  listEl.innerHTML = '';

  steps.forEach((step, idx) => {
    const isActive =
      state.view === 'editor' &&
      !state.editingOverview &&
      step.id === state.selectedStepId;

    const item = document.createElement('div');
    item.className = 'outline-step' + (isActive ? ' active' : '');
    item.draggable = true;
    item.dataset.id = step.id;

    const hasShot = Boolean(step.screenshot_file);
    const thumbInner = hasShot
      ? `<img src="${stepShotUrl(step, true)}" alt="" loading="lazy">` +
        (step.show_click_indicator && step.click_pos
          ? `<span class="outline-thumb-dot" style="left:${step.click_pos[0] * 100}%;top:${step.click_pos[1] * 100}%"></span>`
          : '')
      : `<svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" style="color:var(--ink-muted)"><path d="M14 2H6a2 2 0 0 0-2 2v16a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2V8z"/><polyline points="14 2 14 8 20 8"/></svg>`;

    const metaParts = [KIND_LABELS[step.kind] || step.kind];
    if (step.blur_rects?.length) metaParts.push(`${step.blur_rects.length} vervaagd`);

    item.innerHTML = `
      <div class="outline-thumb">
        ${thumbInner}
        <span class="outline-num">${idx + 1}</span>
      </div>
      <div class="outline-info">
        <div class="outline-title"></div>
        <div class="outline-meta">
          <span>${escapeHtml(metaParts.join(' · '))}</span>
          ${step.flagged_misclick ? `<span class="outline-dot-warn">· Mis-klik?</span>` : ''}
        </div>
      </div>
    `;

    item.querySelector('.outline-title').textContent = step.title || `Stap ${idx + 1}`;

    item.addEventListener('click', () => {
      flushPendingStepTextSave();
      state.view = 'editor';
      state.selectedStepId = step.id;
      state.editingOverview = false;
      closeRailOverlayIfNarrow();
      renderViewVisibility();
      if (state.editorMode === 'document') {
        syncOutlineSelection();
        syncOptionsDrawer(getSelectedStep());
        const target = document.getElementById(`doc-step-${step.id}`);
        if (target) target.scrollIntoView({ behavior: 'smooth', block: 'start' });
      } else {
        renderEditor();
      }
    });

    // Drag & Drop reordering right inside the Craft outline
    item.addEventListener('dragstart', (e) => {
      state.draggingStepId = step.id;
      item.classList.add('dragging');
      e.dataTransfer.effectAllowed = 'move';
    });
    item.addEventListener('dragend', () => {
      state.draggingStepId = null;
      listEl.querySelectorAll('.outline-step').forEach((c) => c.classList.remove('dragging', 'drag-over'));
    });
    item.addEventListener('dragover', (e) => {
      e.preventDefault();
      if (state.draggingStepId && state.draggingStepId !== step.id) {
        item.classList.add('drag-over');
      }
    });
    item.addEventListener('dragleave', () => item.classList.remove('drag-over'));
    item.addEventListener('drop', (e) => {
      e.preventDefault();
      item.classList.remove('drag-over');
      if (!state.draggingStepId || state.draggingStepId === step.id) return;
      const fromIdx = steps.findIndex((s) => s.id === state.draggingStepId);
      const toIdx = steps.findIndex((s) => s.id === step.id);
      if (fromIdx >= 0 && toIdx >= 0) moveStep(fromIdx, toIdx);
    });

    listEl.appendChild(item);
  });

  listEl.scrollTop = prevScroll;
}

function syncOutlineSelection() {
  const listEl = document.getElementById('stepList');
  if (!listEl) return;
  let activeEl = null;
  listEl.querySelectorAll('.outline-step').forEach((item) => {
    const isActive =
      state.view === 'editor' &&
      !state.editingOverview &&
      item.dataset.id === state.selectedStepId;
    item.classList.toggle('active', isActive);
    if (isActive) activeEl = item;
  });
  if (activeEl) {
    activeEl.scrollIntoView({ block: 'nearest' });
  }
}

function moveStep(fromIdx, toIdx) {
  const steps = state.project?.steps || [];
  if (toIdx < 0 || toIdx >= steps.length) return;
  const ids = steps.map((s) => s.id);
  const [moved] = ids.splice(fromIdx, 1);
  ids.splice(toIdx, 0, moved);
  sendIpc('reorder_steps', { ids });
}

/* --- CROP & OVERLAY PROJECTION (Shared between Stap & Document views!) --- */
function computeNormalizedCrop(step) {
  if (step.crop_mode === 'ActiveWindow' && step.ui_info?.window_rect) {
    const w = step.ui_info.window_rect;
    if (w.w > 0.1 && w.h > 0.1) {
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

/* ============================================================================
   MODE A: FOCUSED SINGLE-STEP / COVER CRAFT PAPER SHEET
   ============================================================================ */
function renderFocusStage(steps) {
  const ovSheet = document.getElementById('overviewSheet');
  const stSheet = document.getElementById('stepSheet');
  const stepper = document.getElementById('stepperPill');

  if (state.editingOverview) {
    ovSheet.hidden = false;
    stSheet.hidden = true;
    stepper.hidden = true;

    const company = state.settings?.branding?.company_name || 'HANDLEIDING';
    document.getElementById('ovBrandPill').textContent = company.toUpperCase();

    const logoImg = document.getElementById('ovLogoImg');
    if (state.settings?.branding?.logo_path) {
      logoImg.src = `/api/brand/logo?v=${state.imgRev}`;
      logoImg.hidden = false;
    } else {
      logoImg.hidden = true;
    }

    setValSafe('ovTitleInput', state.project.title || '');
    setValSafe('ovSubInput', state.project.subtitle || '');
    setValSafe('ovIntroInput', state.project.introduction || '');
    document.getElementById('ovPreviewFooter').textContent =
      `${steps.length} ${steps.length === 1 ? 'stap' : 'stappen'} · Klaar voor Word, PDF, PowerPoint, Video & Web`;
    document.getElementById('btnJumpFirstStep').hidden = steps.length === 0;
    refreshFallbackTextareas(ovSheet);
    return;
  }

  ovSheet.hidden = true;
  const sel = getSelectedStep();
  if (!sel) {
    stSheet.hidden = true;
    stepper.hidden = true;
    return;
  }

  stSheet.hidden = false;
  stepper.hidden = false;
  const { step, idx } = sel;

  // Step Sheet Header
  document.getElementById('sheetStepBadge').textContent = `Stap ${idx + 1}`;
  document.getElementById('inspKind').value = step.kind;
  const appName = step.ui_info?.app_name || '';
  const appCrumb = document.getElementById('sheetAppCrumb');
  appCrumb.textContent = appName ? `in ${appName}` : '';
  appCrumb.hidden = !appName;

  document.getElementById('btnStepUp').disabled = idx === 0;
  document.getElementById('btnStepDown').disabled = idx === steps.length - 1;
  document.getElementById('misclickAlert').hidden = !step.flagged_misclick;

  // Inline Editorial Title, Description, Typed text & Tip Callout
  setValSafe('inspTitle', step.title || '');
  setValSafe('inspDesc', step.description || '');
  setValSafe('inspTip', step.tip || '');
  document.getElementById('tipCallout').classList.toggle('has-tip', Boolean((step.tip || '').trim()));

  const showTyped = step.kind === 'TypeText' || step.kind === 'Shortcut' || Boolean(step.typed_text);
  document.getElementById('typedInlineRow').hidden = !showTyped;
  setValSafe('inspTyped', step.typed_text || '');
  document.getElementById('inspMaskTyped').checked = Boolean(step.mask_typed_text);

  // Stepper Pill
  document.getElementById('stepperText').textContent = `${idx + 1} / ${steps.length}`;
  document.getElementById('btnPrevStep').disabled = idx === 0;
  document.getElementById('btnNextStep').disabled = idx === steps.length - 1;

  // Hero Media Block (hidden cleanly on text-only notes!)
  const mediaBlock = document.getElementById('heroMediaBlock');
  if (!step.screenshot_file) {
    ++state.stageLoadToken;
    mediaBlock.hidden = true;
    refreshFallbackTextareas(stSheet);
    return;
  }
  mediaBlock.hidden = false;

  // Sync Docked Media Strip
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

  const isTypingHighlightMode = step.kind === 'TypeText' && !step.show_click_indicator;
  const moveLbl = document.getElementById('toolMoveClickLabel');
  if (moveLbl) moveLbl.textContent = isTypingHighlightMode ? 'Focus' : 'Klikpunt';

  document.getElementById('stageHint').textContent =
    state.tool === 'move'
      ? isTypingHighlightMode
        ? 'Klik op het invoerveld in de afbeelding om de focus en het kader te verplaatsen.'
        : 'Klik op de afbeelding om het klikpunt te verplaatsen.'
      : 'Sleep een vak over namen, bedragen of gevoelige gegevens om ze onleesbaar te maken.';

  const img = document.getElementById('stageImage');
  const nextSrc = stepShotUrl(step, false);
  const token = ++state.stageLoadToken;

  if (img.dataset.srcKey === nextSrc) {
    // Same screenshot already loaded: update crop/click/blur overlays synchronously
    applyStageOverlays(step, idx + 1);
  } else if (preloadedShots.has(nextSrc)) {
    // Bitmap is ALREADY decoded in memory: swap src + transform + overlays atomically in 1 frame!
    img.dataset.srcKey = nextSrc;
    img.src = nextSrc;
    applyStageOverlays(step, idx + 1);
  } else {
    // First time showing this shot: decode offscreen BEFORE touching img.src or transform,
    // so the previous slide's screenshot NEVER jumps to the new slide's crop coordinates!
    const loader = new Image();
    loader.decoding = 'async';
    loader.src = nextSrc;
    const commit = () => {
      preloadedShots.set(nextSrc, loader);
      if (token !== state.stageLoadToken) return;
      img.dataset.srcKey = nextSrc;
      img.src = nextSrc;
      applyStageOverlays(step, idx + 1);
    };
    if (typeof loader.decode === 'function') {
      loader.decode().then(commit).catch(() => {
        if (token !== state.stageLoadToken) return;
        img.dataset.srcKey = nextSrc;
        img.src = nextSrc;
        applyStageOverlays(step, idx + 1);
      });
    } else {
      loader.onload = commit;
      loader.onerror = commit;
    }
  }

  prefetchAdjacentShots(steps, idx);
  refreshFallbackTextareas(stSheet);
}

function applyStageOverlays(step, stepNum) {
  const crop = computeNormalizedCrop(step);
  const img = document.getElementById('stageImage');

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

  // Element highlight box (with neat corner step badge when there is no click bullseye, e.g. TypeText!)
  const hl = document.getElementById('elementHighlight');
  const hlBadge = document.getElementById('elementBadge');
  const er = step.show_element_highlight && step.ui_info?.element_rect ? mapRect(step.ui_info.element_rect) : null;
  if (er) {
    hl.hidden = false;
    hl.classList.toggle('typing-box', !step.show_click_indicator);
    hl.style.left = `${er.x * 100}%`;
    hl.style.top = `${er.y * 100}%`;
    hl.style.width = `${er.w * 100}%`;
    hl.style.height = `${er.h * 100}%`;
    if (hlBadge) {
      const showCornerBadge = !step.show_click_indicator && Boolean(state.settings?.branding?.show_step_numbers);
      hlBadge.hidden = !showCornerBadge;
      if (showCornerBadge) {
        hlBadge.textContent = stepNum;
        hlBadge.classList.toggle('flip-bottom', er.y < 0.08);
        hlBadge.classList.toggle('flip-left', er.x + er.w > 0.94);
      }
    }
  } else {
    hl.hidden = true;
    if (hlBadge) hlBadge.hidden = true;
  }

  // Click circle + auto-flipping badge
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

  // Interactive blur boxes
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
      del.title = 'Verwijder deze vervaging';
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

/* ============================================================================
   MODE B: FULL SCROLLING CRAFT DOCUMENT VIEW (Cover + All Inline-Editable Steps)
   ============================================================================ */
function renderDocumentView(steps) {
  const container = document.getElementById('documentStage');
  container.innerHTML = '';

  const company = (state.settings?.branding?.company_name || 'HANDLEIDING').toUpperCase();
  const hasLogo = Boolean(state.settings?.branding?.logo_path);

  // 1. Cover Document Card
  const cover = document.createElement('article');
  cover.className = 'doc-cover-card';
  cover.innerHTML = `
    <div class="cover-accent-strip"></div>
    <div class="cover-top-row">
      <span class="sheet-kicker">${escapeHtml(company)}</span>
      ${hasLogo ? `<img class="cover-logo" src="/api/brand/logo?v=${state.imgRev}" alt="">` : ''}
    </div>
    <textarea class="inline-field cover-title-field" rows="1" placeholder="Titel van je handleiding…" data-doc-meta="title"></textarea>
    <textarea class="inline-field cover-sub-field" rows="1" placeholder="Korte ondertitel…" data-doc-meta="subtitle"></textarea>
    <div class="sheet-hairline"></div>
    <textarea class="inline-field cover-intro-field" rows="2" placeholder="Schrijf een korte inleiding voor de lezer…" data-doc-meta="introduction"></textarea>
    <div class="cover-meta-foot">
      <span>${steps.length} ${steps.length === 1 ? 'stap' : 'stappen'} · Klik op een afbeelding om het klikpunt of vervaging aan te passen</span>
    </div>
  `;
  const docTitleEl = cover.querySelector('[data-doc-meta="title"]');
  const docSubEl = cover.querySelector('[data-doc-meta="subtitle"]');
  const docIntroEl = cover.querySelector('[data-doc-meta="introduction"]');
  docTitleEl.value = state.project.title || '';
  docSubEl.value = state.project.subtitle || '';
  docIntroEl.value = state.project.introduction || '';

  const onDocMetaInput = () => {
    state.project.title = docTitleEl.value;
    state.project.subtitle = docSubEl.value;
    state.project.introduction = docIntroEl.value;
    document.getElementById('headerTitleInput').value = state.project.title;
    document.getElementById('sidebarGuideTitle').textContent = state.project.title || 'Naamloze handleiding';
    setSaveChipState(false);
    saveMetaDebounced();
  };
  [docTitleEl, docSubEl, docIntroEl].forEach((ta) => {
    ta.addEventListener('input', () => {
      autoResizeFallback(ta);
      onDocMetaInput();
    });
  });
  container.appendChild(cover);

  // 2. All Step Cards (Stacked Craft Document Flow)
  const showStepNumbers = Boolean(state.settings?.branding?.show_step_numbers);
  steps.forEach((step, idx) => {
    const card = document.createElement('article');
    card.className = 'doc-step-card';
    card.id = `doc-step-${step.id}`;

    const appName = step.ui_info?.app_name ? `in ${escapeHtml(step.ui_info.app_name)}` : '';
    const kindLabel = KIND_LABELS[step.kind] || step.kind;

    let shotHtml = '';
    if (step.screenshot_file) {
      const crop = computeNormalizedCrop(step);
      const sx = 1 / crop.w;
      const sy = 1 / crop.h;
      const imgTransform = `scale(${sx}, ${sy}) translate(${-crop.x * 100}%, ${-crop.y * 100}%)`;

      let hlHtml = '';
      if (step.show_element_highlight && step.ui_info?.element_rect) {
        const r = step.ui_info.element_rect;
        const x0 = Math.max(0, Math.min(1, (r.x - crop.x) / crop.w));
        const y0 = Math.max(0, Math.min(1, (r.y - crop.y) / crop.h));
        const x1 = Math.max(0, Math.min(1, (r.x + r.w - crop.x) / crop.w));
        const y1 = Math.max(0, Math.min(1, (r.y + r.h - crop.y) / crop.h));
        if (x1 - x0 >= 0.004 && y1 - y0 >= 0.004) {
          const isTypingBox = !step.show_click_indicator;
          const flipB = y0 < 0.08 ? ' flip-bottom' : '';
          const flipL = x1 > 0.94 ? ' flip-left' : '';
          hlHtml = `
            <div class="element-highlight${isTypingBox ? ' typing-box' : ''}" style="left:${x0 * 100}%;top:${y0 * 100}%;width:${(x1 - x0) * 100}%;height:${(y1 - y0) * 100}%">
              ${isTypingBox && showStepNumbers ? `<span class="click-badge elem-corner-badge${flipB}${flipL}">${idx + 1}</span>` : ''}
            </div>
          `;
        }
      }

      let markerHtml = '';
      if (step.show_click_indicator && step.click_pos) {
        const mx = (step.click_pos[0] - crop.x) / crop.w;
        const my = (step.click_pos[1] - crop.y) / crop.h;
        const cx = Math.min(0.98, Math.max(0.02, mx));
        const cy = Math.min(0.98, Math.max(0.02, my));
        const flipB = cy < 0.14 ? ' flip-bottom' : '';
        const flipL = cx > 0.88 ? ' flip-left' : '';
        markerHtml = `
          <div class="click-marker" style="left:${cx * 100}%;top:${cy * 100}%">
            ${showStepNumbers ? `<span class="click-badge${flipB}${flipL}">${idx + 1}</span>` : ''}
          </div>
        `;
      }

      shotHtml = `
        <div class="doc-step-shot" data-edit-step="${step.id}" title="Klik om in Stap-modus te bewerken">
          <img src="${stepShotUrl(step, false)}" alt="" loading="lazy" style="transform:${imgTransform}">
          ${hlHtml}
          ${markerHtml}
          <span class="doc-step-shot-hover">Klik om afbeelding te bewerken</span>
        </div>
      `;
    }

    const tipHtml = (step.tip || '').trim()
      ? `<div class="doc-tip-readonly">
           <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round"><path d="M15 14c.2-1 .7-1.7 1.5-2.5 1-.9 1.5-2.2 1.5-3.5A6 6 0 0 0 6 8c0 1 .2 2.2 1.5 3.5.7.7 1.3 1.5 1.5 2.5"/><path d="M9 18h6"/><path d="M10 22h4"/></svg>
           <span>${escapeHtml(step.tip)}</span>
         </div>`
      : '';

    card.innerHTML = `
      <div class="doc-step-head">
        <div class="doc-step-meta">
          <span class="step-pill-num">Stap ${idx + 1}</span>
          <span class="doc-kind-pill">${escapeHtml(kindLabel)}</span>
          ${appName ? `<span class="step-app-crumb">${appName}</span>` : ''}
        </div>
        <button type="button" class="text-link" data-focus-step="${step.id}">Bewerk stap →</button>
      </div>
      <div class="sheet-prose">
        <textarea class="inline-field step-title-field" rows="1" placeholder="Titel van deze stap…" data-doc-title></textarea>
        <textarea class="inline-field step-desc-field" rows="1" placeholder="Uitleg toevoegen…" data-doc-desc></textarea>
      </div>
      ${shotHtml}
      ${tipHtml}
    `;

    const titleField = card.querySelector('[data-doc-title]');
    const descField = card.querySelector('[data-doc-desc]');
    titleField.value = step.title || '';
    descField.value = step.description || '';

    titleField.addEventListener('input', () => {
      autoResizeFallback(titleField);
      step.title = titleField.value;
      const outlineTitle = document.querySelector(`.outline-step[data-id="${step.id}"] .outline-title`);
      if (outlineTitle) outlineTitle.textContent = step.title || `Stap ${idx + 1}`;
      setSaveChipState(false);
      saveStepTextDebounced(step);
    });
    descField.addEventListener('input', () => {
      autoResizeFallback(descField);
      step.description = descField.value;
      setSaveChipState(false);
      saveStepTextDebounced(step);
    });

    const jumpToStep = () => {
      state.selectedStepId = step.id;
      state.editingOverview = false;
      state.editorMode = 'step';
      renderViewVisibility();
      renderEditor();
      document.getElementById('editorView').scrollTop = 0;
    };

    card.querySelector('[data-focus-step]').addEventListener('click', jumpToStep);
    const shotEl = card.querySelector('[data-edit-step]');
    if (shotEl) shotEl.addEventListener('click', jumpToStep);

    container.appendChild(card);
  });

  // 3. Calm Document Footer Action Row
  const foot = document.createElement('div');
  foot.className = 'doc-footer-bar';
  foot.innerHTML = `
    <button type="button" class="btn btn-surface" data-doc-add-note>+ Tussenstap (notitie)</button>
    <button type="button" class="btn btn-surface" data-doc-continue-rec>
      <span class="rec-mini-dot"></span>
      <span>Verder opnemen</span>
    </button>
  `;
  foot.querySelector('[data-doc-add-note]').addEventListener('click', () => sendIpc('add_note_step'));
  foot.querySelector('[data-doc-continue-rec]').addEventListener('click', () =>
    sendIpc('start_recording', { new_guide: false })
  );
  container.appendChild(foot);

  refreshFallbackTextareas(container);
}

/* ============================================================================
   SLIDE-OVER OPTIES DRAWER SYNC (Secondary controls kept off the page)
   ============================================================================ */
function syncOptionsDrawer(sel) {
  const heading = document.getElementById('drawerHeading');
  const sub = document.getElementById('drawerSub');
  const showClick = document.getElementById('inspShowClick');
  const showHl = document.getElementById('inspShowHighlight');
  const dur = document.getElementById('inspDuration');
  const durVal = document.getElementById('inspDurationVal');
  const btnVision = document.getElementById('btnVisionStep');

  if (!sel) {
    heading.textContent = 'Stap-opties';
    sub.textContent = 'Selecteer eerst een stap';
    showClick.checked = false;
    showClick.disabled = true;
    showHl.checked = false;
    showHl.disabled = true;
    dur.disabled = true;
    durVal.textContent = '—';
    document.getElementById('uiaApp').textContent = '—';
    document.getElementById('uiaName').textContent = '—';
    document.getElementById('uiaType').textContent = '—';
    document.getElementById('uiaPasswordBadge').hidden = true;
    btnVision.disabled = true;
    return;
  }

  const { step, idx } = sel;
  heading.textContent = `Opties voor stap ${idx + 1}`;
  sub.textContent = step.title || 'Markeringen, video & knopdetails';

  showClick.disabled = false;
  showHl.disabled = false;
  dur.disabled = false;

  showClick.checked = Boolean(step.show_click_indicator);
  showHl.checked = Boolean(step.show_element_highlight);
  dur.value = step.duration_secs || 4.0;
  durVal.textContent = `${(step.duration_secs || 4.0).toFixed(1)}s`;

  document.getElementById('uiaApp').textContent = step.ui_info?.app_name || '—';
  document.getElementById('uiaName').textContent = step.ui_info?.name || '—';
  const rawType = step.ui_info?.control_type || '';
  document.getElementById('uiaType').textContent = CTRL_TYPE_NL[rawType] || rawType || '—';
  document.getElementById('uiaPasswordBadge').hidden = !step.ui_info?.is_password;
  btnVision.disabled = !step.screenshot_file;
}

function setValSafe(id, value) {
  const el = document.getElementById(id);
  if (el && document.activeElement !== el) {
    el.value = value;
  }
}

/* ============================================================================
   SETTINGS & EXPORT DIALOG SYNC
   ============================================================================ */
function openSettingsModal(stab = 'branding') {
  syncSettingsDialogValues();
  document.querySelectorAll('#settingsTabs .modal-tab').forEach((t) => {
    t.classList.toggle('active', t.dataset.stab === stab);
  });
  document.querySelectorAll('.stab-panel').forEach((p) => {
    p.hidden = p.id !== `stab-${stab}`;
  });
  document.getElementById('settingsDialog').showModal();
}

function syncBrandFormatSlots(b) {
  const wordName = b.docx_template_path ? (b.docx_source_name || b.template_source_name || 'Word-sjabloon') : null;
  const pptxName = b.pptx_template_path ? (b.pptx_source_name || b.template_source_name || 'PowerPoint-sjabloon') : null;
  const genName = b.logo_path || b.logo_source_name ? (b.logo_source_name || 'Eigen bedrijfslogo') : null;

  const setSlot = (pillId, clearId, activeName, fallbackLabel) => {
    const pill = document.getElementById(pillId);
    const clearBtn = document.getElementById(clearId);
    if (pill) {
      pill.textContent = activeName || fallbackLabel;
      pill.title = activeName || fallbackLabel;
      pill.classList.toggle('active', Boolean(activeName));
    }
    if (clearBtn) clearBtn.hidden = !activeName;
  };

  setSlot('expWordFile', 'expWordClear', wordName, 'Standaard opmaak');
  setSlot('expPptxFile', 'expPptxClear', pptxName, 'Standaard thema');
  setSlot('expGeneralFile', 'expGeneralClear', genName, 'Standaard opmaak');

  setSlot('setWordFile', 'setWordClear', wordName, 'Standaard opmaak');
  setSlot('setPptxFile', 'setPptxClear', pptxName, 'Standaard thema');
  setSlot('setGeneralFile', 'setGeneralClear', genName, 'Standaard opmaak');

  return { wordName, pptxName, genName, hasAny: Boolean(wordName || pptxName || genName) };
}

function syncSettingsDialogValues() {
  if (!state.settings) return;
  const s = state.settings;

  document.querySelectorAll('input[name="builtinPreset"]').forEach((r) => {
    r.checked = r.value === s.ai.builtin_preset;
  });

  const installedCur = state.aiInstalledPresets.includes(s.ai.builtin_preset);
  const badge = document.getElementById('settingsAiBadge');
  badge.classList.toggle('ready', installedCur);
  badge.textContent = installedCur ? 'Gedownload & klaar voor gebruik' : 'Nog niet gedownload';
  document.getElementById('btnSettingsInstallAiText').textContent = installedCur
    ? 'Opnieuw controleren'
    : 'Schrijfhulp downloaden';

  setValSafe('setAiTone', s.ai.tone || '');
  setValSafe('setCompany', s.branding.company_name || 'GuideSlide');

  const hex = rgbToHex(s.branding.accent_color || [43, 89, 240]);
  document.getElementById('setAccentCustom').value = hex;
  document.querySelectorAll('#accentSwatches .swatch').forEach((sw) => {
    sw.classList.toggle('active', sw.dataset.color.toLowerCase() === hex.toLowerCase());
  });
  document.getElementById('setIndicatorStyle').value = s.branding.indicator_style || 'CircleAndBadge';
  document.getElementById('setShowNumbers').checked = Boolean(s.branding.show_step_numbers);

  const hasLogo = Boolean(s.branding.logo_path);
  document.getElementById('brandLogoPreview').hidden = !hasLogo;
  if (hasLogo) {
    document.getElementById('brandLogoImg').src = `/api/brand/logo?v=${state.imgRev}`;
  }
  const { hasAny } = syncBrandFormatSlots(s.branding || {});
  document.getElementById('btnSettingsClearBrand').hidden = !hasAny;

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
  const { wordName } = syncBrandFormatSlots(b);
  const docxDesc = document.getElementById('docxCardDesc');
  if (docxDesc) {
    docxDesc.textContent = wordName
      ? `Plaatst je handleiding direct in '${wordName}' met behoud van kop- en voettekst.`
      : 'Bewerkbaar Word-document met genummerde stappen, afbeeldingen en optioneel jouw eigen briefpapier.';
  }
}

/* ============================================================================
   PROGRESS, TOASTS & CONFIRMATION (Top-Layer popover="manual" above any modal)
   ============================================================================ */
function promoteTopLayer(el) {
  if (!el || typeof el.showPopover !== 'function') return;
  try {
    if (el.matches(':popover-open')) el.hidePopover();
    el.showPopover();
  } catch (_) {}
}

function showProgress(frac, text, cancellable = false) {
  const pill = document.getElementById('progressPill');
  const wasOpen = pill.matches(':popover-open');
  document.getElementById('progressText').textContent = text || 'Bezig…';
  const pct = Math.round(Math.min(1, Math.max(0.03, frac || 0.1)) * 100);
  document.getElementById('progressBarFill').style.width = `${pct}%`;
  document.getElementById('progressPct').textContent = `${pct}%`;

  const cancelBtn = document.getElementById('btnCancelProgress');
  if (cancelBtn) {
    cancelBtn.hidden = !cancellable;
    if (!wasOpen) {
      cancelBtn.disabled = false;
      cancelBtn.textContent = 'Annuleren';
    }
  }
  if (!wasOpen) {
    promoteTopLayer(pill);
  }
}

function hideProgress() {
  const pill = document.getElementById('progressPill');
  hidePopoverSafe('progressPill');
  const cancelBtn = document.getElementById('btnCancelProgress');
  if (cancelBtn) {
    cancelBtn.disabled = false;
    cancelBtn.textContent = 'Annuleren';
    cancelBtn.hidden = true;
  }
  if (pill && typeof pill.hidePopover !== 'function') {
    pill.hidden = true;
  }
}

function showToast(kind, title, message, actions = []) {
  const stack = document.getElementById('toastStack');
  const el = document.createElement('div');
  el.className = `toast ${kind}`;
  el.innerHTML = `
    <div class="toast-head">
      <div class="toast-title"></div>
      <button type="button" class="toast-close" aria-label="Melding sluiten">
        <svg width="13" height="13" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.2" stroke-linecap="round"><path d="M18 6 6 18"/><path d="m6 6 12 12"/></svg>
      </button>
    </div>
    <div class="toast-msg"></div>
  `;
  el.querySelector('.toast-title').textContent = title;
  el.querySelector('.toast-msg').textContent = message;

  const dismiss = () => {
    const hadFocus = el.contains(document.activeElement);
    const nextFocus = el.nextElementSibling?.querySelector('.toast-close')
      || el.previousElementSibling?.querySelector('.toast-close');
    el.remove();
    if (stack.children.length === 0) {
      hidePopoverSafe('toastStack');
    } else if (hadFocus && nextFocus) {
      nextFocus.focus();
    }
  };

  el.querySelector('.toast-close').addEventListener('click', dismiss);

  if (actions.length) {
    const row = document.createElement('div');
    row.className = 'toast-actions';
    actions.forEach((a) => {
      const b = document.createElement('button');
      b.type = 'button';
      b.className = 'btn btn-surface btn-xs';
      b.textContent = a.label;
      b.addEventListener('click', a.onClick);
      row.appendChild(b);
    });
    el.appendChild(row);
  }

  stack.appendChild(el);
  // Promote toast stack to top of the Top Layer so it renders crisp above any open <dialog>!
  promoteTopLayer(stack);

  if (typeof document.ariaNotify === 'function') {
    const announcement = `${title}. ${message}${actions.length ? ' Acties beschikbaar.' : ''}`;
    try { document.ariaNotify(announcement); } catch (_) {}
  }

  const duration = actions.length ? 9000 : 5500;
  let timerId = null;
  const scheduleDismiss = () => {
    clearTimeout(timerId);
    timerId = setTimeout(() => {
      if (el.matches(':hover') || el.contains(document.activeElement)) {
        scheduleDismiss();
      } else {
        dismiss();
      }
    }, duration);
  };
  el.addEventListener('mouseenter', () => clearTimeout(timerId));
  el.addEventListener('mouseleave', scheduleDismiss);
  el.addEventListener('focusin', () => clearTimeout(timerId));
  el.addEventListener('focusout', scheduleDismiss);
  scheduleDismiss();
}

function openConfirm(title, message, okText, onConfirm) {
  document.getElementById('confirmTitle').textContent = title;
  document.getElementById('confirmMessage').textContent = message;
  document.getElementById('btnConfirmOk').textContent = okText;
  state.pendingConfirm = onConfirm;
  document.getElementById('confirmDialog').showModal();
}

/* --- HELPERS & DEBOUNCED SAVERS --- */
function rgbToHex([r, g, b]) {
  return '#' + [r, g, b].map((v) => v.toString(16).padStart(2, '0')).join('');
}

function hexToRgb(hex) {
  const c = hex.replace('#', '');
  return [
    parseInt(c.slice(0, 2), 16) || 43,
    parseInt(c.slice(2, 4), 16) || 89,
    parseInt(c.slice(4, 6), 16) || 240,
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

const saveMetaDebounced = debounce(() => {
  if (!state.project) return;
  sendIpc('update_project_meta', {
    title: state.project.title,
    subtitle: state.project.subtitle,
    introduction: state.project.introduction,
  });
  setSaveChipState(true);
}, 320);

let pendingStepSaveTimer = null;
let pendingStepSaveSnapshot = null;

function flushPendingStepTextSave() {
  if (pendingStepSaveTimer && pendingStepSaveSnapshot) {
    clearTimeout(pendingStepSaveTimer);
    pendingStepSaveTimer = null;
    const s = pendingStepSaveSnapshot;
    pendingStepSaveSnapshot = null;
    sendIpc('update_step', {
      id: s.id,
      title: s.title,
      description: s.description,
      tip: s.tip,
      typed_text: s.typed_text,
    });
    setSaveChipState(true);
  }
}

function saveStepTextDebounced(step) {
  pendingStepSaveSnapshot = {
    id: step.id,
    title: step.title,
    description: step.description,
    tip: step.tip,
    typed_text: step.typed_text,
  };
  clearTimeout(pendingStepSaveTimer);
  pendingStepSaveTimer = setTimeout(flushPendingStepTextSave, 280);
}

/* ============================================================================
   EVENT WIRING
   ============================================================================ */
function wireEvents() {
  wireDialogs();

  // Floating Recorder Controls
  document.getElementById('dragGrip').addEventListener('mousedown', () => sendIpc('drag_window'));
  document.getElementById('btnRecPause').addEventListener('click', () => sendIpc('toggle_pause'));
  document.getElementById('btnRecShot').addEventListener('click', () => sendIpc('manual_screenshot'));
  document.getElementById('btnRecStop').addEventListener('click', () => sendIpc('stop_recording'));

  // Left Craft Rail Toggle & Narrow Backdrop
  document.getElementById('btnRailToggle').addEventListener('click', toggleRail);
  document.getElementById('btnRailClose').addEventListener('click', toggleRail);
  document.getElementById('railBackdrop').addEventListener('click', closeRailOverlayIfNarrow);
  window.addEventListener('resize', syncRailClasses);

  // Undo / Redo & Cancel Progress Buttons
  document.getElementById('btnUndo').addEventListener('click', () => {
    if (state.canUndo) sendIpc('undo');
  });
  document.getElementById('btnRedo').addEventListener('click', () => {
    if (state.canRedo) sendIpc('redo');
  });
  document.getElementById('btnCancelProgress').addEventListener('click', (e) => {
    const btn = e.currentTarget;
    btn.disabled = true;
    btn.textContent = 'Stoppen…';
    document.getElementById('progressText').textContent = 'Bezig met annuleren…';
    sendIpc('cancel_ai');
  });

  // Navigation: Bibliotheek & Brand Home
  const goToLibrary = () => {
    state.view = 'library';
    closeRailOverlayIfNarrow();
    renderViewVisibility();
    renderLibrary();
  };
  document.getElementById('navLibrary').addEventListener('click', goToLibrary);
  document.getElementById('btnBrandHome').addEventListener('click', goToLibrary);
  document.getElementById('btnCrumbLib').addEventListener('click', goToLibrary);

  // Centered Craft Mode Switch (Stap | Document)
  document.getElementById('modeStepBtn').addEventListener('click', () => {
    state.editorMode = 'step';
    renderViewVisibility();
    renderEditor();
  });
  document.getElementById('modeDocBtn').addEventListener('click', () => {
    state.editorMode = 'document';
    state.editingOverview = false;
    renderViewVisibility();
    renderEditor();
  });

  // Recording & Save CTAs
  document.getElementById('btnRecord').addEventListener('click', () => {
    closeRailOverlayIfNarrow();
    sendIpc('start_recording', { new_guide: state.view === 'library' });
  });
  document.getElementById('btnEmptyRecord').addEventListener('click', () =>
    sendIpc('start_recording', { new_guide: false })
  );
  document.getElementById('btnEmptyDemo').addEventListener('click', () => sendIpc('load_demo_guide'));
  document.getElementById('btnSaveNow').addEventListener('click', () => {
    setSaveChipState(false);
    sendIpc('save_now');
  });

  // Header Breadcrumb Title live edit
  document.getElementById('headerTitleInput').addEventListener('input', (e) => {
    if (!state.project) return;
    state.project.title = e.target.value;
    document.getElementById('sidebarGuideTitle').textContent = e.target.value || 'Naamloze handleiding';
    setValSafe('ovTitleInput', e.target.value);
    setSaveChipState(false);
    saveMetaDebounced();
  });

  // Theme 2-Segment Toggle (Licht | Donker)
  const setTheme = (dark) => {
    if (!state.settings || Boolean(state.settings.dark_mode) === dark) return;
    state.settings.dark_mode = dark;
    applyBrandingAndTheme();
    sendIpc('update_settings', state.settings);
  };
  document.getElementById('btnThemeLight').addEventListener('click', () => setTheme(false));
  document.getElementById('btnThemeDark').addEventListener('click', () => setTheme(true));

  // Schrijfhulp Popover Actions
  document.getElementById('btnPopOfflinePolish').addEventListener('click', () => {
    hidePopoverSafe('aiPopover');
    sendIpc('smart_offline_polish');
  });
  document.getElementById('btnPopAiPrimary').addEventListener('click', () => {
    hidePopoverSafe('aiPopover');
    if (!state.aiInstalled) {
      sendIpc('install_builtin_ai', { preset: state.settings?.ai?.builtin_preset || 'Qwen05B' });
    } else {
      sendIpc('polish_ai');
    }
  });
  document.getElementById('btnPopAiSettings').addEventListener('click', () => {
    hidePopoverSafe('aiPopover');
    openSettingsModal('ai');
  });

  // Modals Open
  document.getElementById('btnOpenExport').addEventListener('click', () => {
    syncExportDialogValues();
    document.getElementById('exportDialog').showModal();
  });
  document.getElementById('btnOpenSettings').addEventListener('click', () => {
    closeRailOverlayIfNarrow();
    openSettingsModal('branding');
  });

  // Confirm Dialog OK
  document.getElementById('btnConfirmOk').addEventListener('click', () => {
    const fn = state.pendingConfirm;
    state.pendingConfirm = null;
    closeDialogAnimated(document.getElementById('confirmDialog'));
    if (fn) fn();
  });

  // Library Quick-Start Cards & Actions
  document.getElementById('libSearch').addEventListener('input', renderLibrary);
  document.getElementById('btnLibNewRecord').addEventListener('click', () =>
    sendIpc('start_recording', { new_guide: true })
  );
  document.getElementById('btnLibNewEmpty').addEventListener('click', () => {
    state.view = 'editor';
    sendIpc('create_new_guide', { title: 'Nieuwe handleiding' });
  });
  document.getElementById('btnLibOpenBrand').addEventListener('click', () => openSettingsModal('branding'));
  document.getElementById('btnLibLoadDemo').addEventListener('click', () => {
    state.view = 'editor';
    sendIpc('load_demo_guide');
  });
  document.getElementById('btnLibOpenFile').addEventListener('click', () => sendIpc('open_project_file'));

  // Rail Outline Actions
  document.getElementById('btnSelectOverview').addEventListener('click', () => {
    state.view = 'editor';
    state.editorMode = 'step';
    state.editingOverview = true;
    closeRailOverlayIfNarrow();
    renderViewVisibility();
    renderEditor();
  });
  document.getElementById('btnAddNote').addEventListener('click', () => {
    state.view = 'editor';
    sendIpc('add_note_step');
  });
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

  // Cover Sheet Inline Editing
  ['ovTitleInput', 'ovSubInput', 'ovIntroInput'].forEach((id) => {
    const el = document.getElementById(id);
    el.addEventListener('input', () => {
      autoResizeFallback(el);
      if (!state.project) return;
      state.project.title = document.getElementById('ovTitleInput').value;
      state.project.subtitle = document.getElementById('ovSubInput').value;
      state.project.introduction = document.getElementById('ovIntroInput').value;
      document.getElementById('headerTitleInput').value = state.project.title;
      document.getElementById('sidebarGuideTitle').textContent = state.project.title || 'Naamloze handleiding';
      setSaveChipState(false);
      saveMetaDebounced();
    });
  });

  document.getElementById('btnJumpFirstStep').addEventListener('click', () => {
    const steps = state.project?.steps || [];
    if (!steps.length) return;
    state.selectedStepId = steps[0].id;
    state.editingOverview = false;
    renderEditor();
  });

  // Step Sheet Quick Reorder / Duplicate / Delete Buttons
  document.getElementById('btnStepUp').addEventListener('click', () => {
    const sel = getSelectedStep();
    if (sel && sel.idx > 0) moveStep(sel.idx, sel.idx - 1);
  });
  document.getElementById('btnStepDown').addEventListener('click', () => {
    const sel = getSelectedStep();
    const steps = state.project?.steps || [];
    if (sel && sel.idx < steps.length - 1) moveStep(sel.idx, sel.idx + 1);
  });
  document.getElementById('btnStepDup').addEventListener('click', () => {
    const sel = getSelectedStep();
    if (sel) sendIpc('duplicate_step', { id: sel.step.id });
  });
  document.getElementById('btnStepDel').addEventListener('click', () => {
    const sel = getSelectedStep();
    if (!sel) return;
    const steps = state.project?.steps || [];
    // Countdown deletion: deleting slide 12 -> move to 11 -> 10 -> ... -> 1!
    const nextSel = sel.idx > 0
      ? steps[sel.idx - 1]
      : steps[sel.idx + 1] || null;
    state.selectedStepId = nextSel ? nextSel.id : null;
    state.lastSelectedStepIdx = sel.idx > 0 ? sel.idx - 1 : 0;
    sendIpc('delete_step', { id: sel.step.id });
  });

  // Step Sheet Inline Fields
  document.getElementById('inspTitle').addEventListener('input', (e) => {
    autoResizeFallback(e.target);
    const sel = getSelectedStep();
    if (!sel) return;
    sel.step.title = e.target.value;
    const outlineTitle = document.querySelector(`.outline-step[data-id="${sel.step.id}"] .outline-title`);
    if (outlineTitle) outlineTitle.textContent = sel.step.title || `Stap ${sel.idx + 1}`;
    document.getElementById('drawerSub').textContent = sel.step.title || 'Markeringen, video & knopdetails';
    setSaveChipState(false);
    saveStepTextDebounced(sel.step);
  });

  document.getElementById('inspDesc').addEventListener('input', (e) => {
    autoResizeFallback(e.target);
    const sel = getSelectedStep();
    if (!sel) return;
    sel.step.description = e.target.value;
    setSaveChipState(false);
    saveStepTextDebounced(sel.step);
  });

  document.getElementById('inspTip').addEventListener('input', (e) => {
    autoResizeFallback(e.target);
    const sel = getSelectedStep();
    if (!sel) return;
    sel.step.tip = e.target.value;
    document.getElementById('tipCallout').classList.toggle('has-tip', Boolean(e.target.value.trim()));
    setSaveChipState(false);
    saveStepTextDebounced(sel.step);
  });

  document.getElementById('inspTyped').addEventListener('input', (e) => {
    const sel = getSelectedStep();
    if (!sel) return;
    sel.step.typed_text = e.target.value || null;
    setSaveChipState(false);
    saveStepTextDebounced(sel.step);
  });

  document.getElementById('inspKind').addEventListener('change', (e) => {
    const sel = getSelectedStep();
    if (!sel) return;
    sel.step.kind = e.target.value;
    const payload = { id: sel.step.id, kind: sel.step.kind };
    if (sel.step.kind === 'TypeText') {
      sel.step.show_click_indicator = false;
      payload.show_click_indicator = false;
    } else if (sel.step.kind === 'LeftClick' || sel.step.kind === 'RightClick' || sel.step.kind === 'DoubleClick') {
      sel.step.show_click_indicator = true;
      payload.show_click_indicator = true;
    }
    sendIpc('update_step', payload);
    renderEditor();
  });

  document.getElementById('inspMaskTyped').addEventListener('change', (e) => {
    const sel = getSelectedStep();
    if (!sel) return;
    sel.step.mask_typed_text = e.target.checked;
    sendIpc('update_step', { id: sel.step.id, mask_typed_text: sel.step.mask_typed_text });
  });

  document.getElementById('btnDismissMisclick').addEventListener('click', () => {
    const sel = getSelectedStep();
    if (!sel) return;
    sel.step.flagged_misclick = false;
    sendIpc('update_step', { id: sel.step.id, flagged_misclick: false });
    renderEditor();
  });

  // Docked Media Toolbar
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
      renderFocusStage(state.project.steps);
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

  document.getElementById('btnQuickRecognize').addEventListener('click', () => {
    const sel = getSelectedStep();
    if (sel && sel.step.screenshot_file) sendIpc('vision_step', { id: sel.step.id });
  });

  document.getElementById('btnClearBlurs').addEventListener('click', () => {
    const sel = getSelectedStep();
    if (!sel) return;
    sel.step.blur_rects = [];
    sendIpc('update_step', { id: sel.step.id, blur_rects: [] });
  });

  // Bottom Stepper Navigation
  document.getElementById('btnPrevStep').addEventListener('click', () => stepBy(-1));
  document.getElementById('btnNextStep').addEventListener('click', () => stepBy(1));

  // Interactive Screenshot Click & Drag-to-Blur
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
      if (sel.step.kind === 'TypeText' && !sel.step.show_click_indicator) {
        // On typing steps, clicking repositions the zoom focus & input-field highlight frame
        // WITHOUT placing a click bullseye over the typed text!
        sel.step.click_pos = [pt.ox, pt.oy];
        const prevRect = sel.step.ui_info?.element_rect;
        const rw = prevRect && prevRect.w > 0.03 && prevRect.w < 0.70 ? prevRect.w : 0.24;
        const rh = prevRect && prevRect.h > 0.015 && prevRect.h < 0.25 ? prevRect.h : 0.048;
        const newRect = {
          x: Math.max(0, Math.min(1 - rw, pt.ox - rw / 2)),
          y: Math.max(0, Math.min(1 - rh, pt.oy - rh / 2)),
          w: rw,
          h: rh,
        };
        if (!sel.step.ui_info) sel.step.ui_info = {};
        sel.step.ui_info.element_rect = newRect;
        sel.step.show_element_highlight = true;
        applyStageOverlays(sel.step, sel.idx + 1);
        syncOptionsDrawer(sel);
        sendIpc('update_step', {
          id: sel.step.id,
          click_pos: [pt.ox, pt.oy],
          element_rect: newRect,
          show_element_highlight: true,
        });
      } else {
        sel.step.click_pos = [pt.ox, pt.oy];
        sel.step.show_click_indicator = true;
        applyStageOverlays(sel.step, sel.idx + 1);
        syncOptionsDrawer(sel);
        sendIpc('update_step', {
          id: sel.step.id,
          click_pos: [pt.ox, pt.oy],
          show_click_indicator: true,
        });
      }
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

  // Slide-over Opties Drawer Controls
  document.getElementById('inspShowClick').addEventListener('change', (e) => {
    const sel = getSelectedStep();
    if (!sel) return;
    sel.step.show_click_indicator = e.target.checked;
    if (state.editorMode === 'step') applyStageOverlays(sel.step, sel.idx + 1);
    else renderDocumentView(state.project.steps);
    sendIpc('update_step', { id: sel.step.id, show_click_indicator: sel.step.show_click_indicator });
  });

  document.getElementById('inspShowHighlight').addEventListener('change', (e) => {
    const sel = getSelectedStep();
    if (!sel) return;
    sel.step.show_element_highlight = e.target.checked;
    if (state.editorMode === 'step') applyStageOverlays(sel.step, sel.idx + 1);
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

  document.getElementById('btnVisionStep').addEventListener('click', () => {
    const sel = getSelectedStep();
    hidePopoverSafe('optionsDrawer');
    if (sel) sendIpc('vision_step', { id: sel.step.id });
  });

  // Export Modal Controls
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
  document.querySelectorAll('[data-import-brand]').forEach((btn) => {
    btn.addEventListener('click', () => sendIpc('import_brand', { target: btn.dataset.importBrand || 'all' }));
  });
  document.querySelectorAll('[data-clear-brand]').forEach((btn) => {
    btn.addEventListener('click', () => sendIpc('clear_brand', { target: btn.dataset.clearBrand || 'all' }));
  });
  document.getElementById('btnSettingsClearBrand').addEventListener('click', () => sendIpc('clear_brand', { target: 'all' }));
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

  // Settings Modal Tabs & Inputs
  document.querySelectorAll('#settingsTabs .modal-tab').forEach((tab) => {
    tab.addEventListener('click', () => {
      document.querySelectorAll('#settingsTabs .modal-tab').forEach((t) => t.classList.remove('active'));
      tab.classList.add('active');
      document.querySelectorAll('.stab-panel').forEach((p) => (p.hidden = true));
      document.getElementById(`stab-${tab.dataset.stab}`).hidden = false;
    });
  });

  document.querySelectorAll('input[name="builtinPreset"]').forEach((r) => {
    r.addEventListener('change', () => {
      if (!state.settings) return;
      state.settings.ai.builtin_preset = r.value;
      syncSettingsDialogValues();
      syncAiMenuState();
    });
  });

  document.getElementById('btnSettingsInstallAi').addEventListener('click', () => {
    const preset = state.settings?.ai?.builtin_preset || 'Qwen05B';
    sendIpc('install_builtin_ai', { preset });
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

  // Keyboard Shortcuts (incl. Ctrl+Z Undo & Ctrl+Y / Ctrl+Shift+Z Redo)
  document.addEventListener('keydown', (e) => {
    const mod = e.ctrlKey || e.metaKey;
    const key = e.key.toLowerCase();
    const activeTag = (document.activeElement?.tagName || '').toLowerCase();
    const inTextField = activeTag === 'input' || activeTag === 'textarea';

    if (mod && key === 's') {
      e.preventDefault();
      setSaveChipState(false);
      sendIpc('save_now');
    } else if (mod && key === 'z' && !e.shiftKey) {
      if (!inTextField && state.view === 'editor' && state.canUndo) {
        e.preventDefault();
        sendIpc('undo');
      }
    } else if ((mod && key === 'y') || (mod && e.shiftKey && key === 'z')) {
      if (!inTextField && state.view === 'editor' && state.canRedo) {
        e.preventDefault();
        sendIpc('redo');
      }
    } else if (mod && e.key === '\\') {
      e.preventDefault();
      toggleRail();
    } else if (e.key === 'Escape' && state.railOverlayOpen) {
      closeRailOverlayIfNarrow();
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
  if (sel && nextIdx === sel.idx) return;

  flushPendingStepTextSave();
  // Blur any focused inline input/textarea so setValSafe always populates the new step cleanly
  const active = document.activeElement;
  if (active && (active.tagName === 'TEXTAREA' || active.tagName === 'INPUT') && active.closest('#stepSheet')) {
    active.blur();
  }

  state.selectedStepId = steps[nextIdx].id;
  state.editingOverview = false;
  state.editorMode = 'step';
  renderViewVisibility();
  renderEditor();
}

document.addEventListener('DOMContentLoaded', () => {
  wireEvents();
  sendIpc('init');
});
