/* ============================================================================
   GUIDESLIDE v0.9 — Living Document Frontend Controller
   100% local click/Windows capture studio with Windows OCR Foto-controle &
   single-step button recognition, WCAG-aware theming, WAI-ARIA toolbar/tabs,
   rAF-coalesced canvas overlays, key-reconciled lists & instant save queue.
   ============================================================================ */

const state = {
  project: null,
  projectId: null,
  projectDirName: '',
  settings: null,
  settingsDraft: null,
  library: [],
  librarySort: 'newest',
  recording: false,
  paused: false,
  canUndo: false,
  canRedo: false,
  forceSyncInputs: false,
  appVersion: '0.9.3',
  installModeLabel: '',
  isMsix: false,
  isElevated: false,
  usingFallbackLibrary: false,
  elevatedWindowApp: null,
  latestUpdate: null,
  updateChecking: false,
  updateError: null,
  queuedToasts: [],
  effectiveLanguage: 'nl',
  detectedSystemLanguage: 'nl',
  lastSyncedStepId: null,

  view: 'editor',        // 'library' | 'editor'
  editorMode: 'step',    // 'step' | 'document'
  selectedStepId: null,
  lastRenderedStepId: null,
  lastSelectedStepIdx: 0,
  cancellingProgress: false,
  progressWasOpen: false,
  editingOverview: false,
  railCollapsed: false,
  railOverlayOpen: false,

  tool: 'move',          // 'move' | 'box' | 'blur'
  imgRev: 1,
  logoRev: 1,
  lastLogoSig: '',
  draggingStepId: null,
  stepReorderDrag: null,
  suppressStepClickUntil: 0,
  draggingZoom: false,
  recognizingStepId: null,
  blurDrag: null,
  boxDrag: null,
  boxEditDrag: null,
  panDrag: null,
  arrowDrag: null,
  userPannedSteps: new Set(),
  pendingConfirm: null,
  lastRecordedLabel: '',
  outlineSignature: '',
  stageLoadToken: 0,
  rafOverlayId: 0,
  pendingOverlayArgs: null,
  bootReady: false,
  stoppingRecording: false,
};

function t(key, fallback) {
  return window.GS_I18N ? window.GS_I18N.t(key, fallback) : (fallback ?? key);
}

function diaWord(count) {
  return count === 1 ? t('dia_one', 'dia') : t('dia_many', "dia's");
}

function kindLabel(kind) {
  const map = {
    LeftClick: ['kind_click', 'Klik'],
    RightClick: ['kind_right_click', 'Rechtsklik'],
    DoubleClick: ['kind_double_click', 'Dubbelklik'],
    DragDrop: ['kind_drag', 'Slepen'],
    TypeText: ['kind_type', 'Typen'],
    Shortcut: ['kind_shortcut', 'Sneltoets'],
    ManualNote: ['kind_note', 'Notitie'],
  };
  const entry = map[kind];
  return entry ? t(entry[0], entry[1]) : kind;
}

function formatAppCrumb(appName) {
  const clean = (appName || '').trim();
  if (!clean) return '';
  const low = clean.toLowerCase();
  if (low === 'taakbalk') return 'op de Taakbalk';
  if (low === 'bureaublad') return 'op het Bureaublad';
  if (low === 'taskbar' || low === 'desktop') return `on ${clean}`;
  return `in ${clean}`;
}

/* --- Bounded Decoded Image Preload Cache (cap 12 for low 4K RAM footprint) --- */
const preloadedShots = new Map();
const MAX_PRELOADED_SHOTS = 12;

function setPreloadedShot(url, loader) {
  if (!url) return;
  if (preloadedShots.has(url)) {
    preloadedShots.delete(url);
  } else if (preloadedShots.size >= MAX_PRELOADED_SHOTS) {
    const firstKey = preloadedShots.keys().next().value;
    if (firstKey) preloadedShots.delete(firstKey);
  }
  preloadedShots.set(url, loader);
}

function stepShotKey(step) {
  const blurSig = (step.blur_rects || [])
    .map((b) => `${b.x.toFixed(3)},${b.y.toFixed(3)},${b.w.toFixed(3)},${b.h.toFixed(3)}`)
    .join(';');
  return `${state.projectDirName}|${step.screenshot_file || ''}|${blurSig}`;
}

function stepShotUrl(step, thumb = false) {
  const k = encodeURIComponent(stepShotKey(step));
  return `/api/shot/${encodeURIComponent(step.id)}?${thumb ? 'thumb=1&' : ''}k=${k}`;
}

function preloadShot(url) {
  if (!url || preloadedShots.has(url)) return;
  const loader = new Image();
  loader.decoding = 'async';
  loader.fetchPriority = 'low';
  loader.src = url;
  const markReady = () => setPreloadedShot(url, loader);
  if (typeof loader.decode === 'function') {
    loader.decode().then(markReady).catch(() => {
      if (loader.complete && loader.naturalWidth > 0) markReady();
    });
  } else {
    loader.onload = markReady;
  }
}

function dismissBootOverlay() {
  if (state.bootReady) return;
  state.bootReady = true;
  const overlay = document.getElementById('appBootOverlay');
  if (!overlay || overlay.hidden) return;
  overlay.setAttribute('aria-busy', 'false');
  overlay.classList.add('is-fading');
  setTimeout(() => {
    overlay.hidden = true;
    overlay.classList.remove('is-fading');
  }, 190);
}

function setStopButtonBusy(busy) {
  state.stoppingRecording = Boolean(busy);
  const btn = document.getElementById('btnRecStop');
  const shotBtn = document.getElementById('btnRecShot');
  const pauseBtn = document.getElementById('btnRecPause');
  const icon = document.getElementById('recStopIcon');
  const spin = document.getElementById('recStopSpinner');
  const lbl = document.getElementById('recStopLabel');
  if (shotBtn) shotBtn.disabled = state.stoppingRecording;
  if (pauseBtn) pauseBtn.disabled = state.stoppingRecording;
  if (!btn) return;
  btn.disabled = state.stoppingRecording;
  btn.setAttribute('aria-busy', state.stoppingRecording ? 'true' : 'false');
  if (icon) icon.style.display = state.stoppingRecording ? 'none' : '';
  if (spin) spin.hidden = !state.stoppingRecording;
  if (lbl) {
    lbl.textContent = state.stoppingRecording
      ? t('rec_stopping', 'Afronden…')
      : t('rec_stop', 'Stop');
  }
}

function setStageLoading(loading, step) {
  const mask = document.getElementById('shotCropMask');
  const overlay = document.getElementById('stageLoadingOverlay');
  if (mask) {
    mask.classList.toggle('is-loading', Boolean(loading));
    mask.setAttribute('aria-busy', loading ? 'true' : 'false');
    if (loading && step && step.image_width > 0 && step.image_height > 0) {
      mask.style.width = '';
      mask.style.height = '';
      const crop = computeNormalizedCrop(step);
      const natAspect = step.image_width / step.image_height;
      const cropAspect = Math.max(0.45, Math.min(2.6, (crop.w / Math.max(0.01, crop.h)) * natAspect));
      mask.style.aspectRatio = cropAspect.toFixed(4);
    } else if (!loading) {
      mask.style.aspectRatio = '';
    }
  }
  if (overlay) {
    overlay.hidden = !loading;
  }
  if (loading) {
    const marker = document.getElementById('clickMarker');
    const dragSvg = document.getElementById('stageDragSvg');
    const fieldBox = document.getElementById('fieldHighlight');
    if (marker) marker.hidden = true;
    if (dragSvg) {
      dragSvg.style.display = 'none';
      dragSvg.dataset.sig = '';
      dragSvg.innerHTML = '';
    }
    if (fieldBox) fieldBox.hidden = true;
  }
}

function wireProgressiveImg(imgEl, wrapperEl, onErrorFallback) {
  if (!imgEl || !wrapperEl) return;
  if (imgEl.complete && imgEl.naturalWidth > 0) {
    wrapperEl.classList.remove('is-loading');
    return;
  }
  wrapperEl.classList.add('is-loading');
  const done = () => wrapperEl.classList.remove('is-loading');
  imgEl.addEventListener('load', done, { once: true });
  imgEl.addEventListener(
    'error',
    () => {
      done();
      if (typeof onErrorFallback === 'function') onErrorFallback();
    },
    { once: true }
  );
}

function prefetchAdjacentShots(steps, idx) {
  for (const offset of [1, -1, 2]) {
    const neighbor = steps[idx + offset];
    if (neighbor && neighbor.screenshot_file) {
      preloadShot(stepShotUrl(neighbor, false));
    }
  }
}

const SUPPORTS_FIELD_SIZING = Boolean(window.CSS?.supports?.('field-sizing', 'content'));

function sendIpc(cmd, payload = {}) {
  if (window.ipc && window.ipc.postMessage) {
    window.ipc.postMessage(JSON.stringify({ cmd, payload }));
  }
}

function cloneJson(v) {
  return JSON.parse(JSON.stringify(v));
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

/* --- Dialog Helpers, Light-Dismiss Fallback & Top-Layer Exit --- */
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

function openDialogSafe(dlg) {
  if (!dlg || dlg.open) return;
  dlg.returnValue = '';
  dlg.showModal();
}

async function closeDialogAnimated(dialog, returnValue = '') {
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
  dialog.close(returnValue);
}

function hidePopoverSafe(id) {
  const el = document.getElementById(id);
  if (!el) return;
  if (typeof el.hidePopover === 'function') {
    try { el.hidePopover(); } catch (_) {}
  } else {
    el.hidden = true;
  }
}

function showPopoverSafe(id) {
  const el = document.getElementById(id);
  if (!el) return;
  if (typeof el.showPopover === 'function') {
    try { el.showPopover(); } catch (_) {}
  } else {
    el.hidden = false;
  }
}

function wireDialogs() {
  const outsideDialog = (e, dlg) => {
    const r = dlg.getBoundingClientRect();
    return e.clientX < r.left || e.clientX > r.right || e.clientY < r.top || e.clientY > r.bottom;
  };

  document.querySelectorAll('dialog').forEach((dlg) => {
    dlg.addEventListener('cancel', (ev) => {
      ev.preventDefault();
      closeDialogAnimated(dlg, 'cancel');
    });
    dlg.addEventListener('close', () => {
      const result = dlg.returnValue;
      dlg.returnValue = '';
      if (dlg.id === 'confirmDialog') {
        const fn = result === 'confirm' ? state.pendingConfirm : null;
        state.pendingConfirm = null;
        if (fn) fn();
      } else if (dlg.id === 'settingsDialog' && state.settingsDraft) {
        // Revert any live accent or language preview if cancelled/dismissed without saving
        state.settingsDraft = null;
        applyBrandingAndTheme();
        renderAll();
      }
      flushQueuedToastsIfNoModal();
    });
    if (!('closedBy' in HTMLDialogElement.prototype) && dlg.getAttribute('closedby') === 'any') {
      let pressedOutside = false;
      dlg.addEventListener('pointerdown', (e) => {
        pressedOutside = outsideDialog(e, dlg);
      });
      dlg.addEventListener('pointerup', (e) => {
        if (pressedOutside && outsideDialog(e, dlg)) {
          closeDialogAnimated(dlg, 'dismiss');
        }
        pressedOutside = false;
      });
    }
  });

  document.querySelectorAll('[data-close-dialog]').forEach((btn) => {
    btn.addEventListener('click', () => {
      const dlg = document.getElementById(btn.dataset.closeDialog);
      closeDialogAnimated(dlg, 'cancel');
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
  const rail = document.getElementById('leftRail');
  if (isNarrowViewport()) {
    app.classList.remove('rail-collapsed');
    app.classList.toggle('rail-open-overlay', state.railOverlayOpen);
    backdrop.hidden = !state.railOverlayOpen;
    if (rail) rail.inert = !state.railOverlayOpen;
  } else {
    state.railOverlayOpen = false;
    app.classList.remove('rail-open-overlay');
    app.classList.toggle('rail-collapsed', state.railCollapsed);
    backdrop.hidden = true;
    if (rail) rail.inert = Boolean(state.railCollapsed);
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
  if (lbl) lbl.textContent = saved ? t('saved', 'Opgeslagen') : t('saving', 'Opslaan…');
}

function syncActiveStepIdToBackend() {
  const nextId = state.editingOverview ? null : (state.selectedStepId || null);
  if (nextId !== state.lastSyncedStepId) {
    state.lastSyncedStepId = nextId;
    sendIpc('select_step_sync', { id: nextId });
  }
}

function computeLogoSignature(settings) {
  if (!settings) return '';
  const list = getProfilesList(settings);
  return `${settings.active_profile_id || ''}|` + list.map((p) => `${p.id}:${p.branding?.logo_path || ''}:${p.branding?.logo_source_name || ''}`).join(';');
}

/* --- Rust -> JS Event Receiver --- */
window.__gs_receive = function (msg) {
  const { type, data } = msg;
  switch (type) {
    case 'drag_hover': {
      const show = Boolean(data?.active) && !state.recording;
      if (show) showPopoverSafe('dropOverlay');
      else hidePopoverSafe('dropOverlay');
      break;
    }
    case 'state': {
      const prevRecording = state.recording;
      const prevSettings = state.settings;
      const incomingProjectId = data.project?.id || null;
      const switchedProject = incomingProjectId !== state.projectId;
      const backendForceSync = Boolean(data.force_sync_inputs);

      state.project = data.project;
      state.projectId = incomingProjectId;
      state.projectDirName = data.project_dir_name;
      state.settings = data.settings;
      state.library = data.library || [];
      state.recording = Boolean(data.recording);
      state.paused = Boolean(data.paused);
      state.canUndo = Boolean(data.can_undo);
      state.canRedo = Boolean(data.can_redo);
      if (data.app_version) state.appVersion = data.app_version;
      if (data.install_mode_label) state.installModeLabel = data.install_mode_label;
      state.isMsix = Boolean(data.is_msix);
      state.isElevated = Boolean(data.is_elevated);
      state.usingFallbackLibrary = Boolean(data.using_fallback_library);
      if (data.latest_update !== undefined) state.latestUpdate = data.latest_update;
      if (data.effective_language) state.effectiveLanguage = data.effective_language;
      if (data.detected_system_language) state.detectedSystemLanguage = data.detected_system_language;
      state.imgRev++;

      const nextLogoSig = computeLogoSignature(state.settings);
      if (nextLogoSig !== state.lastLogoSig) {
        state.lastLogoSig = nextLogoSig;
        state.logoRev++;
      }

      if (switchedProject) {
        cancelAllPendingSaves();
        state.forceSyncInputs = true;
        state.editingOverview = false;
        state.selectedStepId = null;
        state.lastSelectedStepIdx = 0;
        state.outlineSignature = '';
        state.recognizingStepId = null;
        state.userPannedSteps.clear();
        preloadedShots.clear();
        if (state.library.length === 0 && !(state.project?.steps?.length)) {
          state.view = 'library';
        }
      } else if (backendForceSync) {
        cancelAllPendingSaves();
        state.forceSyncInputs = true;
        state.recognizingStepId = null;
      } else {
        reapplyPendingEditsToProject();
      }

      if (!prevRecording && state.recording) {
        setStopButtonBusy(false);
        dismissBootOverlay();
        dismissOverlaysForRecording();
        state.lastRecordedLabel = '';
        state.elevatedWindowApp = null;
        const recLastEl = document.getElementById('recLast');
        if (recLastEl) {
          recLastEl.classList.remove('is-elevated');
          recLastEl.textContent = t('rec_click_hint', "Klik op het scherm om dia's vast te leggen");
        }
      } else if (prevRecording && !state.recording) {
        setStopButtonBusy(false);
        state.elevatedWindowApp = null;
      } else if (!state.recording && state.stoppingRecording) {
        setStopButtonBusy(false);
      }

      if (state.settingsDraft && document.getElementById('settingsDialog')?.open) {
        mergeExternalSettingsIntoDraft(state.settingsDraft, state.settings, prevSettings);
      }

      ensureSelectionValid();
      syncActiveStepIdToBackend();
      applyBrandingAndTheme();
      renderAll();
      state.forceSyncInputs = false;
      setSaveChipState(!pendingMetaDirty && pendingStepSaves.size === 0);
      if (prevRecording && !state.recording) {
        flushQueuedToastsIfNoModal();
      }
      break;
    }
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
      if (document.activeElement && ['inspTitle', 'inspDesc', 'inspTip'].includes(document.activeElement.id)) {
        document.activeElement.blur();
      }
      state.selectedStepId = data.id;
      state.editingOverview = false;
      state.view = 'editor';
      renderViewVisibility();
      renderEditor();
      if (state.editorMode === 'document') {
        requestAnimationFrame(() => {
          const target = document.getElementById(`doc-step-${data.id}`);
          if (target) target.scrollIntoView({ behavior: 'smooth', block: 'start' });
        });
      }
      break;
    case 'switch_view':
      if (document.activeElement && ['inspTitle', 'inspDesc', 'inspTip'].includes(document.activeElement.id)) {
        document.activeElement.blur();
      }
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
        openDialogSafe(document.getElementById('exportDialog'));
      } else if (data.modal === 'settings') {
        openSettingsModal(data.stab || 'branding');
      } else if (data.modal === 'translate') {
        openTranslateDialog();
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
      state.elevatedWindowApp = null;
      renderRecorderPill();
      break;
    case 'elevated_window':
      state.elevatedWindowApp = data?.app || null;
      renderRecorderPill();
      break;
    case 'recording_elevated_notice': {
      const count = Number(data?.count || 0);
      const appName = data?.app || 'Windows-beheerprogramma';
      const baseSummary = `${count} ${diaWord(count)} opgeslagen.`;
      const actions = !state.isMsix && !state.isElevated
        ? [
            {
              label: t('relaunch_admin_btn', 'Opnieuw starten als administrator…'),
              onClick: () => {
                flushAllPendingSaves();
                sendIpc('relaunch_as_admin');
              },
            },
          ]
        : [];
      const extraMsg = state.isMsix
        ? `${baseSummary} '${appName}' draait met beheerdersrechten, waardoor Windows klikken daarop blokkeert. Gebruik de cameraknop in de opnamebalk of open GuideSlide via Start → rechtermuisknop → 'Als administrator uitvoeren'.`
        : `${baseSummary} '${appName}' draait met beheerdersrechten, waardoor Windows automatische klikken blokkeert. Wil je ook klikken in dit venster opnemen?`;
      showToast('info', 'Beheervenster herkend tijdens opname', extraMsg, actions, { duration: 13000 });
      break;
    }
    case 'progress':
      showProgress(data.progress, data.text, Boolean(data.cancellable));
      break;
    case 'export_done': {
      hideProgress();
      const isGuideSlideBundle = String(data.path || '').toLowerCase().endsWith('.guideslide');
      const actions = isGuideSlideBundle
        ? [{ label: t('open_folder', 'Open map'), onClick: () => sendIpc('open_path', { path: data.folder }) }]
        : [
            { label: t('open_file', 'Open bestand'), onClick: () => sendIpc('open_path', { path: data.path }) },
            { label: t('open_folder', 'Open map'), onClick: () => sendIpc('open_path', { path: data.folder }) },
          ];
      showToast('success', `${data.label} ${t('saved_suffix', 'opgeslagen')}`, data.path, actions);
      break;
    }
    case 'toast':
      if (data.clear_progress) {
        hideProgress();
        if (state.recognizingStepId) {
          state.recognizingStepId = null;
          syncRecognizeButtonState();
        }
      }
      showToast(data.kind || 'info', data.title || '', data.message || '');
      break;
    case 'update_status':
      state.updateChecking = Boolean(data.checking);
      if (data.info) state.latestUpdate = data.info;
      state.updateError = data.error || null;
      renderUpdateIndicators();
      syncUpdatesTab();
      break;
    case 'update_available':
      if (data.info) state.latestUpdate = data.info;
      renderUpdateIndicators();
      syncUpdatesTab();
      if (!state.isMsix && !state.recording && state.latestUpdate?.update_available) {
        const ver = state.latestUpdate.latest_version;
        showToast(
          'info',
          `Update v${ver} beschikbaar`,
          'Er staat een nieuwe versie van GuideSlide klaar met verbeteringen.',
          [
            {
              label: t('update_now', 'Nu bijwerken'),
              onClick: () => {
                flushAllPendingSaves();
                sendIpc('install_update');
              },
            },
            {
              label: 'Details',
              onClick: () => openSettingsModal('updates'),
            },
          ],
          { suppressWhenModalOpen: true, duration: 14000 }
        );
      }
      break;
    case 'error':
      if (data.clear_progress !== false) {
        hideProgress();
        if (state.recognizingStepId) {
          state.recognizingStepId = null;
          syncRecognizeButtonState();
        }
      }
      showToast('error', 'Melding', data.message || 'Er ging iets mis.');
      break;
    case 'settings_bundle_done':
      handleSettingsBundleDone(data);
      break;
    case 'brand_action_done':
      handleBrandActionDone(data);
      break;
  }
};

function getProfilesList(s) {
  if (!s) return [];
  if (Array.isArray(s.profiles) && s.profiles.length > 0) return s.profiles;
  return [{ id: 'default', name: 'Standaard', branding: s.branding || {} }];
}

function getActiveProfile(s) {
  const list = getProfilesList(s);
  if (!list.length) return null;
  return list.find((p) => p.id === s.active_profile_id) || list[0];
}

function syncActiveProfileBranding(s) {
  if (!s) return;
  const active = getActiveProfile(s);
  if (active) {
    s.active_profile_id = active.id;
    s.branding = cloneJson(active.branding);
  }
}

function mergeExternalSettingsIntoDraft(draft, fresh, prevSaved) {
  if (!draft || !fresh) return;
  const freshList = getProfilesList(fresh);
  const prevDraftById = new Map(getProfilesList(draft).map((p) => [p.id, p]));
  const prevSavedById = new Map(getProfilesList(prevSaved).map((p) => [p.id, p]));
  const prevDraftActiveId = draft.active_profile_id;
  const hadNewProfileAdded = freshList.length > prevDraftById.size;

  draft.profiles = freshList.map((fp) => {
    const prev = prevDraftById.get(fp.id);
    if (!prev) return cloneJson(fp);
    const merged = cloneJson(prev);
    const prevDisk = prevSavedById.get(fp.id);
    merged.branding.logo_path = fp.branding.logo_path;
    merged.branding.logo_source_name = fp.branding.logo_source_name;
    merged.branding.docx_template_path = fp.branding.docx_template_path;
    merged.branding.docx_source_name = fp.branding.docx_source_name;
    merged.branding.pptx_template_path = fp.branding.pptx_template_path;
    merged.branding.pptx_source_name = fp.branding.pptx_source_name;
    merged.branding.template_source_name = fp.branding.template_source_name;
    merged.branding.font_name = fp.branding.font_name;
    const diskColorChanged =
      !prevDisk ||
      JSON.stringify(prevDisk.branding?.accent_color) !== JSON.stringify(fp.branding?.accent_color);
    if (diskColorChanged) {
      merged.branding.accent_color = [...(fp.branding.accent_color || [43, 89, 240])];
    }
    return merged;
  });

  if (hadNewProfileAdded || !draft.profiles.some((p) => p.id === prevDraftActiveId)) {
    draft.active_profile_id = fresh.active_profile_id;
  }
  syncActiveProfileBranding(draft);
}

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

function resolveActiveLangForUi() {
  const activeSettings = state.settingsDraft || state.settings;
  const pref = activeSettings?.language || 'auto';
  if (!pref || pref === 'auto') {
    return state.detectedSystemLanguage || state.effectiveLanguage || 'nl';
  }
  return pref;
}

/* --- WCAG 2.1 Relative Luminance & Contrast Helpers --- */
function srgbToLinear(c8) {
  const s = Math.min(255, Math.max(0, c8)) / 255;
  return s <= 0.03928 ? s / 12.92 : ((s + 0.055) / 1.055) ** 2.4;
}

function relativeLuminance(r, g, b) {
  return 0.2126 * srgbToLinear(r) + 0.7152 * srgbToLinear(g) + 0.0722 * srgbToLinear(b);
}

function contrastRatio(lum1, lum2) {
  const hi = Math.max(lum1, lum2);
  const lo = Math.min(lum1, lum2);
  return (hi + 0.05) / (lo + 0.05);
}

function applyBrandingAndTheme() {
  const activeSettings = state.settingsDraft || state.settings;
  if (!activeSettings) return;
  const root = document.documentElement;
  const dark = Boolean(state.settings?.dark_mode);
  root.dataset.theme = dark ? 'dark' : 'light';
  root.style.colorScheme = dark ? 'dark' : 'light';

  const activeProf = getActiveProfile(activeSettings);
  const [r, g, b] = activeProf?.branding?.accent_color || activeSettings.branding?.accent_color || [43, 89, 240];
  root.style.setProperty('--accent-r', r);
  root.style.setProperty('--accent-g', g);
  root.style.setProperty('--accent-b', b);

  // Accessible ink color for text/numbers rendered directly on `--accent` circles & badges
  const accentLum = relativeLuminance(r, g, b);
  root.style.setProperty('--accent-ink', accentLum > 0.42 ? '#191715' : '#ffffff');

  // WCAG-contrast-safe `--accent-ui` foreground on dark (#252321) and light (#ffffff) surfaces
  let ur = r;
  let ug = g;
  let ub = b;
  if (dark) {
    const darkSurfaceLum = relativeLuminance(37, 35, 33);
    for (let step = 0; step < 12 && contrastRatio(relativeLuminance(ur, ug, ub), darkSurfaceLum) < 4.6; step++) {
      ur = Math.round(ur + (255 - ur) * 0.22);
      ug = Math.round(ug + (255 - ug) * 0.22);
      ub = Math.round(ub + (255 - ub) * 0.22);
    }
  } else {
    const lightSurfaceLum = 1.0;
    for (let step = 0; step < 10 && contrastRatio(relativeLuminance(ur, ug, ub), lightSurfaceLum) < 3.2; step++) {
      ur = Math.round(ur * 0.84);
      ug = Math.round(ug * 0.84);
      ub = Math.round(ub * 0.84);
    }
  }
  root.style.setProperty('--accent-ui-r', ur);
  root.style.setProperty('--accent-ui-g', ug);
  root.style.setProperty('--accent-ui-b', ub);

  const btnLight = document.getElementById('btnThemeLight');
  const btnDark = document.getElementById('btnThemeDark');
  if (btnLight) {
    btnLight.classList.toggle('active', !dark);
    btnLight.setAttribute('aria-pressed', !dark ? 'true' : 'false');
  }
  if (btnDark) {
    btnDark.classList.toggle('active', dark);
    btnDark.setAttribute('aria-pressed', dark ? 'true' : 'false');
  }

  if (window.GS_I18N) {
    window.GS_I18N.applyDomTranslations(resolveActiveLangForUi(), state.detectedSystemLanguage);
  }
}

function syncPhotoCheckBadge() {
  const badge = document.getElementById('photoCheckBadge');
  const btn = document.getElementById('btnPhotoCheck');
  const steps = state.project?.steps || [];
  const warnCount = steps.filter((s) => s.flagged_misclick || (s.check_note && s.check_note.trim())).length;
  if (badge) {
    badge.hidden = warnCount === 0;
    badge.textContent = String(warnCount);
  }
  if (btn) {
    btn.disabled = steps.length === 0;
  }
}

function syncRecognizeButtonState() {
  const btn = document.getElementById('btnRecognizeBtn');
  if (!btn) return;
  const sel = getSelectedStep();
  if (!sel || !sel.step.screenshot_file || sel.step.kind === 'TypeText') {
    btn.hidden = true;
    btn.disabled = false;
    return;
  }
  btn.hidden = false;
  const busy = state.recognizingStepId === sel.step.id;
  btn.disabled = busy;
  btn.setAttribute('aria-busy', busy ? 'true' : 'false');
  const span = btn.querySelector('span');
  if (span) {
    span.textContent = busy
      ? t('recognize_btn_busy', 'Herkennen…')
      : t('recognize_btn', 'Knop herkennen');
  }
}

function renderAll() {
  document.body.classList.toggle('recording-mode', state.recording);
  document.getElementById('recorderPill').hidden = !state.recording;
  document.getElementById('studioShell').hidden = state.recording;

  if (state.recording) {
    dismissOverlaysForRecording();
    renderRecorderPill();
    return;
  }

  const titleInput = document.getElementById('headerTitleInput');
  if ((state.forceSyncInputs || document.activeElement !== titleInput) && state.project) {
    titleInput.value = state.project.title || '';
  }
  document.getElementById('libCountChip').textContent = state.library.length;

  syncPhotoCheckBadge();
  syncGuideLanguageIndicators();
  syncHistoryButtons();
  renderUpdateIndicators();
  const adminPill = document.getElementById('adminModePill');
  if (adminPill) adminPill.hidden = !state.isElevated;
  syncRailClasses();
  if (state.view === 'library') {
    dismissBootOverlay();
  }
  renderViewVisibility();
  renderLibrary();
  renderEditor();
  if (document.getElementById('settingsDialog')?.open) {
    syncSettingsDialogValues();
  }
  if (document.getElementById('translateDialog')?.open) {
    syncTranslateDialogCta();
  }
  syncExportDialogValues();
}

function renderUpdateIndicators() {
  const avail = !state.isMsix && Boolean(state.latestUpdate?.update_available);
  const ver = state.latestUpdate?.latest_version || '';
  const railBtn = document.getElementById('btnRailUpdate');
  const railLbl = document.getElementById('railUpdateLabel');
  const toggleDot = document.getElementById('railToggleUpdateDot');
  const tabDot = document.getElementById('tabUpdateDot');
  if (railBtn) railBtn.hidden = !avail;
  if (railLbl && avail) {
    const base = t('update_avail_short', 'Update beschikbaar');
    railLbl.textContent = ver ? `${base} (v${ver})` : base;
  }
  if (toggleDot) toggleDot.hidden = !avail;
  if (tabDot) tabDot.hidden = !avail;
}

function resolveGuideLanguage() {
  const raw = (state.project?.language || '').trim().toLowerCase();
  if (raw && raw !== 'auto') return raw.split(/[-_]/)[0];
  return resolveActiveLangForUi();
}

function syncGuideLanguageIndicators() {
  const code = resolveGuideLanguage();
  const meta = window.GS_I18N?.getLangMeta
    ? window.GS_I18N.getLangMeta(code)
    : { code, native: code.toUpperCase() };
  const hdrCode = document.getElementById('guideLangCode');
  const hdrBtn = document.getElementById('btnGuideLang');
  const covLbl = document.getElementById('coverLangLabel');
  if (hdrCode) hdrCode.textContent = meta.code.toUpperCase();
  if (hdrBtn) {
    hdrBtn.title = `${t('guide_lang_tooltip', 'Taal van deze handleiding wijzigen')} (${meta.native})`;
  }
  if (covLbl) covLbl.textContent = meta.native;
}

function syncTranslateDialogCta() {
  const btn = document.getElementById('btnTranslateApply');
  if (!btn) return;
  const mode = document.querySelector('input[name="translateMode"]:checked')?.value || 'quick';
  const copy = Boolean(document.getElementById('translateCreateCopy')?.checked);
  let base =
    mode === 'meta'
      ? t('translate_apply_meta', 'Taal instellen')
      : t('translate_apply_quick', 'Toepassen');
  if (copy) {
    base += t('translate_apply_copy_suffix', ' (kopie)');
  }
  btn.textContent = base;
}

function openTranslateDialog() {
  if (!state.project || state.recording) return;
  flushAllPendingSaves();
  const dlg = document.getElementById('translateDialog');
  const sel = document.getElementById('translateTargetLang');
  const currentCode = resolveGuideLanguage();
  const currentMeta = window.GS_I18N?.getLangMeta
    ? window.GS_I18N.getLangMeta(currentCode)
    : { code: currentCode, native: currentCode.toUpperCase() };

  const curEl = document.getElementById('translateCurrentLang');
  if (curEl) {
    const bdi = curEl.querySelector('bdi') || curEl;
    bdi.textContent = `${currentMeta.native} (${currentMeta.code.toUpperCase()})`;
  }

  if (window.GS_I18N?.populateGuideLanguageSelect) {
    window.GS_I18N.populateGuideLanguageSelect(sel);
  }
  if (sel) {
    const appLang = resolveActiveLangForUi();
    const suggested =
      appLang !== currentMeta.code
        ? appLang
        : currentMeta.code === 'nl'
          ? 'en'
          : 'nl';
    sel.value = suggested;
  }

  const quickRadio = document.getElementById('translateModeQuick');
  if (quickRadio) quickRadio.checked = true;

  const copyCb = document.getElementById('translateCreateCopy');
  if (copyCb) copyCb.checked = false;

  syncTranslateDialogCta();
  openDialogSafe(dlg);
}

function renderRecorderPill() {
  const count = state.project?.steps?.length || 0;
  document.getElementById('recCounter').textContent = `${count} ${diaWord(count)}`;
  document.getElementById('recDot').classList.toggle('paused', state.paused);
  document.getElementById('recLabel').textContent = state.paused
    ? t('rec_paused', 'Pauze')
    : t('rec_status', 'Opname');
  document.getElementById('iconPause').toggleAttribute('hidden', Boolean(state.paused));
  document.getElementById('iconResume').toggleAttribute('hidden', !state.paused);
  const pauseBtn = document.getElementById('btnRecPause');
  if (pauseBtn) pauseBtn.setAttribute('aria-pressed', state.paused ? 'true' : 'false');

  const recLastEl = document.getElementById('recLast');
  const shotBtn = document.getElementById('btnRecShot');
  const showElevatedHint = Boolean(state.elevatedWindowApp && !state.paused);
  if (recLastEl) {
    recLastEl.classList.toggle('is-elevated', showElevatedHint);
    if (showElevatedHint) {
      const msg = `${state.elevatedWindowApp}: ${t('rec_elevated_pill', 'Beheervenster actief — klik op de camera voor een dia')}`;
      recLastEl.textContent = msg;
      recLastEl.title = msg;
    } else if (state.paused) {
      const pausedMsg = t('rec_paused_hint', 'Opname gepauzeerd — klik op Hervat om verder te gaan');
      recLastEl.textContent = pausedMsg;
      recLastEl.title = pausedMsg;
    } else {
      const normalText = state.lastRecordedLabel || t('rec_click_hint', "Klik op het scherm om dia's vast te leggen");
      recLastEl.textContent = normalText;
      recLastEl.title = normalText;
    }
  }
  if (shotBtn) {
    shotBtn.classList.toggle('attention', showElevatedHint);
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

  const isStep = state.editorMode === 'step';
  const stepBtn = document.getElementById('modeStepBtn');
  const docBtn = document.getElementById('modeDocBtn');
  stepBtn.classList.toggle('active', isStep);
  stepBtn.setAttribute('aria-selected', isStep ? 'true' : 'false');
  docBtn.classList.toggle('active', !isStep);
  docBtn.setAttribute('aria-selected', !isStep ? 'true' : 'false');
}

/* ============================================================================
   BIBLIOTHEEK GALLERY (Key-Cached Cards — Zero Cover Reloads on Search/Sort)
   ============================================================================ */
const libraryCardCache = new Map();

function buildLibraryCard(item, isActive) {
  const card = document.createElement('article');
  card.className = 'guide-card' + (isActive ? ' is-active' : '');
  card.tabIndex = 0;
  card.dataset.dirName = item.dir_name;

  const coverVer = encodeURIComponent(item.updated_at || item.updated_label || '1');
  const placeholderHtml = `<div class="guide-cover-placeholder">
       <svg width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.6" aria-hidden="true"><rect x="3" y="3" width="18" height="18" rx="3"/><circle cx="12" cy="12" r="3"/></svg>
       <span>${escapeHtml(t('empty_page', 'Lege pagina'))}</span>
     </div>`;
  const coverHtml = item.has_cover
    ? `<img src="/api/cover/${encodeURIComponent(item.dir_name)}?u=${coverVer}" alt="" loading="lazy" decoding="async">`
    : placeholderHtml;

  const itemLang = (item.language || '').trim().toLowerCase();
  const langMeta = itemLang && window.GS_I18N?.getLangMeta ? window.GS_I18N.getLangMeta(itemLang) : null;
  const langBadgeHtml = itemLang
    ? `<span class="guide-lang-pill-card" title="${escapeHtml(langMeta ? langMeta.native : itemLang.toUpperCase())}">${escapeHtml(itemLang.toUpperCase())}</span>`
    : '';
  const activeBadgeHtml = isActive
    ? `<span class="guide-active-badge">${escapeHtml(t('active_guide_badge', 'Actief'))}</span>`
    : '';
  const subText = (item.subtitle || '').trim();

  card.innerHTML = `
    <div class="guide-cover${item.has_cover ? ' is-loading' : ''}">
      ${coverHtml}
      ${activeBadgeHtml}
      <span class="guide-step-pill">${item.step_count} ${escapeHtml(diaWord(item.step_count))}</span>
      ${langBadgeHtml}
      <div class="guide-hover-actions">
        <button type="button" class="guide-float-btn" data-dup title="${escapeHtml(t('duplicate', 'Dupliceren'))}" aria-label="${escapeHtml(t('duplicate', 'Dupliceren'))}">
          <svg width="13" height="13" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" aria-hidden="true"><rect x="9" y="9" width="13" height="13" rx="2"/><path d="M5 15H4a2 2 0 0 1-2-2V4a2 2 0 0 1 2-2h9a2 2 0 0 1 2 2v1"/></svg>
        </button>
        <button type="button" class="guide-float-btn del" data-del title="${escapeHtml(t('delete', 'Verwijderen'))}" aria-label="${escapeHtml(t('delete', 'Verwijderen'))}">
          <svg width="13" height="13" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" aria-hidden="true"><path d="M3 6h18"/><path d="M19 6v14c0 1-1 2-2 2H7c-1 0-2-1-2-2V6"/><path d="M8 6V4c0-1 1-2 2-2h4c1 0 2 1 2 2v2"/></svg>
        </button>
      </div>
    </div>
    <div class="guide-card-body">
      <div class="guide-card-title"></div>
      ${subText ? '<div class="guide-card-sub"></div>' : ''}
      <div class="guide-card-meta">${escapeHtml(t('updated_prefix', 'Bijgewerkt'))} · ${escapeHtml(item.updated_label)}</div>
    </div>
  `;

  card.querySelector('.guide-card-title').textContent = item.title;
  if (subText) {
    card.querySelector('.guide-card-sub').textContent = subText;
  }
  if (item.has_cover) {
    const coverWrap = card.querySelector('.guide-cover');
    const coverImg = coverWrap?.querySelector('img');
    wireProgressiveImg(coverImg, coverWrap, () => {
      if (coverImg && coverWrap) {
        coverImg.remove();
        coverWrap.insertAdjacentHTML('afterbegin', placeholderHtml);
      }
    });
  }

  const openFn = () => {
    flushAllPendingSaves();
    state.view = 'editor';
    sendIpc('open_library_guide', { dir_name: item.dir_name });
  };

  card.addEventListener('click', (e) => {
    if (e.target.closest('button')) return;
    openFn();
  });
  card.addEventListener('keydown', (e) => {
    if (e.target.closest('button')) return;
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
      t('confirm_del_guide_title', 'Handleiding verwijderen?'),
      `Weet je zeker dat je "${item.title}" definitief uit je bibliotheek wilt verwijderen?`,
      t('confirm_del_guide_ok', 'Definitief verwijderen'),
      () => sendIpc('delete_library_guide', { dir_name: item.dir_name })
    );
  });

  return card;
}

function renderLibrary() {
  if (state.view !== 'library') return;
  const grid = document.getElementById('libraryGrid');
  const searchInput = document.getElementById('libSearch');
  const sortSel = document.getElementById('libSort');
  const countMeta = document.getElementById('libCountMeta');
  const q = (searchInput?.value || '').trim().toLowerCase();
  const sortBy = sortSel?.value || state.librarySort || 'newest';
  state.librarySort = sortBy;

  let list = state.library.filter(
    (item) =>
      !q ||
      item.title.toLowerCase().includes(q) ||
      (item.subtitle || '').toLowerCase().includes(q)
  );

  if (sortBy === 'title') {
    list = [...list].sort((a, b) => (a.title || '').localeCompare(b.title || '', undefined, { sensitivity: 'base' }));
  } else if (sortBy === 'steps') {
    list = [...list].sort((a, b) => (b.step_count || 0) - (a.step_count || 0));
  }

  if (countMeta) {
    if (q) {
      countMeta.textContent = `${list.length} / ${state.library.length}`;
    } else if (state.library.length > 0) {
      countMeta.textContent = `(${state.library.length})`;
    } else {
      countMeta.textContent = '';
    }
  }

  // Prune stale cache entries for deleted guides
  const liveDirs = new Set(state.library.map((i) => i.dir_name));
  for (const dir of libraryCardCache.keys()) {
    if (!liveDirs.has(dir)) libraryCardCache.delete(dir);
  }

  if (list.length === 0) {
    grid.innerHTML = '';
    const empty = document.createElement('div');
    empty.className = 'lib-empty-card';
    if (q && state.library.length > 0) {
      empty.innerHTML = `
        <strong>${escapeHtml(t('no_search_results', 'Geen handleidingen komen overeen met je zoekopdracht.'))}</strong>
        <p>"${escapeHtml(searchInput.value.trim())}"</p>
        <button type="button" class="btn btn-surface btn-xs" id="btnClearLibSearch">${escapeHtml(t('clear_search', 'Zoekopdracht wissen'))}</button>
      `;
      empty.querySelector('#btnClearLibSearch').addEventListener('click', () => {
        if (searchInput) {
          searchInput.value = '';
          searchInput.focus();
        }
        renderLibrary();
      });
    } else {
      empty.className = 'craft-sheet lib-empty-sheet';
      empty.innerHTML = `
        <div class="lib-empty-icon" aria-hidden="true">
          <svg width="26" height="26" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.65" stroke-linecap="round" stroke-linejoin="round"><path d="M4 19.5v-15A2.5 2.5 0 0 1 6.5 2H20v20H6.5a2.5 2.5 0 0 1 0-5H20"/><path d="M9 10h6"/><path d="M12 7v6"/></svg>
        </div>
        <h2 class="craft-serif-h2">${escapeHtml(t('empty_lib_title', 'Geen handleidingen'))}</h2>
        <p class="lib-empty-sub">${escapeHtml(t('empty_lib_sub', 'Start een opname of importeer een bestand.'))}</p>
        <div class="empty-actions">
          <button type="button" class="btn btn-record-lg" id="btnEmptyLibRecord">
            <span class="rec-mini-dot" aria-hidden="true"></span>
            <span>${escapeHtml(t('new_recording', 'Nieuwe opname'))}</span>
          </button>
          <button type="button" class="btn btn-surface" id="btnEmptyLibImport">${escapeHtml(t('import_manual', 'Handleiding importeren…'))}</button>
        </div>
      `;
      empty.querySelector('#btnEmptyLibRecord').addEventListener('click', () => {
        flushAllPendingSaves();
        sendIpc('start_recording', { new_guide: true });
      });
      empty.querySelector('#btnEmptyLibImport').addEventListener('click', () => {
        flushAllPendingSaves();
        sendIpc('open_project_file');
      });
    }
    grid.appendChild(empty);
    return;
  }

  const activeLang = resolveActiveLangForUi();
  const frag = document.createDocumentFragment();
  for (const item of list) {
    const isActive = item.dir_name === state.projectDirName;
    const sig = `${activeLang}|${isActive ? 1 : 0}|${item.title}|${item.subtitle || ''}|${item.step_count}|${item.updated_at || item.updated_label}|${item.has_cover ? 1 : 0}|${item.language || ''}`;
    let cached = libraryCardCache.get(item.dir_name);
    if (!cached || cached.sig !== sig) {
      cached = { sig, el: buildLibraryCard(item, isActive) };
      libraryCardCache.set(item.dir_name, cached);
    }
    frag.appendChild(cached.el);
  }
  grid.replaceChildren(frag);
}

/* ============================================================================
   EDITOR RENDERING (Key-Reconciled Left Outline + Hero Stage / Document View)
   ============================================================================ */
function computeCoverDotCoords(step) {
  if (!step?.click_pos) return null;
  const [nx, ny] = step.click_pos;
  const iw = step.image_width || 16;
  const ih = step.image_height || 9;
  const imgAspect = iw / Math.max(1, ih);
  const boxAspect = 46 / 30;
  let u = nx;
  let v = ny;
  if (imgAspect > boxAspect) {
    const scale = imgAspect / boxAspect;
    u = (nx - 0.5) * scale + 0.5;
  } else if (imgAspect < boxAspect) {
    const scale = boxAspect / imgAspect;
    v = (ny - 0.5) * scale + 0.5;
  }
  return [Math.min(0.95, Math.max(0.05, u)), Math.min(0.95, Math.max(0.05, v))];
}

function computeCoverRectCoords(step, r) {
  if (!r) return null;
  const iw = step.image_width || 16;
  const ih = step.image_height || 9;
  const imgAspect = iw / Math.max(1, ih);
  const boxAspect = 46 / 30;
  let x0 = r.x;
  let y0 = r.y;
  let x1 = r.x + r.w;
  let y1 = r.y + r.h;
  if (imgAspect > boxAspect) {
    const scale = imgAspect / boxAspect;
    x0 = (x0 - 0.5) * scale + 0.5;
    x1 = (x1 - 0.5) * scale + 0.5;
  } else if (imgAspect < boxAspect) {
    const scale = boxAspect / imgAspect;
    y0 = (y0 - 0.5) * scale + 0.5;
    y1 = (y1 - 0.5) * scale + 0.5;
  }
  const cx0 = Math.min(0.96, Math.max(0.02, x0));
  const cy0 = Math.min(0.96, Math.max(0.02, y0));
  const cx1 = Math.min(0.98, Math.max(cx0 + 0.08, x1));
  const cy1 = Math.min(0.98, Math.max(cy0 + 0.12, y1));
  return { x: cx0, y: cy0, w: cx1 - cx0, h: cy1 - cy0 };
}

function updateOutlineThumbIndicator(thumb, step) {
  if (!thumb || !step) return;
  const hasShot = Boolean(step.screenshot_file);
  let dot = thumb.querySelector('.outline-thumb-dot');
  let miniBox = thumb.querySelector('.outline-thumb-box');
  const pt = hasShot && step.show_click_indicator ? computeCoverDotCoords(step) : null;
  const rects = hasShot ? getStepHighlightRects(step) : [];
  if (pt) {
    if (!dot) {
      dot = document.createElement('span');
      dot.className = 'outline-thumb-dot';
      thumb.appendChild(dot);
    }
    dot.style.left = `${pt[0] * 100}%`;
    dot.style.top = `${pt[1] * 100}%`;
  } else if (dot) {
    dot.remove();
  }
  const mb = rects.length > 0 ? computeCoverRectCoords(step, rects[0]) : null;
  if (mb) {
    if (!miniBox) {
      miniBox = document.createElement('span');
      miniBox.className = 'outline-thumb-box';
      thumb.appendChild(miniBox);
    }
    miniBox.style.left = `${mb.x * 100}%`;
    miniBox.style.top = `${mb.y * 100}%`;
    miniBox.style.width = `${mb.w * 100}%`;
    miniBox.style.height = `${mb.h * 100}%`;
  } else if (miniBox) {
    miniBox.remove();
  }
}

function syncOutlineClickDot(step) {
  if (!step) return;
  const thumb = document.querySelector(`.outline-step[data-id="${CSS.escape(step.id)}"] .outline-thumb`);
  updateOutlineThumbIndicator(thumb, step);
}

function renderEditor() {
  if (!state.project) return;
  const steps = state.project.steps || [];

  const railOutline = document.getElementById('railOutline');
  if (railOutline) {
    railOutline.hidden = state.library.length === 0 && steps.length === 0 && state.view === 'library';
  }

  document.getElementById('sidebarGuideTitle').textContent = state.project.title || t('untitled_manual', 'Naamloze handleiding');
  document.getElementById('sidebarGuideMeta').textContent = `${t('cover_page', 'Voorblad')} · ${steps.length} ${diaWord(steps.length)}`;
  document.getElementById('btnSelectOverview').classList.toggle(
    'active',
    state.view === 'editor' && state.editorMode === 'step' && state.editingOverview
  );
  const contBtn = document.getElementById('btnContinueRecord');
  if (contBtn) contBtn.hidden = steps.length === 0;

  syncActiveStepIdToBackend();
  syncPhotoCheckBadge();

  const emptyEl = document.getElementById('emptyStage');
  const focusEl = document.getElementById('focusStage');
  const docEl = document.getElementById('documentStage');

  // Render hero stage BEFORE sidebar thumbnails so LCP image gets first priority!
  if (steps.length === 0 && !state.editingOverview) {
    if (state.editorMode === 'document') {
      emptyEl.hidden = true;
      focusEl.hidden = true;
      docEl.hidden = false;
      renderDocumentView(steps);
    } else {
      emptyEl.hidden = false;
      focusEl.hidden = true;
      docEl.hidden = true;
    }
    dismissBootOverlay();
    renderOutlineList(steps);
    return;
  }

  emptyEl.hidden = true;

  if (state.editorMode === 'document') {
    focusEl.hidden = true;
    docEl.hidden = false;
    renderDocumentView(steps);
    dismissBootOverlay();
  } else {
    docEl.hidden = true;
    focusEl.hidden = false;
    renderFocusStage(steps);
  }
  renderOutlineList(steps);
}

function clearStepReorderMarkers() {
  document.querySelectorAll('#stepList .outline-step').forEach((c) => {
    c.classList.remove('drag-over-before', 'drag-over-after');
  });
}

function updateStepReorderDropTarget(d, clientY) {
  const listEl = document.getElementById('stepList');
  if (!listEl) return;
  const rows = Array.from(listEl.querySelectorAll('.outline-step'));
  const n = rows.length;
  if (n < 2) return;
  let insertPos = n;
  for (let i = 0; i < n; i++) {
    const r = rows[i].getBoundingClientRect();
    if (clientY < r.top + r.height * 0.5) {
      insertPos = i;
      break;
    }
  }
  clearStepReorderMarkers();
  if (insertPos === d.fromIdx || insertPos === d.fromIdx + 1) {
    d.toIdx = d.fromIdx;
    return;
  }
  if (insertPos < n) {
    rows[insertPos].classList.add('drag-over-before');
  } else {
    rows[n - 1].classList.add('drag-over-after');
  }
  d.toIdx = insertPos > d.fromIdx ? insertPos - 1 : insertPos;
}

function runStepReorderAutoScroll() {
  const d = state.stepReorderDrag;
  if (!d || !d.active) return;
  const listEl = document.getElementById('stepList');
  if (listEl) {
    const lr = listEl.getBoundingClientRect();
    const edge = 36;
    if (d.lastClientY < lr.top + edge && listEl.scrollTop > 0) {
      listEl.scrollTop -= 7;
      updateStepReorderDropTarget(d, d.lastClientY);
    } else if (d.lastClientY > lr.bottom - edge && listEl.scrollTop + listEl.clientHeight < listEl.scrollHeight) {
      listEl.scrollTop += 7;
      updateStepReorderDropTarget(d, d.lastClientY);
    }
  }
  d.scrollRaf = requestAnimationFrame(runStepReorderAutoScroll);
}

function stopStepReorder(commit) {
  const d = state.stepReorderDrag;
  if (!d) return;
  state.stepReorderDrag = null;
  state.draggingStepId = null;
  if (d.scrollRaf) cancelAnimationFrame(d.scrollRaf);
  try { d.item.releasePointerCapture(d.pointerId); } catch (_) {}
  d.item.classList.remove('dragging');
  document.body.classList.remove('is-reordering-steps');
  clearStepReorderMarkers();
  if (d.ghost) {
    d.ghost.remove();
    d.ghost = null;
  }
  if (d.active) {
    state.suppressStepClickUntil = Date.now() + 260;
    if (commit && d.toIdx !== d.fromIdx) {
      moveStep(d.fromIdx, d.toIdx);
    }
  }
}

window.addEventListener('pointermove', (ev) => {
  const d = state.stepReorderDrag;
  if (!d || d.pointerId !== ev.pointerId) return;
  if (ev.pointerType === 'mouse' && ev.buttons === 0) {
    stopStepReorder(true);
    return;
  }
  d.lastClientY = ev.clientY;
  if (!d.active) {
    if (Math.hypot(ev.clientX - d.startX, ev.clientY - d.startY) < 5) return;
    d.active = true;
    state.draggingStepId = d.stepId;
    try { d.item.setPointerCapture(ev.pointerId); } catch (_) {}
    d.item.classList.add('dragging');
    document.body.classList.add('is-reordering-steps');
    const ghost = d.item.cloneNode(true);
    ghost.classList.remove('dragging', 'drag-over-before', 'drag-over-after');
    ghost.classList.add('outline-drag-ghost');
    ghost.style.left = `${d.itemLeft}px`;
    ghost.style.width = `${d.itemWidth}px`;
    ghost.style.top = `${ev.clientY - d.offsetY}px`;
    document.body.appendChild(ghost);
    d.ghost = ghost;
    d.scrollRaf = requestAnimationFrame(runStepReorderAutoScroll);
  }
  if (d.ghost) {
    d.ghost.style.top = `${ev.clientY - d.offsetY}px`;
  }
  updateStepReorderDropTarget(d, ev.clientY);
});

window.addEventListener('pointerup', (ev) => {
  const d = state.stepReorderDrag;
  if (!d || d.pointerId !== ev.pointerId) return;
  stopStepReorder(true);
});

window.addEventListener('pointercancel', (ev) => {
  const d = state.stepReorderDrag;
  if (!d || d.pointerId !== ev.pointerId) return;
  stopStepReorder(false);
});

window.addEventListener('blur', () => {
  if (state.stepReorderDrag) stopStepReorder(false);
});

function createOutlineStepElement(step, idx) {
  const item = document.createElement('div');
  item.className = 'outline-step';
  item.tabIndex = 0;
  item.setAttribute('role', 'listitem');
  item.dataset.id = step.id;

  const dragTip = escapeHtml(t('step_drag_tip', 'Sleep om deze dia te verplaatsen'));
  item.innerHTML = `
    <span class="outline-grip" aria-hidden="true" title="${dragTip}">
      <svg width="11" height="14" viewBox="0 0 12 16" fill="currentColor"><circle cx="3.5" cy="3" r="1.25"/><circle cx="8.5" cy="3" r="1.25"/><circle cx="3.5" cy="8" r="1.25"/><circle cx="8.5" cy="8" r="1.25"/><circle cx="3.5" cy="13" r="1.25"/><circle cx="8.5" cy="13" r="1.25"/></svg>
    </span>
    <div class="outline-thumb">
      <span class="outline-num"></span>
    </div>
    <div class="outline-info">
      <div class="outline-title"></div>
      <div class="outline-meta">
        <span class="outline-meta-main"></span>
        <span class="outline-dot-warn" hidden></span>
      </div>
    </div>
  `;

  const selectThisStep = () => {
    flushAllPendingSaves();
    state.view = 'editor';
    state.selectedStepId = item.dataset.id;
    state.editingOverview = false;
    closeRailOverlayIfNarrow();
    renderViewVisibility();
    if (state.editorMode === 'document') {
      syncActiveStepIdToBackend();
      syncOutlineSelection();
      const target = document.getElementById(`doc-step-${item.dataset.id}`);
      if (target) target.scrollIntoView({ behavior: 'smooth', block: 'start' });
    } else {
      renderEditor();
    }
  };

  item.addEventListener('click', () => {
    if (Date.now() < state.suppressStepClickUntil) return;
    selectThisStep();
  });
  item.addEventListener('keydown', (e) => {
    const steps = state.project?.steps || [];
    const curIdx = steps.findIndex((s) => s.id === item.dataset.id);
    if (e.key === 'Enter' || e.key === ' ') {
      e.preventDefault();
      selectThisStep();
    } else if (e.altKey && e.key === 'ArrowUp' && curIdx > 0) {
      e.preventDefault();
      moveStep(curIdx, curIdx - 1);
    } else if (e.altKey && e.key === 'ArrowDown' && curIdx >= 0 && curIdx < steps.length - 1) {
      e.preventDefault();
      moveStep(curIdx, curIdx + 1);
    } else if (!e.altKey && e.key === 'ArrowDown') {
      e.preventDefault();
      item.nextElementSibling?.focus();
    } else if (!e.altKey && e.key === 'ArrowUp') {
      e.preventDefault();
      item.previousElementSibling?.focus();
    }
  });

  // WebView2-safe Pointer Events drag-to-reorder (tracked globally on window, never blocked by native OS file drop!)
  item.addEventListener('pointerdown', (ev) => {
    if (ev.button !== 0) return;
    const steps = state.project?.steps || [];
    if (steps.length < 2) return;
    const fromIdx = steps.findIndex((s) => s.id === item.dataset.id);
    if (fromIdx < 0) return;
    const rect = item.getBoundingClientRect();
    state.stepReorderDrag = {
      stepId: item.dataset.id,
      fromIdx,
      toIdx: fromIdx,
      pointerId: ev.pointerId,
      item,
      startX: ev.clientX,
      startY: ev.clientY,
      lastClientY: ev.clientY,
      offsetY: ev.clientY - rect.top,
      itemLeft: rect.left,
      itemWidth: rect.width,
      active: false,
      ghost: null,
      scrollRaf: 0,
    };
  });

  patchOutlineStepElement(item, step, idx);
  return item;
}

function patchOutlineStepElement(item, step, idx) {
  const isActive =
    state.view === 'editor' &&
    !state.editingOverview &&
    step.id === state.selectedStepId;
  item.classList.toggle('active', isActive);
  item.classList.toggle('single-step', (state.project?.steps?.length || 0) < 2);
  item.setAttribute('aria-current', isActive ? 'step' : 'false');

  const gripEl = item.querySelector('.outline-grip');
  if (gripEl) {
    gripEl.title = t('step_drag_tip', 'Sleep om deze dia te verplaatsen');
  }

  const numEl = item.querySelector('.outline-num');
  if (numEl) numEl.textContent = String(idx + 1);

  const titleEl = item.querySelector('.outline-title');
  if (titleEl) titleEl.textContent = step.title || `${t('dia_badge', 'Dia')} ${idx + 1}`;

  const metaParts = [kindLabel(step.kind)];
  if (step.blur_rects?.length) {
    metaParts.push(`${step.blur_rects.length} ${t('outline_blurred_suffix', 'vervaagd')}`);
  }
  const metaMain = item.querySelector('.outline-meta-main');
  if (metaMain) metaMain.textContent = metaParts.join(' · ');

  const warnEl = item.querySelector('.outline-dot-warn');
  const hasWarn = Boolean(step.flagged_misclick || (step.check_note && step.check_note.trim()));
  if (warnEl) {
    warnEl.hidden = !hasWarn;
    if (hasWarn) warnEl.textContent = `· ${t('outline_check_label', 'Controleer')}`;
  }

  const thumb = item.querySelector('.outline-thumb');
  const hasShot = Boolean(step.screenshot_file);
  const nextUrl = hasShot ? stepShotUrl(step, true) : '';
  if (thumb && thumb.dataset.shotUrl !== nextUrl) {
    thumb.dataset.shotUrl = nextUrl;
    const existingImg = thumb.querySelector('img');
    const existingSvg = thumb.querySelector('svg');
    if (hasShot) {
      if (existingSvg) existingSvg.remove();
      const img = existingImg || document.createElement('img');
      img.alt = '';
      img.draggable = false;
      img.loading = 'lazy';
      img.decoding = 'async';
      img.src = nextUrl;
      if (!existingImg) thumb.insertBefore(img, thumb.firstChild);
      wireProgressiveImg(img, thumb);
    } else {
      if (existingImg) existingImg.remove();
      thumb.classList.remove('is-loading');
      if (!existingSvg) {
        thumb.insertAdjacentHTML(
          'afterbegin',
          '<svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" style="color:var(--ink-muted)" aria-hidden="true"><path d="M14 2H6a2 2 0 0 0-2 2v16a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2V8z"/><polyline points="14 2 14 8 20 8"/></svg>'
        );
      }
    }
  }

  // Update accurate cover-projected click dot & highlight mini-box
  updateOutlineThumbIndicator(thumb, step);
}

function renderOutlineList(steps) {
  const listEl = document.getElementById('stepList');

  if (steps.length === 0) {
    state.outlineSignature = '';
    listEl.innerHTML = `<div class="muted-text" style="padding:18px 8px;text-align:center;font-size:12px">${escapeHtml(t('no_slides_yet', "Nog geen dia's."))}</div>`;
    return;
  }

  const activeLang = resolveActiveLangForUi();
  const sig =
    `${activeLang}\n` +
    steps
      .map((s) => {
        const boxes = getStepHighlightRects(s)
          .map((r) => `${r.x.toFixed(2)},${r.y.toFixed(2)},${r.w.toFixed(2)},${r.h.toFixed(2)}`)
          .join(';');
        return `${s.id}|${s.title}|${s.kind}|${s.flagged_misclick ? 1 : 0}|${s.check_note ? 1 : 0}|${stepShotKey(s)}|${s.show_click_indicator ? 1 : 0}|${s.click_pos ? `${s.click_pos[0].toFixed(2)},${s.click_pos[1].toFixed(2)}` : ''}|${s.blur_rects?.length || 0}|${boxes}`;
      })
      .join('\n');

  if (sig === state.outlineSignature && listEl.querySelectorAll('.outline-step').length === steps.length) {
    syncOutlineSelection();
    return;
  }
  state.outlineSignature = sig;

  // Key-reconcile existing DOM rows so reordering or editing NEVER reloads thumbnails!
  const existingById = new Map();
  listEl.querySelectorAll('.outline-step').forEach((el) => {
    if (el.dataset.id) existingById.set(el.dataset.id, el);
  });

  const prevScroll = listEl.scrollTop;
  const frag = document.createDocumentFragment();
  steps.forEach((step, idx) => {
    let el = existingById.get(step.id);
    if (el) {
      patchOutlineStepElement(el, step, idx);
    } else {
      el = createOutlineStepElement(step, idx);
    }
    frag.appendChild(el);
  });
  listEl.replaceChildren(frag);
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
    item.setAttribute('aria-current', isActive ? 'step' : 'false');
    if (isActive) activeEl = item;
  });
  if (activeEl) {
    activeEl.scrollIntoView({ block: 'nearest' });
  }
}

function moveStep(fromIdx, toIdx) {
  const steps = state.project?.steps || [];
  if (fromIdx < 0 || toIdx < 0 || fromIdx >= steps.length || toIdx >= steps.length || fromIdx === toIdx) return;
  flushAllPendingSaves();
  const [movedStep] = steps.splice(fromIdx, 1);
  steps.splice(toIdx, 0, movedStep);
  const ids = steps.map((s) => s.id);
  renderEditor();
  sendIpc('reorder_steps', { ids });
}

/* --- CROP & OVERLAY PROJECTION (True aspect-ratio match with Rust render.rs!) --- */
function computeNormalizedCrop(step) {
  if (step.crop_mode === 'ActiveWindow' && step.ui_info?.window_rect) {
    const w = step.ui_info.window_rect;
    const x0 = Math.min(1, Math.max(0, w.x));
    const y0 = Math.min(1, Math.max(0, w.y));
    const x1 = Math.min(1, Math.max(x0, w.x + w.w));
    const y1 = Math.min(1, Math.max(y0, w.y + w.h));
    const cw = x1 - x0;
    const ch = y1 - y0;
    if (cw > 0.1 && ch > 0.1) {
      return { x: x0, y: y0, w: cw, h: ch };
    }
  }
  if (step.crop_mode === 'SmartZoom') {
    const zoom = Math.min(5.0, Math.max(1.0, step.zoom_level || 1.0));
    if (zoom > 1.02) {
      const cw = 1 / zoom;
      const ch = 1 / zoom;
      let cx = 0.5;
      let cy = 0.5;
      if (step.click_pos) {
        [cx, cy] = step.click_pos;
      } else if (step.ui_info?.element_rect) {
        const er = step.ui_info.element_rect;
        cx = step.kind === 'TypeText'
          ? Math.min(1, Math.max(0, er.x + Math.min(er.w * 0.5, 0.14)))
          : er.x + er.w * 0.5;
        cy = er.y + er.h * 0.5;
      }
      let x = Math.min(1 - cw, Math.max(0, cx - cw / 2));
      const y = Math.min(1 - ch, Math.max(0, cy - ch / 2));

      // Skip auto left-alignment if user has actively panned or repositioned this TypeText step!
      if (
        step.kind === 'TypeText' &&
        step.ui_info?.element_rect &&
        !state.panDrag &&
        !state.userPannedSteps.has(step.id)
      ) {
        const er = step.ui_info.element_rect;
        const focusNearEr = !step.click_pos || (
          step.click_pos[0] >= er.x - 0.05 &&
          step.click_pos[0] <= er.x + er.w + 0.05 &&
          step.click_pos[1] >= er.y - 0.08 &&
          step.click_pos[1] <= er.y + er.h + 0.08
        );
        if (focusNearEr) {
          const desiredLeft = Math.max(0, er.x - 0.04);
          if (x > desiredLeft) {
            x = Math.min(1 - cw, desiredLeft);
          }
        }
      }
      return { x, y, w: cw, h: ch };
    }
  }
  return { x: 0, y: 0, w: 1, h: 1 };
}

/* ============================================================================
   MODE A: FOCUSED SINGLE-STEP / COVER PAPER SHEET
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
      const logoUrl = `/api/brand/logo?v=${state.logoRev}`;
      if (logoImg.dataset.logoUrl !== logoUrl) {
        logoImg.dataset.logoUrl = logoUrl;
        logoImg.src = logoUrl;
      }
      logoImg.hidden = false;
    } else {
      logoImg.hidden = true;
    }

    setValSafe('ovTitleInput', state.project.title || '');
    setValSafe('ovSubInput', state.project.subtitle || '');
    setValSafe('ovIntroInput', state.project.introduction || '');
    document.getElementById('ovPreviewFooter').textContent =
      `${steps.length} ${diaWord(steps.length)} · ${t('ready_for_exports', 'Klaar voor Word, PDF, PowerPoint, Video & Web')}`;
    document.getElementById('btnJumpFirstStep').hidden = steps.length === 0;
    dismissBootOverlay();
    refreshFallbackTextareas(ovSheet);
    return;
  }

  ovSheet.hidden = true;
  const sel = getSelectedStep();
  if (!sel) {
    stSheet.hidden = true;
    stepper.hidden = true;
    dismissBootOverlay();
    return;
  }

  stSheet.hidden = false;
  stepper.hidden = false;
  const { step, idx } = sel;

  // Step Sheet Header
  document.getElementById('sheetStepBadge').textContent = `${t('dia_badge', 'Dia')} ${idx + 1}`;
  document.getElementById('inspKind').value = step.kind;
  const appCrumb = document.getElementById('sheetAppCrumb');
  const appText = formatAppCrumb(step.ui_info?.app_name);
  appCrumb.textContent = appText;
  appCrumb.hidden = !appText;

  document.getElementById('btnStepUp').disabled = idx === 0;
  document.getElementById('btnStepDown').disabled = idx === steps.length - 1;
  const checkNote = (step.check_note || '').trim();
  const showAlert = Boolean(step.flagged_misclick || checkNote);
  document.getElementById('misclickAlert').hidden = !showAlert;
  if (showAlert) {
    document.getElementById('misclickTitle').textContent = step.flagged_misclick
      ? `${t('photo_check_btn', 'Foto-controle')} · Aandachtspunt`
      : `${t('photo_check_btn', 'Foto-controle')} · Tip`;
    document.getElementById('misclickMsg').textContent =
      checkNote || 'Dit lijkt op een dubbele klik op dezelfde plek.';
  }

  // Inline Editorial Title, Description & Tip Callout
  const switchedStep = state.lastRenderedStepId !== step.id;
  state.lastRenderedStepId = step.id;
  const prevForce = state.forceSyncInputs;
  if (switchedStep) state.forceSyncInputs = true;
  setValSafe('inspTitle', step.title || '');
  setValSafe('inspDesc', step.description || '');
  setValSafe('inspTip', step.tip || '');
  state.forceSyncInputs = prevForce;
  document.getElementById('tipCallout').classList.toggle('has-tip', Boolean((step.tip || '').trim()));

  // Stepper Pill
  document.getElementById('stepperText').textContent = `${idx + 1} / ${steps.length}`;
  document.getElementById('btnPrevStep').disabled = idx === 0;
  document.getElementById('btnNextStep').disabled = idx === steps.length - 1;

  // Hero Media Block
  const mediaBlock = document.getElementById('heroMediaBlock');
  const emptyShotCard = document.getElementById('emptyShotCard');
  if (!step.screenshot_file) {
    ++state.stageLoadToken;
    setStageLoading(false, null);
    mediaBlock.hidden = true;
    if (emptyShotCard) emptyShotCard.hidden = false;
    syncRecognizeButtonState();
    dismissBootOverlay();
    refreshFallbackTextareas(stSheet);
    return;
  }
  if (emptyShotCard) emptyShotCard.hidden = true;
  mediaBlock.hidden = false;

  // Sync WAI-ARIA Docked Media Strip (aria-pressed drives visual toggle state!)
  const toolBtns = [
    ['toolMoveClick', 'move'],
    ['toolDrawBox', 'box'],
    ['toolDrawBlur', 'blur'],
  ];
  for (const [id, toolName] of toolBtns) {
    const el = document.getElementById(id);
    if (!el) continue;
    const pressed = state.tool === toolName;
    el.classList.toggle('active', pressed);
    el.setAttribute('aria-pressed', pressed ? 'true' : 'false');
  }
  syncClickDotToggle(step);
  syncRecognizeButtonState();

  document.querySelectorAll('#cropGroup [data-crop]').forEach((b) => {
    const pressed = b.dataset.crop === step.crop_mode;
    b.classList.toggle('active', pressed);
    b.setAttribute('aria-pressed', pressed ? 'true' : 'false');
  });

  const zoomCtrl = document.getElementById('zoomControl');
  zoomCtrl.hidden = step.crop_mode !== 'SmartZoom';
  const zoomVal = step.zoom_level || 1.55;
  if (!state.draggingZoom) {
    document.getElementById('zoomSlider').value = zoomVal;
  }
  document.getElementById('zoomVal').textContent = `${zoomVal.toFixed(2)}×`;

  const blurCount = (step.blur_rects || []).length;
  // Bulk clear button only appears when 2+ blurs exist (a single blur already has its own × button)
  document.getElementById('btnClearBlurs').hidden = blurCount < 2;
  document.getElementById('blurCount').textContent = blurCount;

  const blurBadge = document.getElementById('stageBlurBadge');
  const blurBadgeText = document.getElementById('stageBlurBadgeText');
  if (blurBadge && blurBadgeText) {
    blurBadge.hidden = blurCount === 0 || state.tool === 'blur';
    if (blurCount > 0) {
      blurBadgeText.textContent = `${blurCount} ${t('outline_blurred_suffix', 'vervaagd')}`;
    }
  }

  // Bulk clear frames button only appears when 2+ frames exist (1 frame already has its own × corner button!)
  const boxCount = getStepHighlightRects(step).length;
  const clearBoxesBtn = document.getElementById('btnClearBoxes');
  const boxCountEl = document.getElementById('boxCount');
  if (clearBoxesBtn) clearBoxesBtn.hidden = boxCount < 2;
  if (boxCountEl) boxCountEl.textContent = boxCount;

  const moveLbl = document.getElementById('toolMoveClickLabel');
  if (moveLbl) {
    moveLbl.textContent = step.show_click_indicator
      ? t('tool_clickpoint', 'Klikpunt')
      : t('tool_focus', 'Focus');
  }

  const canPanZoom =
    state.tool === 'move' &&
    !step.show_click_indicator &&
    step.crop_mode === 'SmartZoom' &&
    zoomVal > 1.05;
  const maskEl = document.getElementById('shotCropMask');
  if (maskEl) {
    maskEl.classList.toggle('pan-cursor', canPanZoom);
    maskEl.classList.toggle('box-cursor', state.tool === 'box' || state.tool === 'blur');
  }

  document.getElementById('stageHint').textContent =
    state.tool === 'move'
      ? step.show_click_indicator
        ? t('hint_click', 'Klik op de afbeelding om het klikpunt en de zoomfocus te verplaatsen.')
        : canPanZoom
          ? t('hint_pan', 'Klik om te centreren of sleep over de afbeelding om het zoomgebied te verschuiven (zonder cirkel).')
          : t('hint_focus', 'Klik op de afbeelding om het focuspunt te verplaatsen (zonder cirkel).')
      : state.tool === 'box'
        ? t('hint_box', 'Sleep een kader om een invoerveld of stuk tekst (zoals een code) te omranden.')
        : t('hint_blur', 'Sleep een vak over namen, bedragen of gevoelige gegevens om ze onleesbaar te maken.');

  const img = document.getElementById('stageImage');
  const nextSrc = stepShotUrl(step, false);
  const sameUnderlyingPhoto =
    img.dataset.stepId === step.id &&
    img.dataset.shotFile === (step.screenshot_file || '') &&
    img.complete &&
    img.naturalWidth > 0;
  const token = ++state.stageLoadToken;

  if (img.dataset.srcKey === nextSrc) {
    setStageLoading(false, step);
    applyStageOverlays(step, idx + 1);
    dismissBootOverlay();
  } else if (preloadedShots.has(nextSrc)) {
    setStageLoading(false, step);
    img.dataset.srcKey = nextSrc;
    img.dataset.stepId = step.id;
    img.dataset.shotFile = step.screenshot_file || '';
    img.src = nextSrc;
    applyStageOverlays(step, idx + 1);
    dismissBootOverlay();
  } else {
    // Only show shimmer when switching to a DIFFERENT screenshot; keep image visible during blur swaps!
    if (!sameUnderlyingPhoto) {
      setStageLoading(true, step);
    } else {
      applyStageOverlays(step, idx + 1);
    }
    const loader = new Image();
    loader.decoding = 'async';
    loader.fetchPriority = 'high';
    loader.src = nextSrc;
    const commit = () => {
      setPreloadedShot(nextSrc, loader);
      if (token !== state.stageLoadToken) return;
      img.dataset.srcKey = nextSrc;
      img.dataset.stepId = step.id;
      img.dataset.shotFile = step.screenshot_file || '';
      img.src = nextSrc;
      setStageLoading(false, step);
      applyStageOverlays(step, idx + 1);
      dismissBootOverlay();
    };
    if (typeof loader.decode === 'function') {
      loader.decode().then(commit).catch(() => {
        if (token !== state.stageLoadToken) return;
        img.dataset.srcKey = nextSrc;
        img.dataset.stepId = step.id;
        img.dataset.shotFile = step.screenshot_file || '';
        img.src = nextSrc;
        setStageLoading(false, step);
        applyStageOverlays(step, idx + 1);
        dismissBootOverlay();
      });
    } else {
      loader.onload = commit;
      loader.onerror = commit;
    }
  }

  prefetchAdjacentShots(steps, idx);
  refreshFallbackTextareas(stSheet);
}

function shouldShowFieldHighlight(step) {
  if (!step) return false;
  if (Array.isArray(step.highlight_rects) && step.highlight_rects.length > 0) {
    return step.show_field_highlight !== false;
  }
  if (step.show_field_highlight !== null && step.show_field_highlight !== undefined) {
    return Boolean(step.show_field_highlight);
  }
  return step.kind === 'TypeText';
}

function effectiveFieldRect(step) {
  if (!step) return null;
  if (Array.isArray(step.highlight_rects) && step.highlight_rects.length > 0) {
    return step.highlight_rects[0];
  }
  if (step.ui_info?.element_rect) return step.ui_info.element_rect;
  if (step.kind === 'TypeText' && step.click_pos) {
    const rw = 0.26;
    const rh = 0.062;
    return {
      x: Math.min(1 - rw - 0.015, Math.max(0.015, step.click_pos[0] - rw * 0.5)),
      y: Math.min(1 - rh - 0.015, Math.max(0.015, step.click_pos[1] - rh * 0.5)),
      w: rw,
      h: rh,
    };
  }
  return null;
}

function getStepHighlightRects(step) {
  if (!step || !shouldShowFieldHighlight(step)) return [];
  if (Array.isArray(step.highlight_rects) && step.highlight_rects.length > 0) {
    return step.highlight_rects;
  }
  const single = effectiveFieldRect(step);
  return single ? [single] : [];
}

function syncClickDotToggle(step) {
  const btn = document.getElementById('btnToggleClickDot');
  const lbl = document.getElementById('btnToggleClickDotLabel');
  if (!btn || !lbl) return;
  const on = Boolean(step.show_click_indicator);
  btn.setAttribute('aria-pressed', on ? 'true' : 'false');
  btn.title = t('toggle_circle_tip', 'Focuspunt (klikcirkel) op deze dia tonen of verbergen');
  // Keep toggle label stable across pressed states (WAI-ARIA toolbar guideline)
  lbl.textContent = t('circle_toggle', 'Cirkel');
}

function buildDragOverlaySvg(sxNorm, syNorm, txNorm, tyNorm, cropAspect) {
  const aspect = Number.isFinite(cropAspect) && cropAspect > 0.15 ? cropAspect : 16 / 9;
  const vbH = 1000;
  const vbW = Math.max(220, Math.round(vbH * aspect));
  const sx = sxNorm * vbW;
  const sy = syNorm * vbH;
  const tx = txNorm * vbW;
  const ty = tyNorm * vbH;
  const dx = tx - sx;
  const dy = ty - sy;
  const len = Math.hypot(dx, dy);
  if (len < 24) return null;

  const ux = dx / len;
  const uy = dy / len;
  const px = -uy;
  const py = ux;

  const targetR = 23;
  const startTrim = Math.min(28, len * 0.25);
  const tipTrim = Math.min(targetR + 6, len * 0.35);
  const headLen = Math.min(28, Math.max(14, len - startTrim - tipTrim));
  const headHalfW = 16;

  const tipX = tx - ux * tipTrim;
  const tipY = ty - uy * tipTrim;
  const baseX = tipX - ux * headLen;
  const baseY = tipY - uy * headLen;
  const shaftStartX = sx + ux * startTrim;
  const shaftStartY = sy + uy * startTrim;
  const shaftEndX = baseX + ux * 3;
  const shaftEndY = baseY + uy * 3;

  const w1x = baseX + px * headHalfW;
  const w1y = baseY + py * headHalfW;
  const w2x = baseX - px * headHalfW;
  const w2y = baseY - py * headHalfW;

  const haloPad = 4.2;
  const hTipX = tipX + ux * haloPad;
  const hTipY = tipY + uy * haloPad;
  const hW1x = baseX - ux * (haloPad * 0.65) + px * (headHalfW + haloPad);
  const hW1y = baseY - uy * (haloPad * 0.65) + py * (headHalfW + haloPad);
  const hW2x = baseX - ux * (haloPad * 0.65) - px * (headHalfW + haloPad);
  const hW2y = baseY - uy * (haloPad * 0.65) - py * (headHalfW + haloPad);

  const showShaft = len > startTrim + tipTrim + headLen * 0.5;
  const f = (n) => n.toFixed(1);

  const inner = `
    <circle cx="${f(tx)}" cy="${f(ty)}" r="${targetR}" fill="var(--accent-soft)" stroke="rgba(255,255,255,0.94)" stroke-width="8" />
    <circle cx="${f(tx)}" cy="${f(ty)}" r="${targetR - 1}" fill="none" stroke="var(--accent)" stroke-width="4.5" />
    <circle cx="${f(tx)}" cy="${f(ty)}" r="6" fill="var(--accent)" />
    ${showShaft ? `<line x1="${f(shaftStartX)}" y1="${f(shaftStartY)}" x2="${f(shaftEndX)}" y2="${f(shaftEndY)}" stroke="rgba(255,255,255,0.94)" stroke-width="13.5" stroke-linecap="round" />` : ''}
    <polygon points="${f(hTipX)},${f(hTipY)} ${f(hW1x)},${f(hW1y)} ${f(hW2x)},${f(hW2y)}" fill="rgba(255,255,255,0.94)" stroke="rgba(255,255,255,0.94)" stroke-width="2" stroke-linejoin="round" />
    ${showShaft ? `<line x1="${f(shaftStartX)}" y1="${f(shaftStartY)}" x2="${f(shaftEndX)}" y2="${f(shaftEndY)}" stroke="var(--accent)" stroke-width="7" stroke-linecap="round" />` : ''}
    <polygon points="${f(tipX)},${f(tipY)} ${f(w1x)},${f(w1y)} ${f(w2x)},${f(w2y)}" fill="var(--accent)" />
  `;
  return { viewBox: `0 0 ${vbW} ${vbH}`, inner };
}

function scheduleStageOverlays(step, stepNum, frozenCrop = null) {
  state.pendingOverlayArgs = { step, stepNum, frozenCrop };
  if (state.rafOverlayId) return;
  state.rafOverlayId = requestAnimationFrame(() => {
    state.rafOverlayId = 0;
    const args = state.pendingOverlayArgs;
    state.pendingOverlayArgs = null;
    if (args) applyStageOverlays(args.step, args.stepNum, args.frozenCrop);
  });
}

function applyStageOverlays(step, stepNum, frozenCrop = null) {
  const crop = frozenCrop || computeNormalizedCrop(step);
  const img = document.getElementById('stageImage');
  const mask = document.getElementById('shotCropMask');
  const viewport = document.getElementById('shotViewport');
  if (!img || !mask) return;

  const nonUniformCrop = Math.abs(crop.w - crop.h) > 0.005;
  const natW = step.image_width || img.naturalWidth || 1600;
  const natH = step.image_height || img.naturalHeight || 900;

  if (nonUniformCrop && natW > 0 && natH > 0) {
    const cropAspect = (crop.w * natW) / Math.max(1, crop.h * natH);
    const maxW = Math.max(240, viewport?.clientWidth || 720);
    const maxH = Math.max(180, Math.round(window.innerHeight * 0.41));
    const dispW = Math.min(maxW, maxH * cropAspect);
    const dispH = dispW / cropAspect;
    const fullW = dispW / crop.w;
    const fullH = dispH / crop.h;

    mask.style.width = `${dispW}px`;
    mask.style.height = `${dispH}px`;
    img.style.maxWidth = 'none';
    img.style.maxHeight = 'none';
    img.style.width = `${fullW}px`;
    img.style.height = `${fullH}px`;
    img.style.transform = `translate(${-crop.x * fullW}px, ${-crop.y * fullH}px)`;
  } else {
    mask.style.width = '';
    mask.style.height = '';
    img.style.maxWidth = '';
    img.style.maxHeight = '';
    img.style.width = '';
    img.style.height = '';
    const sx = 1 / crop.w;
    const sy = 1 / crop.h;
    img.style.transform = `scale(${sx}, ${sy}) translate(${-crop.x * 100}%, ${-crop.y * 100}%)`;
  }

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

  // Rounded button / input-field / region highlight frames (`Kaders`) — supports 0, 1, or multiple!
  const hlLayer = document.getElementById('highlightLayer');
  if (hlLayer) {
    const rawRects = getStepHighlightRects(step);
    const showNums = Boolean(state.settings?.branding?.show_step_numbers);
    const isBoxTool = state.tool === 'box';
    const hlSig =
      rawRects.length === 0
        ? ''
        : `${step.id}|${stepNum}|${showNums ? 1 : 0}|${isBoxTool ? 1 : 0}|${crop.x.toFixed(3)},${crop.y.toFixed(3)},${crop.w.toFixed(3)},${crop.h.toFixed(3)}|` +
          rawRects.map((r) => `${r.x.toFixed(4)},${r.y.toFixed(4)},${r.w.toFixed(4)},${r.h.toFixed(4)}`).join(';');

    const padX = 0.005;
    const padY = 0.008;
    const applyBoxGeometry = (boxEl, mappedBox) => {
      const bx = Math.max(0.005, mappedBox.x - padX);
      const by = Math.max(0.006, mappedBox.y - padY);
      const bw = Math.min(0.99 - bx, mappedBox.w + padX * 2);
      const bh = Math.min(0.988 - by, mappedBox.h + padY * 2);
      boxEl.style.left = `${bx * 100}%`;
      boxEl.style.top = `${by * 100}%`;
      boxEl.style.width = `${bw * 100}%`;
      boxEl.style.height = `${bh * 100}%`;
      const bdg = boxEl.querySelector('.field-highlight-badge');
      if (bdg) {
        bdg.classList.toggle('flip-bottom', by < 0.08);
        // Never flip the number onto the top-left corner where × sits; tuck cleanly inward instead!
        bdg.classList.toggle('tuck-right', bx + bw > 0.94);
      }
      const del = boxEl.querySelector('.field-highlight-del');
      if (del) {
        del.classList.toggle('flip-inside', by < 0.06 || bx < 0.06);
      }
    };

    // Fast path during live move/resize drag: mutate geometry directly without rebuilding DOM!
    if (state.boxEditDrag && state.boxEditDrag.stepId === step.id) {
      const idx = state.boxEditDrag.idx;
      const boxEl = hlLayer.querySelector(`.field-highlight[data-hl-idx="${idx}"]`);
      const mr = rawRects[idx] ? mapRect(rawRects[idx]) : null;
      if (boxEl && mr) {
        applyBoxGeometry(boxEl, mr);
      }
      hlLayer.dataset.sig = hlSig;
    } else if (hlLayer.dataset.sig !== hlSig) {
      hlLayer.dataset.sig = hlSig;
      hlLayer.innerHTML = '';
      rawRects.forEach((rr, hi) => {
        const mappedBox = mapRect(rr);
        if (!mappedBox) return;
        const box = document.createElement('div');
        box.className = `field-highlight${isBoxTool ? ' is-editable' : ''}`;
        box.dataset.hlIdx = String(hi);

        if (showNums) {
          const bdg = document.createElement('span');
          bdg.className = 'field-highlight-badge';
          bdg.textContent = String(stepNum);
          box.appendChild(bdg);
        }

        const del = document.createElement('button');
        del.type = 'button';
        del.className = 'field-highlight-del';
        del.textContent = '×';
        const delLabel = t('hide_box', 'Kader verwijderen');
        del.title = delLabel;
        del.setAttribute('aria-label', delLabel);
        del.addEventListener('click', (ev) => {
          ev.stopPropagation();
          flushAllPendingSaves();
          const current = getStepHighlightRects(step);
          const next = current.filter((_, i) => i !== hi);
          step.highlight_rects = next;
          step.show_field_highlight = next.length > 0;
          if (!step.ui_info) step.ui_info = {};
          step.ui_info.element_rect = next[0] || null;
          renderFocusStage(state.project.steps);
          syncOutlineClickDot(step);
          sendIpc('update_step', {
            id: step.id,
            highlight_rects: next,
            element_rect: next[0] || null,
            show_field_highlight: next.length > 0,
          });
        });
        box.appendChild(del);

        // Edge + bottom corner resize handles (nw=×, ne=number badge stay 100% unobstructed!)
        for (const hName of ['n', 's', 'w', 'e', 'sw', 'se']) {
          const hEl = document.createElement('span');
          hEl.className = `field-highlight-handle h-${hName}`;
          hEl.dataset.hlIdx = String(hi);
          hEl.dataset.handle = hName;
          box.appendChild(hEl);
        }

        applyBoxGeometry(box, mappedBox);
        hlLayer.appendChild(box);
      });
    }
  }

  // Click circle + auto-flipping badge + optional FROM -> TO drag arrow
  const dragSvg = document.getElementById('stageDragSvg');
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

    if (dragSvg) {
      dragSvg.removeAttribute('hidden');
      if (step.drag_to_pos) {
        const [dmx, dmy] = mapPt(step.drag_to_pos[0], step.drag_to_pos[1]);
        const tx = Math.min(0.98, Math.max(0.02, dmx));
        const ty = Math.min(0.98, Math.max(0.02, dmy));
        const cropAspect = (crop.w * natW) / Math.max(1, crop.h * natH);
        const svgSig = `${cx.toFixed(3)},${cy.toFixed(3)},${tx.toFixed(3)},${ty.toFixed(3)},${cropAspect.toFixed(2)}`;
        if (dragSvg.dataset.sig !== svgSig) {
          dragSvg.dataset.sig = svgSig;
          const svgData = buildDragOverlaySvg(cx, cy, tx, ty, cropAspect);
          if (svgData) {
            dragSvg.setAttribute('viewBox', svgData.viewBox);
            dragSvg.setAttribute('preserveAspectRatio', 'none');
            dragSvg.innerHTML = svgData.inner;
            dragSvg.style.display = 'block';
          } else {
            dragSvg.style.display = 'none';
            dragSvg.innerHTML = '';
          }
        }
      } else if (dragSvg.dataset.sig !== '') {
        dragSvg.dataset.sig = '';
        dragSvg.style.display = 'none';
        dragSvg.innerHTML = '';
      }
    }
  } else {
    marker.hidden = true;
    if (dragSvg && dragSvg.dataset.sig !== '') {
      dragSvg.removeAttribute('hidden');
      dragSvg.dataset.sig = '';
      dragSvg.style.display = 'none';
      dragSvg.innerHTML = '';
    }
  }

  // Interactive blur boxes (only rebuild DOM when signature changes!)
  const blurLayer = document.getElementById('blurLayer');
  const activeBlurs = state.tool === 'blur' && Array.isArray(step.blur_rects) ? step.blur_rects : [];
  const blurDomSig =
    activeBlurs.length === 0
      ? ''
      : `${step.id}|${crop.x.toFixed(3)},${crop.y.toFixed(3)},${crop.w.toFixed(3)},${crop.h.toFixed(3)}|` +
        activeBlurs.map((b) => `${b.x.toFixed(3)},${b.y.toFixed(3)},${b.w.toFixed(3)},${b.h.toFixed(3)}`).join(';');

  if (blurLayer.dataset.sig !== blurDomSig) {
    blurLayer.dataset.sig = blurDomSig;
    blurLayer.innerHTML = '';
    activeBlurs.forEach((br, bi) => {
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
      if (m.y < 0.06 || m.x + m.w > 0.94) del.classList.add('flip-inside');
      del.textContent = '×';
      del.title = t('remove_blur_tip', 'Verwijder deze vervaging');
      del.setAttribute('aria-label', t('remove_blur_tip', 'Verwijder deze vervaging'));
      del.addEventListener('click', (ev) => {
        ev.stopPropagation();
        flushAllPendingSaves();
        const next = step.blur_rects.filter((_, i) => i !== bi);
        step.blur_rects = next;
        sendIpc('update_step', { id: step.id, blur_rects: next });
      });
      box.appendChild(del);
      blurLayer.appendChild(box);
    });
  }
}

/* ============================================================================
   MODE B: FULL SCROLLING DOCUMENT VIEW (Inline Title, Desc, Tip + Actions)
   ============================================================================ */
function renderDocumentView(steps) {
  const container = document.getElementById('documentStage');
  const editorView = document.getElementById('editorView');
  const prevScrollTop = editorView ? editorView.scrollTop : 0;

  let restoreFocus = null;
  if (!state.forceSyncInputs && document.activeElement && container.contains(document.activeElement)) {
    const el = document.activeElement;
    if (el.tagName === 'TEXTAREA') {
      const cardEl = el.closest('.doc-step-card');
      restoreFocus = {
        metaKey: el.dataset.docMeta || null,
        stepId: cardEl ? cardEl.dataset.stepId : null,
        fieldType: el.hasAttribute('data-doc-title')
          ? 'title'
          : el.hasAttribute('data-doc-desc')
            ? 'desc'
            : el.hasAttribute('data-doc-tip')
              ? 'tip'
              : null,
        start: el.selectionStart,
        end: el.selectionEnd,
      };
    }
  }

  container.innerHTML = '';

  const company = (state.settings?.branding?.company_name || 'HANDLEIDING').toUpperCase();
  const hasLogo = Boolean(state.settings?.branding?.logo_path);

  const cover = document.createElement('article');
  cover.className = 'doc-cover-card';
  cover.innerHTML = `
    <div class="cover-accent-strip"></div>
    <div class="cover-top-row">
      <span class="sheet-kicker">${escapeHtml(company)}</span>
      ${hasLogo ? `<img class="cover-logo" src="/api/brand/logo?v=${state.logoRev}" alt="">` : ''}
    </div>
    <textarea class="inline-field cover-title-field" rows="1" placeholder="${escapeHtml(t('cover_title_ph', 'Titel van je handleiding…'))}" data-doc-meta="title"></textarea>
    <textarea class="inline-field cover-sub-field" rows="1" placeholder="${escapeHtml(t('cover_sub_ph', 'Korte ondertitel…'))}" data-doc-meta="subtitle"></textarea>
    <div class="sheet-hairline"></div>
    <textarea class="inline-field cover-intro-field" rows="2" placeholder="${escapeHtml(t('cover_intro_ph', 'Schrijf een korte inleiding voor de lezer…'))}" data-doc-meta="introduction"></textarea>
    <div class="cover-meta-foot">
      <span>${steps.length} ${escapeHtml(diaWord(steps.length))} · ${escapeHtml(t('doc_click_edit', 'Klik op een afbeelding om het klikpunt of vervaging aan te passen'))}</span>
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
    document.getElementById('sidebarGuideTitle').textContent = state.project.title || t('untitled_manual', 'Naamloze handleiding');
    setSaveChipState(false);
    scheduleMetaSave();
  };
  [docTitleEl, docSubEl, docIntroEl].forEach((ta) => {
    ta.addEventListener('input', () => {
      autoResizeFallback(ta);
      onDocMetaInput();
    });
  });
  container.appendChild(cover);

  if (steps.length === 0) {
    const emptyDoc = document.createElement('div');
    emptyDoc.className = 'doc-empty-card';
    emptyDoc.innerHTML = `
      <strong>${escapeHtml(t('no_slides_yet', "Nog geen dia's."))}</strong>
      <p class="sheet-muted">${escapeHtml(t('empty_desc', 'Klik op Start opname en doorloop rustig je stappen op Windows.'))}</p>
      <div class="empty-actions">
        <button type="button" class="btn btn-record-lg" data-doc-start-rec>
          <span class="rec-mini-dot" aria-hidden="true"></span>
          <span>${escapeHtml(t('start_recording', 'Start opname'))}</span>
        </button>
        <button type="button" class="btn btn-surface" data-doc-add-first-note>${escapeHtml(t('doc_add_note', '+ Notitie-dia'))}</button>
      </div>
    `;
    emptyDoc.querySelector('[data-doc-start-rec]').addEventListener('click', () => {
      flushAllPendingSaves();
      sendIpc('start_recording', { new_guide: false });
    });
    emptyDoc.querySelector('[data-doc-add-first-note]').addEventListener('click', () => {
      flushAllPendingSaves();
      sendIpc('add_note_step');
    });
    container.appendChild(emptyDoc);
    refreshFallbackTextareas(container);
    return;
  }

  const showStepNumbers = Boolean(state.settings?.branding?.show_step_numbers);
  steps.forEach((step, idx) => {
    const card = document.createElement('article');
    card.className = 'doc-step-card';
    card.id = `doc-step-${step.id}`;
    card.dataset.stepId = step.id;

    const appText = formatAppCrumb(step.ui_info?.app_name);
    const localizedKind = kindLabel(step.kind);

    let shotHtml = '';
    if (step.screenshot_file) {
      const crop = computeNormalizedCrop(step);
      const hasKnownDim = Boolean(step.image_width > 0 && step.image_height > 0);
      const natW = hasKnownDim ? step.image_width : 1600;
      const natH = hasKnownDim ? step.image_height : 900;
      const cropAspect = ((crop.w * natW) / Math.max(1, crop.h * natH)).toFixed(4);
      const imgStyle = `position:absolute;left:${(-crop.x / crop.w) * 100}%;top:${(-crop.y / crop.h) * 100}%;width:${(1 / crop.w) * 100}%;height:${(1 / crop.h) * 100}%;max-width:none;`;

      let fieldBoxHtml = '';
      const docRawRects = getStepHighlightRects(step);
      docRawRects.forEach((docRawRect) => {
        const x0 = Math.max(0, Math.min(1, (docRawRect.x - crop.x) / crop.w));
        const y0 = Math.max(0, Math.min(1, (docRawRect.y - crop.y) / crop.h));
        const x1 = Math.max(0, Math.min(1, (docRawRect.x + docRawRect.w - crop.x) / crop.w));
        const y1 = Math.max(0, Math.min(1, (docRawRect.y + docRawRect.h - crop.y) / crop.h));
        if (x1 - x0 >= 0.006 && y1 - y0 >= 0.006) {
          const bx = Math.max(0.005, x0 - 0.005);
          const by = Math.max(0.006, y0 - 0.008);
          const bw = Math.min(0.99 - bx, (x1 - x0) + 0.01);
          const bh = Math.min(0.988 - by, (y1 - y0) + 0.016);
          const fB = by < 0.08 ? ' flip-bottom' : '';
          const fL = bx + bw > 0.94 ? ' tuck-right' : '';
          const badgeHtml = showStepNumbers
            ? `<span class="field-highlight-badge${fB}${fL}">${idx + 1}</span>`
            : '';
          fieldBoxHtml += `<div class="field-highlight" style="left:${bx * 100}%;top:${by * 100}%;width:${bw * 100}%;height:${bh * 100}%">${badgeHtml}</div>`;
        }
      });

      let dragSvgHtml = '';
      let markerHtml = '';
      if (step.show_click_indicator && step.click_pos) {
        const mx = (step.click_pos[0] - crop.x) / crop.w;
        const my = (step.click_pos[1] - crop.y) / crop.h;
        const cx = Math.min(0.98, Math.max(0.02, mx));
        const cy = Math.min(0.98, Math.max(0.02, my));
        const flipB = cy < 0.14 ? ' flip-bottom' : '';
        const flipL = cx > 0.88 ? ' flip-left' : '';
        if (step.drag_to_pos) {
          const tx = Math.min(0.98, Math.max(0.02, (step.drag_to_pos[0] - crop.x) / crop.w));
          const ty = Math.min(0.98, Math.max(0.02, (step.drag_to_pos[1] - crop.y) / crop.h));
          const svgData = buildDragOverlaySvg(cx, cy, tx, ty, Number(cropAspect));
          if (svgData) {
            dragSvgHtml = `<svg class="stage-drag-svg" aria-hidden="true" viewBox="${svgData.viewBox}" preserveAspectRatio="none">${svgData.inner}</svg>`;
          }
        }
        markerHtml = `
          <div class="click-marker" style="left:${cx * 100}%;top:${cy * 100}%">
            ${showStepNumbers ? `<span class="click-badge${flipB}${flipL}">${idx + 1}</span>` : ''}
          </div>
        `;
      }

      shotHtml = `
        <div class="doc-step-shot is-loading" data-edit-step="${escapeHtml(step.id)}" data-crop-w="${crop.w}" data-crop-h="${crop.h}" data-has-dim="${hasKnownDim ? '1' : '0'}" style="aspect-ratio:${cropAspect}" title="${escapeHtml(t('doc_hover_edit', 'Klik om afbeelding te bewerken'))}">
          <img src="${escapeHtml(stepShotUrl(step, false))}" alt="" loading="lazy" decoding="async" style="${imgStyle}">
          ${fieldBoxHtml}
          ${dragSvgHtml}
          ${markerHtml}
          <span class="doc-step-shot-hover">${escapeHtml(t('doc_hover_edit', 'Klik om afbeelding te bewerken'))}</span>
        </div>
      `;
    }

    const hasTip = Boolean((step.tip || '').trim());

    card.innerHTML = `
      <div class="doc-step-head">
        <div class="doc-step-meta">
          <span class="step-pill-num">${escapeHtml(t('dia_badge', 'Dia'))} ${idx + 1}</span>
          <span class="doc-kind-pill">${escapeHtml(localizedKind)}</span>
          ${appText ? `<span class="step-app-crumb">${escapeHtml(appText)}</span>` : ''}
        </div>
        <div class="doc-step-actions">
          <button type="button" class="icon-btn sm" data-doc-up title="${escapeHtml(t('step_up', 'Dia omhoog'))}" aria-label="${escapeHtml(t('step_up', 'Dia omhoog'))}"${idx === 0 ? ' disabled' : ''}>
            <svg width="13.5" height="13.5" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" aria-hidden="true"><polyline points="18 15 12 9 6 15"/></svg>
          </button>
          <button type="button" class="icon-btn sm" data-doc-down title="${escapeHtml(t('step_down', 'Dia omlaag'))}" aria-label="${escapeHtml(t('step_down', 'Dia omlaag'))}"${idx === steps.length - 1 ? ' disabled' : ''}>
            <svg width="13.5" height="13.5" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" aria-hidden="true"><polyline points="6 9 12 15 18 9"/></svg>
          </button>
          <button type="button" class="icon-btn sm" data-doc-dup title="${escapeHtml(t('step_duplicate', 'Dupliceer dia'))}" aria-label="${escapeHtml(t('step_duplicate', 'Dupliceer dia'))}">
            <svg width="13" height="13" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" aria-hidden="true"><rect x="9" y="9" width="13" height="13" rx="2"/><path d="M5 15H4a2 2 0 0 1-2-2V4a2 2 0 0 1 2-2h9a2 2 0 0 1 2 2v1"/></svg>
          </button>
          <button type="button" class="icon-btn sm danger" data-doc-del title="${escapeHtml(t('step_delete', 'Verwijder dia'))}" aria-label="${escapeHtml(t('step_delete', 'Verwijder dia'))}">
            <svg width="13" height="13" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" aria-hidden="true"><path d="M3 6h18"/><path d="M19 6v14c0 1-1 2-2 2H7c-1 0-2-1-2-2V6"/><path d="M8 6V4c0-1 1-2 2-2h4c1 0 2 1 2 2v2"/></svg>
          </button>
          <button type="button" class="text-link" data-focus-step="${escapeHtml(step.id)}">${escapeHtml(t('doc_edit_slide', 'Bewerk dia →'))}</button>
        </div>
      </div>
      <div class="sheet-prose">
        <textarea class="inline-field step-title-field" rows="1" placeholder="${escapeHtml(t('slide_title_ph', 'Titel van deze dia…'))}" data-doc-title></textarea>
        <textarea class="inline-field step-desc-field" rows="1" placeholder="${escapeHtml(t('slide_desc_ph', 'Voeg een korte uitleg toe voor de lezer…'))}" data-doc-desc></textarea>
      </div>
      ${shotHtml}
      <div class="tip-callout${hasTip ? ' has-tip' : ''}" data-doc-tip-wrap>
        <span class="tip-callout-icon" aria-hidden="true">
          <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M15 14c.2-1 .7-1.7 1.5-2.5 1-.9 1.5-2.2 1.5-3.5A6 6 0 0 0 6 8c0 1 .2 2.2 1.5 3.5.7.7 1.3 1.5 1.5 2.5"/><path d="M9 18h6"/><path d="M10 22h4"/></svg>
        </span>
        <textarea class="inline-field tip-callout-field" rows="1" placeholder="${escapeHtml(t('slide_tip_ph', 'Tip of aandachtspunt toevoegen (optioneel)…'))}" data-doc-tip></textarea>
      </div>
    `;

    const titleField = card.querySelector('[data-doc-title]');
    const descField = card.querySelector('[data-doc-desc]');
    const tipField = card.querySelector('[data-doc-tip]');
    const tipWrap = card.querySelector('[data-doc-tip-wrap]');
    const docShotEl = card.querySelector('.doc-step-shot');
    if (docShotEl) {
      const shotImg = docShotEl.querySelector('img');
      if (shotImg && docShotEl.dataset.hasDim === '0') {
        shotImg.addEventListener(
          'load',
          () => {
            if (shotImg.naturalWidth > 0 && shotImg.naturalHeight > 0) {
              const cw = parseFloat(docShotEl.dataset.cropW || '1');
              const ch = parseFloat(docShotEl.dataset.cropH || '1');
              docShotEl.style.aspectRatio = ((cw * shotImg.naturalWidth) / Math.max(1, ch * shotImg.naturalHeight)).toFixed(4);
            }
          },
          { once: true }
        );
      }
      wireProgressiveImg(shotImg, docShotEl);
    }

    titleField.value = step.title || '';
    descField.value = step.description || '';
    tipField.value = step.tip || '';

    const selectOnFocus = () => {
      if (state.selectedStepId !== step.id) {
        state.selectedStepId = step.id;
        syncActiveStepIdToBackend();
        syncOutlineSelection();
      }
    };
    titleField.addEventListener('focus', selectOnFocus);
    descField.addEventListener('focus', selectOnFocus);
    tipField.addEventListener('focus', selectOnFocus);

    titleField.addEventListener('input', () => {
      autoResizeFallback(titleField);
      step.title = titleField.value;
      const outlineTitle = document.querySelector(`.outline-step[data-id="${CSS.escape(step.id)}"] .outline-title`);
      if (outlineTitle) outlineTitle.textContent = step.title || `${t('dia_badge', 'Dia')} ${idx + 1}`;
      setSaveChipState(false);
      saveStepTextDebounced(step);
    });
    descField.addEventListener('input', () => {
      autoResizeFallback(descField);
      step.description = descField.value;
      setSaveChipState(false);
      saveStepTextDebounced(step);
    });
    tipField.addEventListener('input', () => {
      autoResizeFallback(tipField);
      step.tip = tipField.value;
      if (tipWrap) tipWrap.classList.toggle('has-tip', Boolean(tipField.value.trim()));
      setSaveChipState(false);
      saveStepTextDebounced(step);
    });

    const jumpToStep = () => {
      flushAllPendingSaves();
      state.selectedStepId = step.id;
      state.editingOverview = false;
      state.editorMode = 'step';
      renderViewVisibility();
      renderEditor();
      document.getElementById('editorView').scrollTop = 0;
    };

    card.querySelector('[data-focus-step]').addEventListener('click', jumpToStep);
    card.querySelector('[data-doc-up]')?.addEventListener('click', () => {
      if (idx > 0) moveStep(idx, idx - 1);
    });
    card.querySelector('[data-doc-down]')?.addEventListener('click', () => {
      if (idx < steps.length - 1) moveStep(idx, idx + 1);
    });
    card.querySelector('[data-doc-dup]')?.addEventListener('click', () => {
      flushAllPendingSaves();
      sendIpc('duplicate_step', { id: step.id });
    });
    card.querySelector('[data-doc-del]')?.addEventListener('click', () => {
      flushAllPendingSaves();
      sendIpc('delete_step', { id: step.id });
    });
    const shotEl = card.querySelector('[data-edit-step]');
    if (shotEl) shotEl.addEventListener('click', jumpToStep);

    container.appendChild(card);
  });

  const foot = document.createElement('div');
  foot.className = 'doc-footer-bar';
  foot.innerHTML = `
    <button type="button" class="btn btn-surface" data-doc-add-note>${escapeHtml(t('doc_add_note', '+ Notitie-dia'))}</button>
    <button type="button" class="btn btn-surface" data-doc-continue-rec>
      <span class="rec-mini-dot" aria-hidden="true"></span>
      <span>${escapeHtml(t('continue_recording', 'Verder opnemen'))}</span>
    </button>
  `;
  foot.querySelector('[data-doc-add-note]').addEventListener('click', () => {
    flushAllPendingSaves();
    sendIpc('add_note_step');
  });
  foot.querySelector('[data-doc-continue-rec]').addEventListener('click', () => {
    flushAllPendingSaves();
    sendIpc('start_recording', { new_guide: false });
  });
  container.appendChild(foot);

  refreshFallbackTextareas(container);

  if (restoreFocus) {
    let targetEl = null;
    if (restoreFocus.metaKey) {
      targetEl = container.querySelector(`[data-doc-meta="${CSS.escape(restoreFocus.metaKey)}"]`);
    } else if (restoreFocus.stepId && restoreFocus.fieldType) {
      const cardEl = container.querySelector(`.doc-step-card[data-step-id="${CSS.escape(restoreFocus.stepId)}"]`);
      if (cardEl) {
        const sel =
          restoreFocus.fieldType === 'title'
            ? '[data-doc-title]'
            : restoreFocus.fieldType === 'desc'
              ? '[data-doc-desc]'
              : '[data-doc-tip]';
        targetEl = cardEl.querySelector(sel);
      }
    }
    if (targetEl) {
      targetEl.focus({ preventScroll: true });
      try { targetEl.setSelectionRange(restoreFocus.start, restoreFocus.end); } catch (_) {}
    }
  }
  if (editorView) editorView.scrollTop = prevScrollTop;
}

function setValSafe(id, value) {
  const el = document.getElementById(id);
  if (el && (state.forceSyncInputs || document.activeElement !== el)) {
    el.value = value;
  }
}

/* ============================================================================
   SETTINGS (DRAFT-BUFFERED, 3 WAI-ARIA TABS) & EXPORT DIALOG SYNC
   ============================================================================ */
function openSettingsModal(stab = 'branding') {
  if (!state.settings) return;
  const safeTab = ['branding', 'recording', 'updates'].includes(stab) ? stab : 'branding';
  state.settingsDraft = cloneJson(state.settings);
  hideSettingsTransferBanner();
  syncSettingsDialogValues();
  switchSettingsTab(safeTab, false);
  openDialogSafe(document.getElementById('settingsDialog'));
}

function hideSettingsTransferBanner() {
  const banner = document.getElementById('settingsTransferBanner');
  if (banner) {
    banner.hidden = true;
    banner.classList.remove('ok', 'err');
  }
}

function showSettingsTransferBanner(kind, title, msg, buttons = []) {
  const banner = document.getElementById('settingsTransferBanner');
  const tEl = document.getElementById('settingsTransferTitle');
  const mEl = document.getElementById('settingsTransferMsg');
  const bEl = document.getElementById('settingsTransferBtns');
  if (!banner || !tEl || !mEl || !bEl) return;
  banner.classList.toggle('ok', kind === 'ok');
  banner.classList.toggle('err', kind === 'err');
  tEl.textContent = title;
  mEl.textContent = msg;
  bEl.innerHTML = '';
  buttons.forEach((b) => {
    const btn = document.createElement('button');
    btn.type = 'button';
    btn.className = 'btn btn-surface btn-xs';
    btn.textContent = b.label;
    btn.addEventListener('click', b.onClick);
    bEl.appendChild(btn);
  });
  banner.hidden = false;
}

function handleBrandActionDone(data) {
  if (!data) return;
  if (data.ok) {
    // Always bump logoRev so replacing an existing logo file with the same filename forces an instant preview reload!
    state.logoRev++;
    if (document.getElementById('settingsDialog')?.open) {
      syncSettingsDialogValues();
      showSettingsTransferBanner(
        'ok',
        data.title || 'Sjabloon bijgewerkt',
        data.message || '',
        [
          {
            label: t('close', 'Sluiten'),
            onClick: hideSettingsTransferBanner,
          },
        ]
      );
    } else {
      showToast(data.action === 'clear' ? 'info' : 'success', data.title || 'Sjabloon bijgewerkt', data.message || '');
    }
    if (state.view === 'editor' && (state.editingOverview || state.editorMode === 'document')) {
      renderEditor();
    }
  } else {
    const errMsg = data.message || 'Kon bestand niet laden.';
    if (document.getElementById('settingsDialog')?.open) {
      showSettingsTransferBanner('err', data.title || 'Kon bestand niet laden', errMsg, [
        {
          label: t('close', 'Sluiten'),
          onClick: hideSettingsTransferBanner,
        },
      ]);
    } else {
      showToast('error', data.title || 'Sjabloon', errMsg);
    }
  }
}

function handleSettingsBundleDone(data) {
  if (!data) return;
  if (!data.ok) {
    const errMsg = data.error || 'Actie mislukt.';
    if (document.getElementById('settingsDialog')?.open) {
      showSettingsTransferBanner('err', 'Kon bestand niet verwerken', errMsg);
    } else {
      showToast('error', 'Instellingen', errMsg);
    }
    return;
  }

  if (data.action === 'export') {
    const btns = [];
    if (data.folder) {
      btns.push({
        label: t('open_folder', 'Open map'),
        onClick: () => sendIpc('open_path', { path: data.folder }),
      });
    }
    if (document.getElementById('settingsDialog')?.open) {
      showSettingsTransferBanner(
        'ok',
        `Opgeslagen als ${data.filename || 'GuideSlide-Instellingen.gsconfig'}`,
        `Bevat ${data.summary || 'alle instellingen'}. Deel dit ene bestand zodat collega's alles in 1× kunnen importeren.`,
        btns
      );
    } else {
      showToast('success', 'Instellingen geëxporteerd', `${data.filename} (${data.summary})`, btns);
    }
  } else if (data.action === 'import') {
    if (state.settings) {
      state.settingsDraft = cloneJson(state.settings);
      applyBrandingAndTheme();
      syncSettingsDialogValues();
      syncExportDialogValues();
    }
    if (document.getElementById('settingsDialog')?.open) {
      showSettingsTransferBanner(
        'ok',
        'Alle instellingen overgenomen!',
        `Geïmporteerd uit ${data.filename || 'bestand'}: ${data.summary || 'alle voorkeuren'}.`
      );
    } else {
      showToast('success', 'Instellingen geïmporteerd', `${data.summary || 'Alle voorkeuren'} overgenomen.`);
    }
  }
}

function collectSettingsDraftFromDom() {
  const s = state.settingsDraft || (state.settings ? cloneJson(state.settings) : null);
  if (!s) return null;
  const prof = getActiveProfile(s);
  if (prof) {
    const nameEl = document.getElementById('setProfileName');
    const compEl = document.getElementById('setCompany');
    const numEl = document.getElementById('setShowNumbers');
    if (nameEl) prof.name = nameEl.value.trim() || prof.name || 'Standaard';
    if (compEl) prof.branding.company_name = compEl.value.trim();
    if (numEl) prof.branding.show_step_numbers = numEl.checked;
    syncActiveProfileBranding(s);
  }
  const langEl = document.getElementById('setLanguage');
  const cropEl = document.getElementById('setDefCrop');
  const typingEl = document.getElementById('setCaptureTyping');
  const scEl = document.getElementById('setCaptureShortcuts');
  const updEl = document.getElementById('setAutoCheckUpdates');
  if (langEl) s.language = langEl.value || 'auto';
  if (cropEl) s.default_crop_mode = cropEl.value;
  if (typingEl) s.capture_typing = typingEl.checked;
  if (scEl) s.capture_shortcuts = scEl.checked;
  if (updEl) s.auto_check_updates = updEl.checked;
  return s;
}

function switchSettingsTab(stab, moveFocus = false) {
  let activeTab = null;
  document.querySelectorAll('#settingsTabs .modal-tab').forEach((tab) => {
    const active = tab.dataset.stab === stab;
    tab.classList.toggle('active', active);
    tab.setAttribute('aria-selected', active ? 'true' : 'false');
    tab.tabIndex = active ? 0 : -1;
    if (active) activeTab = tab;
  });
  document.querySelectorAll('.stab-panel').forEach((p) => {
    p.hidden = p.id !== `stab-${stab}`;
  });
  if (moveFocus && activeTab) {
    activeTab.focus();
  }
}

function syncSettingsDialogValues() {
  const s = state.settingsDraft || state.settings;
  if (!s) return;
  const profiles = getProfilesList(s);
  const prof = getActiveProfile(s);
  if (!prof) return;
  const b = prof.branding || {};

  // Tab 1: Sjablonen
  const profSel = document.getElementById('setProfileSelect');
  if (profSel) {
    profSel.innerHTML = '<button><selectedcontent></selectedcontent></button>';
    profiles.forEach((p) => {
      const opt = document.createElement('option');
      opt.value = p.id;
      opt.textContent = p.name || 'Sjabloon';
      profSel.appendChild(opt);
    });
    profSel.value = prof.id;
  }
  const delProfBtn = document.getElementById('btnDeleteProfile');
  if (delProfBtn) delProfBtn.hidden = profiles.length <= 1;

  setValSafe('setProfileName', prof.name || '');
  setValSafe('setCompany', b.company_name || '');

  const hex = rgbToHex(b.accent_color || [43, 89, 240]);
  document.getElementById('setAccentCustom').value = hex;
  let matchedPreset = false;
  document.querySelectorAll('#accentSwatches .swatch').forEach((sw) => {
    const hit = sw.dataset.color.toLowerCase() === hex.toLowerCase();
    sw.classList.toggle('active', hit);
    if (hit) matchedPreset = true;
  });
  const customWrap = document.getElementById('accentCustomWrap');
  const customDot = document.getElementById('accentCustomDot');
  if (customWrap && customDot) {
    customWrap.classList.toggle('active', !matchedPreset);
    customDot.style.background = matchedPreset ? '' : hex;
  }

  document.getElementById('setShowNumbers').checked = Boolean(b.show_step_numbers);

  const hasLogo = Boolean(b.logo_path);
  document.getElementById('brandLogoPreview').hidden = !hasLogo;
  if (hasLogo) {
    const logoImg = document.getElementById('brandLogoImg');
    const url = `/api/brand/logo?profile=${encodeURIComponent(prof.id)}&v=${state.logoRev}`;
    if (logoImg && logoImg.dataset.logoUrl !== url) {
      logoImg.dataset.logoUrl = url;
      logoImg.src = url;
    }
  }

  const logoName = b.logo_path ? (b.logo_source_name || 'Eigen logo') : null;
  const wordName = b.docx_template_path ? (b.docx_source_name || b.template_source_name || 'Word-sjabloon') : null;
  const pptxName = b.pptx_template_path ? (b.pptx_source_name || b.template_source_name || 'PowerPoint-sjabloon') : null;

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
  setSlot('setLogoFile', 'setLogoClear', logoName, t('no_logo', 'Geen logo ingesteld'));
  setSlot('setWordFile', 'setWordClear', wordName, t('default_layout', 'Standaard opmaak'));
  setSlot('setPptxFile', 'setPptxClear', pptxName, t('default_theme', 'Standaard thema'));

  const resetRow = document.getElementById('brandResetRow');
  if (resetRow) resetRow.hidden = !(logoName || wordName || pptxName);

  // Tab 2: Algemeen & Opnemen
  const langSel = document.getElementById('setLanguage');
  if (langSel && window.GS_I18N) {
    window.GS_I18N.populateLanguageSelect(langSel, state.detectedSystemLanguage);
    langSel.value = s.language || 'auto';
  }
  document.getElementById('setDefCrop').value = s.default_crop_mode || 'SmartZoom';
  const typingEl = document.getElementById('setCaptureTyping');
  const scEl = document.getElementById('setCaptureShortcuts');
  const typingOn = s.capture_typing !== false;
  if (typingEl) typingEl.checked = typingOn;
  if (scEl) {
    scEl.checked = Boolean(s.capture_shortcuts);
    scEl.disabled = !typingOn;
  }

  const adminBadge = document.getElementById('adminActiveBadge');
  const relaunchBtn = document.getElementById('btnRelaunchAdmin');
  const adminHint = document.getElementById('adminModeHint');
  if (adminBadge) adminBadge.hidden = !state.isElevated;
  if (relaunchBtn) relaunchBtn.hidden = state.isElevated || state.isMsix;
  if (adminHint) {
    if (state.isElevated) {
      adminHint.hidden = false;
      adminHint.textContent = t(
        'admin_elevated_dnd_hint',
        "In beheerdersmodus blokkeert Windows het slepen van bestanden vanuit Verkenner. Gebruik in plaats daarvan 'Handleiding importeren…' of 'Andere foto'."
      );
    } else if (state.isMsix) {
      adminHint.hidden = false;
      adminHint.textContent = t(
        'admin_msix_hint',
        "Gebruik tijdens het opnemen de cameraknop voor een losse foto, of klik in het Startmenu met rechts op GuideSlide → 'Als administrator uitvoeren'."
      );
    } else {
      adminHint.hidden = true;
      adminHint.textContent = '';
    }
  }

  // Tab 3: Updates
  const autoUpd = document.getElementById('setAutoCheckUpdates');
  if (autoUpd) autoUpd.checked = s.auto_check_updates !== false;
  syncUpdatesTab();
}

function syncUpdatesTab() {
  const verEl = document.getElementById('updateCurrentVer');
  const modeEl = document.getElementById('updateInstallMode');
  const badgeEl = document.getElementById('updateStatusBadge');
  const textEl = document.getElementById('updateStatusText');
  const notesDet = document.getElementById('updateNotesDetails');
  const notesBody = document.getElementById('updateNotesBody');
  const installBtn = document.getElementById('btnInstallUpdate');
  const checkBtn = document.getElementById('btnCheckUpdates');
  if (!verEl || !badgeEl) return;

  verEl.textContent = `GuideSlide v${state.appVersion}`;
  if (modeEl) modeEl.textContent = state.installModeLabel || 'Windows-app';

  const autoCheckRow = document.getElementById('autoCheckUpdatesRow');
  const actionsRow = document.getElementById('updateActionsRow');
  const releasesBtn = document.getElementById('btnOpenReleasesPage');
  const shaNote = document.getElementById('updateShaNote');
  if (state.isMsix) {
    badgeEl.classList.add('ready');
    badgeEl.textContent = t('updates_msix_badge', 'Automatisch via Microsoft Store ✓');
    if (textEl) {
      textEl.textContent = t(
        'updates_msix_desc',
        'GuideSlide is geïnstalleerd via de Microsoft Store. Nieuwe versies worden automatisch en veilig door Microsoft bijgewerkt.'
      );
    }
    if (installBtn) installBtn.hidden = true;
    if (checkBtn) checkBtn.hidden = true;
    if (releasesBtn) releasesBtn.hidden = true;
    if (actionsRow) actionsRow.hidden = true;
    if (notesDet) notesDet.hidden = true;
    if (autoCheckRow) autoCheckRow.hidden = true;
    if (shaNote) shaNote.hidden = true;
    return;
  }
  if (checkBtn) checkBtn.hidden = false;
  if (releasesBtn) releasesBtn.hidden = false;
  if (actionsRow) actionsRow.hidden = false;
  if (autoCheckRow) autoCheckRow.hidden = false;
  if (shaNote) shaNote.hidden = false;

  if (state.updateChecking) {
    badgeEl.classList.remove('ready');
    badgeEl.textContent = t('updates_checking', 'Controleren…');
    if (textEl) textEl.textContent = t('updates_checking_desc', 'Verbinding maken met het officiële GuideSlide-updatekanaal…');
    if (installBtn) installBtn.hidden = true;
    if (checkBtn) checkBtn.disabled = true;
    if (notesDet) notesDet.hidden = true;
    return;
  }

  if (checkBtn) checkBtn.disabled = false;

  if (state.updateError) {
    badgeEl.classList.remove('ready');
    badgeEl.textContent = t('updates_offline', 'Geen verbinding');
    if (textEl) textEl.textContent = state.updateError;
    if (installBtn) installBtn.hidden = true;
    if (notesDet) notesDet.hidden = true;
    return;
  }

  const info = state.latestUpdate;
  if (info?.update_available) {
    badgeEl.classList.add('ready');
    badgeEl.textContent = `Update v${info.latest_version}`;
    if (textEl) {
      textEl.textContent = info.uses_installer
        ? `Versie v${info.latest_version} staat klaar. GuideSlide downloadt de update, controleert het bestand op veiligheid en start daarna automatisch opnieuw op.`
        : `Versie v${info.latest_version} staat klaar. GuideSlide werkt je draagbare versie veilig bij en start direct opnieuw op.`;
    }
    if (installBtn) {
      installBtn.hidden = false;
      installBtn.textContent = `Bijwerken naar v${info.latest_version}`;
    }
    if (notesDet && notesBody) {
      const hasNotes = Boolean((info.notes || '').trim());
      notesDet.hidden = !hasNotes;
      notesBody.textContent = info.notes || '';
    }
  } else if (info) {
    badgeEl.classList.add('ready');
    badgeEl.textContent = t('updates_uptodate', 'Up-to-date ✓');
    if (textEl) textEl.textContent = `GuideSlide v${info.current_version}`;
    if (installBtn) installBtn.hidden = true;
    if (notesDet) notesDet.hidden = true;
  } else {
    badgeEl.classList.remove('ready');
    badgeEl.textContent = t('updates_ready', 'Gereed');
    if (textEl) {
      textEl.textContent = t(
        'updates_ready_desc',
        'Klik op Controleren op updates om direct te kijken of er een nieuwere versie beschikbaar is.'
      );
    }
    if (installBtn) installBtn.hidden = true;
    if (notesDet) notesDet.hidden = true;
  }
}

function syncExportDialogValues() {
  if (!state.settings) return;
  const hasSteps = Boolean(state.project?.steps?.length);
  const emptyNotice = document.getElementById('exportEmptyNotice');
  if (emptyNotice) emptyNotice.hidden = hasSteps;
  document.querySelectorAll('#exportDialog .export-card').forEach((card) => {
    card.disabled = !hasSteps;
  });

  let mp4q = state.settings.mp4_quality || 'FullHd1080p';
  if (mp4q === 'Ultra1080p60') mp4q = 'FullHd1080p';
  document.querySelectorAll('#mp4QualityCards .q-card').forEach((c) => {
    c.classList.toggle('active', c.dataset.mp4q === mp4q);
  });

  const pace = state.settings.video_pace || 'Normal';
  document.querySelectorAll('#videoPaceSeg [data-pace]').forEach((b) => {
    b.classList.toggle('active', b.dataset.pace === pace);
  });

  const profiles = getProfilesList(state.settings);
  const prof = getActiveProfile(state.settings);
  const b = prof?.branding || state.settings.branding || {};

  const expSel = document.getElementById('exportProfileSelect');
  if (expSel && prof) {
    expSel.innerHTML = '<button><selectedcontent></selectedcontent></button>';
    profiles.forEach((p) => {
      const opt = document.createElement('option');
      opt.value = p.id;
      opt.textContent = p.name || 'Sjabloon';
      expSel.appendChild(opt);
    });
    expSel.value = prof.id;
  }

  const wordName = b.docx_template_path ? (b.docx_source_name || b.template_source_name || 'Word-sjabloon') : null;
  const pptxName = b.pptx_template_path ? (b.pptx_source_name || b.template_source_name || 'PowerPoint-sjabloon') : null;

  const docxDesc = document.getElementById('docxCardDesc');
  if (docxDesc) {
    docxDesc.textContent = wordName
      ? `Plaatst je handleiding direct in '${wordName}' met behoud van kop- en voettekst.`
      : t('exp_docx_desc', 'Bewerkbaar Word-document met genummerde stappen, afbeeldingen en jouw eigen sjabloon.');
  }
  const pptxDesc = document.getElementById('pptxCardDesc');
  if (pptxDesc) {
    pptxDesc.textContent = pptxName
      ? `Gebruikt het kleurenpalet en lettertype van '${pptxName}' met bewerkbare vormen.`
      : t('exp_pptx_desc', 'Presentatie waarin je elke afbeelding, cirkel en tekst nog los kunt aanpassen.');
  }
}

/* ============================================================================
   PROGRESS, TOASTS & CONFIRMATION
   ============================================================================ */
function promoteTopLayer(el) {
  if (!el || typeof el.showPopover !== 'function') return;
  try {
    if (!el.matches(':popover-open')) {
      el.showPopover();
    }
  } catch (_) {}
}

function announceLive(text) {
  if (!text) return;
  if (typeof document.ariaNotify === 'function') {
    try {
      document.ariaNotify(text);
      return;
    } catch (_) {}
  }
  const live = document.getElementById('ariaLiveFallback');
  if (live) {
    live.textContent = '';
    requestAnimationFrame(() => {
      live.textContent = text;
    });
  }
}

function dismissOverlaysForRecording() {
  const stack = document.getElementById('toastStack');
  if (stack) {
    stack.innerHTML = '';
    hidePopoverSafe('toastStack');
  }
  hidePopoverSafe('dropOverlay');
  hideProgress();
  document.querySelectorAll('dialog[open]').forEach((dlg) => {
    try { dlg.close('cancel'); } catch (_) {}
  });
}

function showProgress(frac, text, cancellable = false) {
  if (state.recording) return;
  const pill = document.getElementById('progressPill');
  const wasOpen = pill.matches(':popover-open');
  if (!wasOpen) {
    state.cancellingProgress = false;
  }
  const label = text || 'Bezig…';
  if (!state.cancellingProgress) {
    document.getElementById('progressText').textContent = label;
  }
  const safeFrac = typeof frac === 'number' && Number.isFinite(frac) ? frac : 0;
  const pct = Math.round(Math.min(1, Math.max(0, safeFrac)) * 100);
  document.getElementById('progressBarFill').style.width = `${Math.max(3, pct)}%`;
  const nativeProg = document.getElementById('progressBarNative');
  if (nativeProg) nativeProg.value = pct;
  document.getElementById('progressPct').textContent = `${pct}%`;

  const cancelBtn = document.getElementById('btnCancelProgress');
  if (cancelBtn) {
    cancelBtn.hidden = !cancellable;
    if (!state.cancellingProgress) {
      cancelBtn.disabled = false;
      cancelBtn.textContent = t('cancel', 'Annuleren');
    }
  }
  if (!wasOpen) {
    state.progressWasOpen = true;
    promoteTopLayer(pill);
    announceLive(label);
  }
}

function hideProgress() {
  state.cancellingProgress = false;
  state.progressWasOpen = false;
  hidePopoverSafe('progressPill');
  const cancelBtn = document.getElementById('btnCancelProgress');
  if (cancelBtn) {
    cancelBtn.disabled = false;
    cancelBtn.textContent = t('cancel', 'Annuleren');
    cancelBtn.hidden = true;
  }
}

function flushQueuedToastsIfNoModal() {
  if (state.recording || document.querySelector('dialog[open]') || state.queuedToasts.length === 0) return;
  const queued = state.queuedToasts.splice(0);
  queued.forEach((item) =>
    showToast(item.kind, item.title, item.message, item.actions, { ...item.options, suppressWhenModalOpen: false })
  );
}

function showToast(kind, title, message, actions = [], options = {}) {
  if (state.recording) {
    state.queuedToasts.push({ kind, title, message, actions, options });
    return;
  }
  if (options.suppressWhenModalOpen !== false && document.querySelector('dialog[open]')) {
    state.queuedToasts.push({ kind, title, message, actions, options });
    return;
  }

  const stack = document.getElementById('toastStack');
  const priorFocus =
    document.activeElement instanceof HTMLElement && !stack.contains(document.activeElement)
      ? document.activeElement
      : null;
  const el = document.createElement('div');
  el.className = `toast ${kind}`;
  el.innerHTML = `
    <div class="toast-head">
      <div class="toast-title"></div>
      <button type="button" class="toast-close" aria-label="${escapeHtml(t('close', 'Sluiten'))}">
        <svg width="13" height="13" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.2" stroke-linecap="round" aria-hidden="true"><path d="M18 6 6 18"/><path d="m6 6 12 12"/></svg>
      </button>
    </div>
    <div class="toast-msg"></div>
  `;
  el.querySelector('.toast-title').textContent = title;
  el.querySelector('.toast-msg').textContent = message;

  const dismiss = () => {
    const hadFocus = el.contains(document.activeElement);
    const nextFocus =
      el.nextElementSibling?.querySelector('.toast-close') ||
      el.previousElementSibling?.querySelector('.toast-close');
    el.remove();
    if (stack.children.length === 0) {
      hidePopoverSafe('toastStack');
      if (hadFocus && priorFocus && priorFocus.isConnected) {
        try { priorFocus.focus(); } catch (_) {}
      }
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
      b.addEventListener('click', () => {
        dismiss();
        a.onClick();
      });
      row.appendChild(b);
    });
    el.appendChild(row);
  }

  stack.appendChild(el);
  promoteTopLayer(stack);
  announceLive(`${title}. ${message}${actions.length ? ' Acties beschikbaar.' : ''}`);

  const duration = options.duration || (actions.length ? 9000 : 5500);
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
  openDialogSafe(document.getElementById('confirmDialog'));
}

/* --- HELPERS & MULTI-STEP DEBOUNCED SAVE QUEUE --- */
function rgbToHex([r, g, b]) {
  return '#' + [r, g, b].map((v) => Math.max(0, Math.min(255, v)).toString(16).padStart(2, '0')).join('');
}

function hexToRgb(hex) {
  const c = String(hex || '').replace('#', '').trim();
  const parse = (s, fb) => {
    const n = parseInt(s, 16);
    return Number.isNaN(n) ? fb : n;
  };
  return [parse(c.slice(0, 2), 43), parse(c.slice(2, 4), 89), parse(c.slice(4, 6), 240)];
}

function escapeHtml(s) {
  return String(s)
    .replace(/&/g, '&amp;')
    .replace(/</g, '&lt;')
    .replace(/>/g, '&gt;')
    .replace(/"/g, '&quot;')
    .replace(/'/g, '&#39;');
}

let pendingMetaTimer = null;
let pendingMetaDirty = false;
let pendingMetaPayload = null;

function scheduleMetaSave() {
  if (!state.project) return;
  pendingMetaDirty = true;
  pendingMetaPayload = {
    projectId: state.projectId,
    title: state.project.title,
    subtitle: state.project.subtitle,
    introduction: state.project.introduction,
  };
  clearTimeout(pendingMetaTimer);
  pendingMetaTimer = setTimeout(flushPendingMetaSave, 300);
}

function flushPendingMetaSave() {
  if (!pendingMetaDirty || !pendingMetaPayload) return;
  clearTimeout(pendingMetaTimer);
  pendingMetaTimer = null;
  pendingMetaDirty = false;
  const p = pendingMetaPayload;
  pendingMetaPayload = null;
  sendIpc('update_project_meta', {
    title: p.title,
    subtitle: p.subtitle,
    introduction: p.introduction,
  });
  setSaveChipState(true);
}

const pendingStepSaves = new Map();
let pendingStepSaveTimer = null;

function reapplyPendingEditsToProject() {
  if (!state.project) return;
  if (pendingMetaDirty && pendingMetaPayload && pendingMetaPayload.projectId === state.projectId) {
    state.project.title = pendingMetaPayload.title;
    state.project.subtitle = pendingMetaPayload.subtitle;
    state.project.introduction = pendingMetaPayload.introduction;
  }
  if (pendingStepSaves.size > 0 && Array.isArray(state.project.steps)) {
    for (const [id, saved] of pendingStepSaves.entries()) {
      const target = state.project.steps.find((s) => s.id === id);
      if (target) {
        target.title = saved.title;
        target.description = saved.description;
        target.tip = saved.tip;
      }
    }
  }
}

function flushPendingStepTextSave() {
  if (pendingStepSaveTimer) {
    clearTimeout(pendingStepSaveTimer);
    pendingStepSaveTimer = null;
  }
  if (pendingStepSaves.size === 0) return;
  for (const s of pendingStepSaves.values()) {
    sendIpc('update_step', {
      id: s.id,
      title: s.title,
      description: s.description,
      tip: s.tip,
    });
  }
  pendingStepSaves.clear();
  setSaveChipState(true);
}

function flushAllPendingSaves() {
  flushPendingMetaSave();
  flushPendingStepTextSave();
}

function cancelAllPendingSaves() {
  clearTimeout(pendingMetaTimer);
  pendingMetaTimer = null;
  pendingMetaDirty = false;
  pendingMetaPayload = null;
  clearTimeout(pendingStepSaveTimer);
  pendingStepSaveTimer = null;
  pendingStepSaves.clear();
}

function saveStepTextDebounced(step) {
  pendingStepSaves.set(step.id, {
    id: step.id,
    title: step.title,
    description: step.description,
    tip: step.tip,
  });
  clearTimeout(pendingStepSaveTimer);
  pendingStepSaveTimer = setTimeout(flushPendingStepTextSave, 280);
}

/* ============================================================================
   EVENT WIRING
   ============================================================================ */
function wireEvents() {
  wireDialogs();

  // Flush any in-flight typing immediately before window closes
  window.addEventListener('beforeunload', flushAllPendingSaves);
  window.addEventListener('pagehide', flushAllPendingSaves);

  // Floating Recorder Controls (entire non-button bar surface is draggable!)
  document.getElementById('recorderPill').addEventListener('mousedown', (e) => {
    if (e.button !== 0 || e.target.closest('button')) return;
    sendIpc('drag_window');
  });
  document.getElementById('dragGrip').addEventListener('mousedown', (e) => {
    if (e.button !== 0) return;
    e.stopPropagation();
    sendIpc('drag_window');
  });
  document.getElementById('btnRecPause').addEventListener('click', () => {
    if (state.stoppingRecording) return;
    sendIpc('toggle_pause');
  });
  document.getElementById('btnRecShot').addEventListener('click', () => {
    if (state.stoppingRecording) return;
    sendIpc('manual_screenshot');
  });
  document.getElementById('btnRecStop').addEventListener('click', () => {
    if (state.stoppingRecording) return;
    setStopButtonBusy(true);
    sendIpc('stop_recording');
  });

  // Left Craft Rail Toggle & Narrow Backdrop
  document.getElementById('btnRailToggle').addEventListener('click', toggleRail);
  document.getElementById('btnRailClose').addEventListener('click', toggleRail);
  document.getElementById('railBackdrop').addEventListener('click', closeRailOverlayIfNarrow);

  // ResizeObserver on #shotViewport keeps ActiveWindow aspect & overlays crisp on rail toggle/resize
  const shotViewport = document.getElementById('shotViewport');
  if (shotViewport && typeof ResizeObserver === 'function') {
    const ro = new ResizeObserver(() => {
      const sel = getSelectedStep();
      if (sel && state.view === 'editor' && state.editorMode === 'step' && !state.editingOverview && sel.step.screenshot_file) {
        scheduleStageOverlays(sel.step, sel.idx + 1);
      }
    });
    ro.observe(shotViewport);
  }
  window.addEventListener('resize', () => {
    syncRailClasses();
    const sel = getSelectedStep();
    if (sel && state.view === 'editor' && state.editorMode === 'step' && !state.editingOverview && sel.step.screenshot_file) {
      scheduleStageOverlays(sel.step, sel.idx + 1);
    }
  });

  function performUndo() {
    const hasPending = pendingStepSaves.size > 0 || pendingMetaDirty;
    if (hasPending) {
      flushAllPendingSaves();
    } else if (!state.canUndo) {
      return;
    }
    sendIpc('undo');
  }

  function performRedo() {
    if (!state.canRedo) return;
    cancelAllPendingSaves();
    sendIpc('redo');
  }

  // Undo / Redo & Cancel Progress Buttons
  document.getElementById('btnUndo').addEventListener('click', performUndo);
  document.getElementById('btnRedo').addEventListener('click', performRedo);
  document.getElementById('btnCancelProgress').addEventListener('click', (e) => {
    state.cancellingProgress = true;
    const btn = e.currentTarget;
    btn.disabled = true;
    btn.textContent = 'Stoppen…';
    document.getElementById('progressText').textContent = 'Bezig met annuleren…';
    sendIpc('cancel_task');
  });

  // Navigation: Bibliotheek & Brand Home (triggers async background refresh too)
  const goToLibrary = () => {
    flushAllPendingSaves();
    state.view = 'library';
    closeRailOverlayIfNarrow();
    renderViewVisibility();
    renderLibrary();
    sendIpc('refresh_library');
  };
  document.getElementById('navLibrary').addEventListener('click', goToLibrary);
  document.getElementById('btnBrandHome').addEventListener('click', goToLibrary);
  document.getElementById('btnCrumbLib').addEventListener('click', goToLibrary);

  // Centered Mode Switch (Dia | Document)
  document.getElementById('modeStepBtn').addEventListener('click', () => {
    flushAllPendingSaves();
    state.editorMode = 'step';
    renderViewVisibility();
    renderEditor();
  });
  document.getElementById('modeDocBtn').addEventListener('click', () => {
    flushAllPendingSaves();
    state.editorMode = 'document';
    state.editingOverview = false;
    renderViewVisibility();
    renderEditor();
  });

  // Recording CTAs (instant start — zero permission gate!)
  document.getElementById('btnRecord').addEventListener('click', () => {
    flushAllPendingSaves();
    closeRailOverlayIfNarrow();
    sendIpc('start_recording', { new_guide: true });
  });
  document.getElementById('btnHeaderRecord')?.addEventListener('click', () => {
    flushAllPendingSaves();
    sendIpc('start_recording', { new_guide: true });
  });
  document.getElementById('btnContinueRecord').addEventListener('click', () => {
    flushAllPendingSaves();
    closeRailOverlayIfNarrow();
    sendIpc('start_recording', { new_guide: false });
  });
  document.getElementById('btnEmptyRecord').addEventListener('click', () => {
    flushAllPendingSaves();
    sendIpc('start_recording', { new_guide: false });
  });
  document.getElementById('btnEmptyDemo').addEventListener('click', () => sendIpc('load_demo_guide'));

  // Header Title live edit
  document.getElementById('headerTitleInput').addEventListener('input', (e) => {
    if (!state.project) return;
    state.project.title = e.target.value;
    document.getElementById('sidebarGuideTitle').textContent = e.target.value || t('untitled_manual', 'Naamloze handleiding');
    setValSafe('ovTitleInput', e.target.value);
    const docTitleEl = document.querySelector('[data-doc-meta="title"]');
    if (docTitleEl && document.activeElement !== docTitleEl) {
      docTitleEl.value = e.target.value;
      autoResizeFallback(docTitleEl);
    }
    setSaveChipState(false);
    scheduleMetaSave();
  });

  // Theme 2-Segment Toggle (Licht | Donker)
  const setTheme = (dark) => {
    if (!state.settings || Boolean(state.settings.dark_mode) === dark) return;
    flushAllPendingSaves();
    state.settings.dark_mode = dark;
    applyBrandingAndTheme();
    sendIpc('update_settings', state.settings);
  };
  document.getElementById('btnThemeLight').addEventListener('click', () => setTheme(false));
  document.getElementById('btnThemeDark').addEventListener('click', () => setTheme(true));

  // Direct 1-click Windows OCR Foto-controle
  document.getElementById('btnPhotoCheck')?.addEventListener('click', () => {
    if (!state.project?.steps?.length) return;
    flushAllPendingSaves();
    sendIpc('smart_offline_polish');
  });

  // Per-Guide Language Dialog (100% instant, zero AI models)
  document.getElementById('btnGuideLang')?.addEventListener('click', openTranslateDialog);
  document.getElementById('btnCoverLang')?.addEventListener('click', openTranslateDialog);
  document.getElementById('btnTranslateAppLang')?.addEventListener('click', async () => {
    await closeDialogAnimated(document.getElementById('translateDialog'), 'cancel');
    openSettingsModal('recording');
    requestAnimationFrame(() => document.getElementById('setLanguage')?.focus());
  });
  document.querySelectorAll('input[name="translateMode"]').forEach((r) => {
    r.addEventListener('change', syncTranslateDialogCta);
  });
  document.getElementById('translateCreateCopy')?.addEventListener('change', syncTranslateDialogCta);
  document.getElementById('btnTranslateApply')?.addEventListener('click', () => {
    const dlg = document.getElementById('translateDialog');
    const targetLang = document.getElementById('translateTargetLang')?.value || 'en';
    const mode = document.querySelector('input[name="translateMode"]:checked')?.value || 'quick';
    const createCopy = Boolean(document.getElementById('translateCreateCopy')?.checked);
    const currentCode = resolveGuideLanguage();
    if (!createCopy && targetLang === currentCode) {
      closeDialogAnimated(dlg, 'cancel');
      showToast(
        'info',
        t('translate_title', 'Taal van deze handleiding'),
        'Deze handleiding staat al in deze taal. Kies een andere doeltaal of vink kopie aan.'
      );
      return;
    }
    flushAllPendingSaves();
    closeDialogAnimated(dlg, 'apply');
    sendIpc('set_guide_language', {
      language: targetLang,
      convert_steps: mode !== 'meta',
      create_copy: createCopy,
    });
  });

  // Modals Open
  document.getElementById('btnOpenExport').addEventListener('click', () => {
    flushAllPendingSaves();
    syncExportDialogValues();
    openDialogSafe(document.getElementById('exportDialog'));
  });
  document.getElementById('btnOpenSettings').addEventListener('click', () => {
    closeRailOverlayIfNarrow();
    openSettingsModal('branding');
  });
  document.getElementById('btnHeaderSettings')?.addEventListener('click', () => {
    openSettingsModal('branding');
  });
  document.getElementById('btnRailUpdate').addEventListener('click', () => {
    closeRailOverlayIfNarrow();
    openSettingsModal('updates');
  });

  // Confirm Dialog OK (dispatches via dialog.returnValue = 'confirm' in close listener!)
  document.getElementById('btnConfirmOk').addEventListener('click', () => {
    closeDialogAnimated(document.getElementById('confirmDialog'), 'confirm');
  });

  // Library Actions
  document.getElementById('libSearch').addEventListener('input', renderLibrary);
  document.getElementById('libSort')?.addEventListener('change', renderLibrary);
  document.getElementById('btnLibNewEmpty').addEventListener('click', () => {
    flushAllPendingSaves();
    state.view = 'editor';
    sendIpc('create_new_guide', {});
  });
  document.getElementById('btnLibOpenFile').addEventListener('click', () => {
    flushAllPendingSaves();
    sendIpc('open_project_file');
  });

  // Rail Outline Actions
  document.getElementById('btnSelectOverview').addEventListener('click', () => {
    flushAllPendingSaves();
    state.view = 'editor';
    state.editorMode = 'step';
    state.editingOverview = true;
    closeRailOverlayIfNarrow();
    renderViewVisibility();
    renderEditor();
  });
  document.getElementById('btnAddNote').addEventListener('click', () => {
    flushAllPendingSaves();
    state.view = 'editor';
    sendIpc('add_note_step');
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
      document.getElementById('sidebarGuideTitle').textContent = state.project.title || t('untitled_manual', 'Naamloze handleiding');
      setSaveChipState(false);
      scheduleMetaSave();
    });
  });

  document.getElementById('btnJumpFirstStep').addEventListener('click', () => {
    flushAllPendingSaves();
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
    flushAllPendingSaves();
    const sel = getSelectedStep();
    if (sel) sendIpc('duplicate_step', { id: sel.step.id });
  });
  document.getElementById('btnStepDel').addEventListener('click', () => {
    flushAllPendingSaves();
    const sel = getSelectedStep();
    if (!sel) return;
    const steps = state.project?.steps || [];
    const nextSel = sel.idx > 0 ? steps[sel.idx - 1] : steps[sel.idx + 1] || null;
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
    const outlineTitle = document.querySelector(`.outline-step[data-id="${CSS.escape(sel.step.id)}"] .outline-title`);
    if (outlineTitle) outlineTitle.textContent = sel.step.title || `${t('dia_badge', 'Dia')} ${sel.idx + 1}`;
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

  document.getElementById('inspKind').addEventListener('change', (e) => {
    const sel = getSelectedStep();
    if (!sel) return;
    const prevKind = sel.step.kind;
    sel.step.kind = e.target.value;
    const payload = { id: sel.step.id, kind: sel.step.kind };
    if (prevKind === 'DragDrop' && sel.step.kind !== 'DragDrop') {
      sel.step.drag_to_pos = null;
      payload.drag_to_pos = null;
    }
    if (sel.step.kind === 'TypeText') {
      sel.step.show_click_indicator = false;
      sel.step.show_field_highlight = true;
      payload.show_click_indicator = false;
      payload.show_field_highlight = true;
    } else if (sel.step.kind === 'DragDrop') {
      sel.step.show_click_indicator = true;
      sel.step.show_field_highlight = false;
      sel.step.highlight_rects = [];
      payload.show_click_indicator = true;
      payload.show_field_highlight = false;
      payload.highlight_rects = [];
      if (!sel.step.click_pos) {
        sel.step.click_pos = [0.5, 0.5];
        payload.click_pos = [0.5, 0.5];
      }
    } else if (
      sel.step.kind === 'LeftClick' ||
      sel.step.kind === 'RightClick' ||
      sel.step.kind === 'DoubleClick'
    ) {
      const hasFrames = getStepHighlightRects(sel.step).length > 0;
      if (!hasFrames) {
        sel.step.show_click_indicator = true;
        payload.show_click_indicator = true;
        if (!sel.step.click_pos) {
          sel.step.click_pos = [0.5, 0.5];
          payload.click_pos = [0.5, 0.5];
        }
      }
    }
    sendIpc('update_step', payload);
    renderEditor();
  });

  document.getElementById('btnDismissMisclick').addEventListener('click', () => {
    const sel = getSelectedStep();
    if (!sel) return;
    sel.step.flagged_misclick = false;
    sel.step.check_note = '';
    sendIpc('update_step', { id: sel.step.id, flagged_misclick: false, check_note: '' });
    renderEditor();
  });

  // WAI-ARIA Docked Media Toolbar: use native `focusgroup="toolbar wrap"`, fallback only when unsupported
  const stageToolbar = document.getElementById('stageToolbar');
  if (stageToolbar && !('focusGroup' in HTMLElement.prototype)) {
    const syncToolbarTabStops = (activeBtn) => {
      const items = Array.from(stageToolbar.querySelectorAll('button:not([hidden]):not(:disabled)'));
      const chosen = activeBtn && items.includes(activeBtn) ? activeBtn : items[0];
      items.forEach((b) => { b.tabIndex = b === chosen ? 0 : -1; });
    };
    syncToolbarTabStops(null);
    stageToolbar.addEventListener('focusin', ({ target }) => {
      if (target && target.tagName === 'BUTTON') syncToolbarTabStops(target);
    });
    stageToolbar.addEventListener('keydown', (e) => {
      if (!['ArrowLeft', 'ArrowRight', 'Home', 'End'].includes(e.key)) return;
      if (e.target.tagName === 'INPUT') return;
      const items = Array.from(stageToolbar.querySelectorAll('button:not([hidden]):not(:disabled)'));
      const curIdx = items.indexOf(document.activeElement);
      if (curIdx < 0 || items.length < 2) return;
      e.preventDefault();
      const rtl = getComputedStyle(stageToolbar).direction === 'rtl';
      let nextIdx = curIdx;
      if (e.key === 'ArrowRight') nextIdx = (curIdx + (rtl ? -1 : 1) + items.length) % items.length;
      else if (e.key === 'ArrowLeft') nextIdx = (curIdx + (rtl ? 1 : -1) + items.length) % items.length;
      else if (e.key === 'Home') nextIdx = 0;
      else if (e.key === 'End') nextIdx = items.length - 1;
      syncToolbarTabStops(items[nextIdx]);
      items[nextIdx]?.focus();
    });
  }

  document.getElementById('toolMoveClick').addEventListener('click', () => {
    state.tool = 'move';
    renderEditor();
  });
  document.getElementById('toolDrawBox')?.addEventListener('click', () => {
    state.tool = 'box';
    renderEditor();
  });
  document.getElementById('toolDrawBlur').addEventListener('click', () => {
    state.tool = 'blur';
    renderEditor();
  });
  document.getElementById('stageBlurBadge')?.addEventListener('click', () => {
    state.tool = 'blur';
    renderEditor();
  });

  document.getElementById('btnRecognizeBtn')?.addEventListener('click', () => {
    const sel = getSelectedStep();
    if (!sel || !sel.step.screenshot_file || sel.step.kind === 'TypeText') return;
    if (state.recognizingStepId === sel.step.id) return;
    flushAllPendingSaves();
    state.recognizingStepId = sel.step.id;
    syncRecognizeButtonState();
    sendIpc('recognize_step_button', { id: sel.step.id });
  });

  document.getElementById('btnToggleClickDot').addEventListener('click', () => {
    const sel = getSelectedStep();
    if (!sel) return;
    sel.step.show_click_indicator = !sel.step.show_click_indicator;
    const payload = {
      id: sel.step.id,
      show_click_indicator: sel.step.show_click_indicator,
    };
    if (sel.step.show_click_indicator && !sel.step.click_pos) {
      sel.step.click_pos = [0.5, 0.5];
      payload.click_pos = [0.5, 0.5];
    }
    renderFocusStage(state.project.steps);
    syncOutlineClickDot(sel.step);
    sendIpc('update_step', payload);
  });

  const replaceCurrentStepImage = () => {
    flushAllPendingSaves();
    const sel = getSelectedStep();
    if (!sel) return;
    sendIpc('replace_step_image', { id: sel.step.id });
  };
  document.getElementById('btnReplaceShot')?.addEventListener('click', replaceCurrentStepImage);
  document.getElementById('emptyShotCard')?.addEventListener('click', replaceCurrentStepImage);

  document.getElementById('btnClearBoxes')?.addEventListener('click', () => {
    flushAllPendingSaves();
    const sel = getSelectedStep();
    if (!sel) return;
    sel.step.highlight_rects = [];
    sel.step.show_field_highlight = false;
    if (!sel.step.ui_info) sel.step.ui_info = {};
    sel.step.ui_info.element_rect = null;
    renderFocusStage(state.project.steps);
    syncOutlineClickDot(sel.step);
    sendIpc('update_step', {
      id: sel.step.id,
      highlight_rects: [],
      element_rect: null,
      show_field_highlight: false,
    });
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

  const zoomSlider = document.getElementById('zoomSlider');
  zoomSlider.addEventListener('pointerdown', () => { state.draggingZoom = true; });
  zoomSlider.addEventListener('pointerup', () => { state.draggingZoom = false; });
  zoomSlider.addEventListener('blur', () => { state.draggingZoom = false; });
  zoomSlider.addEventListener('input', (e) => {
    const sel = getSelectedStep();
    if (!sel) return;
    sel.step.zoom_level = parseFloat(e.target.value);
    document.getElementById('zoomVal').textContent = `${sel.step.zoom_level.toFixed(2)}×`;
    const maskEl = document.getElementById('shotCropMask');
    const canPan =
      state.tool === 'move' &&
      !sel.step.show_click_indicator &&
      sel.step.crop_mode === 'SmartZoom' &&
      sel.step.zoom_level > 1.05;
    if (maskEl) maskEl.classList.toggle('pan-cursor', canPan);
    if (state.tool === 'move' && !sel.step.show_click_indicator) {
      const hintEl = document.getElementById('stageHint');
      if (hintEl) {
        hintEl.textContent = canPan
          ? t('hint_pan', 'Klik om te centreren of sleep over de afbeelding om het zoomgebied te verschuiven (zonder cirkel).')
          : t('hint_focus', 'Klik op de afbeelding om het focuspunt te verplaatsen (zonder cirkel).');
      }
    }
    scheduleStageOverlays(sel.step, sel.idx + 1);
  });
  zoomSlider.addEventListener('change', (e) => {
    state.draggingZoom = false;
    const sel = getSelectedStep();
    if (!sel) return;
    sendIpc('update_step', { id: sel.step.id, zoom_level: parseFloat(e.target.value) });
  });

  // 1-Click Zoom Reset Pill (`1.55×`)
  document.getElementById('zoomVal')?.addEventListener('click', () => {
    const sel = getSelectedStep();
    if (!sel || sel.step.crop_mode !== 'SmartZoom') return;
    const targetZoom = 1.55;
    sel.step.zoom_level = targetZoom;
    zoomSlider.value = targetZoom;
    document.getElementById('zoomVal').textContent = `${targetZoom.toFixed(2)}×`;
    applyStageOverlays(sel.step, sel.idx + 1);
    sendIpc('update_step', { id: sel.step.id, zoom_level: targetZoom });
  });

  document.getElementById('btnClearBlurs').addEventListener('click', () => {
    flushAllPendingSaves();
    const sel = getSelectedStep();
    if (!sel) return;
    sel.step.blur_rects = [];
    sendIpc('update_step', { id: sel.step.id, blur_rects: [] });
  });

  // Bottom Stepper Navigation
  document.getElementById('btnPrevStep').addEventListener('click', () => stepBy(-1));
  document.getElementById('btnNextStep').addEventListener('click', () => stepBy(1));

  // Pointer-Captured Screenshot Focus/Pan, Drag-to-Highlight (`Kader`) & Drag-to-Blur
  const mask = document.getElementById('shotCropMask');
  const dragBox = document.getElementById('dragBlurPreview');
  const dragHighlightBox = document.getElementById('dragHighlightPreview');

  function screenToOrigWithCrop(clientX, clientY, crop) {
    const rect = mask.getBoundingClientRect();
    const u = Math.min(1, Math.max(0, (clientX - rect.left) / Math.max(1, rect.width)));
    const v = Math.min(1, Math.max(0, (clientY - rect.top) / Math.max(1, rect.height)));
    return {
      u,
      v,
      ox: Math.min(1, Math.max(0, crop.x + u * crop.w)),
      oy: Math.min(1, Math.max(0, crop.y + v * crop.h)),
    };
  }

  function screenToOrig(clientX, clientY, step) {
    return screenToOrigWithCrop(clientX, clientY, computeNormalizedCrop(step));
  }

  mask.addEventListener('pointerdown', (ev) => {
    if (ev.button !== 0) return;
    if (ev.target.closest('.blur-box-del') || ev.target.closest('.field-highlight-del')) return;
    const sel = getSelectedStep();
    if (!sel || !sel.step.screenshot_file) return;
    const crop = computeNormalizedCrop(sel.step);
    const pt = screenToOrigWithCrop(ev.clientX, ev.clientY, crop);

    if (state.tool === 'move') {
      const canPan =
        !sel.step.show_click_indicator &&
        sel.step.crop_mode === 'SmartZoom' &&
        (sel.step.zoom_level || 1.55) > 1.05;
      if (canPan) {
        const startCenter = [crop.x + crop.w * 0.5, crop.y + crop.h * 0.5];
        state.panDrag = {
          stepId: sel.step.id,
          pointerId: ev.pointerId,
          startX: ev.clientX,
          startY: ev.clientY,
          startCrop: crop,
          startCenter,
          clickOrig: [pt.ox, pt.oy],
          moved: false,
        };
        try { mask.setPointerCapture(ev.pointerId); } catch (_) {}
        mask.classList.add('panning');
      } else if (sel.step.kind === 'DragDrop' && sel.step.show_click_indicator) {
        const rect = mask.getBoundingClientRect();
        let mode = 'both';
        if (sel.step.drag_to_pos) {
          // Match clamped visual ring position so grabbing edge-clamped drop targets works seamlessly!
          const du = Math.min(0.98, Math.max(0.02, (sel.step.drag_to_pos[0] - crop.x) / Math.max(0.001, crop.w)));
          const dv = Math.min(0.98, Math.max(0.02, (sel.step.drag_to_pos[1] - crop.y) / Math.max(0.001, crop.h)));
          const distToEndPx = Math.hypot((pt.u - du) * rect.width, (pt.v - dv) * rect.height);
          if (distToEndPx <= 28) {
            mode = 'end';
          }
        }
        state.arrowDrag = {
          stepId: sel.step.id,
          pointerId: ev.pointerId,
          startX: ev.clientX,
          startY: ev.clientY,
          startCrop: crop,
          startOrig: [pt.ox, pt.oy],
          mode,
          moved: false,
        };
        try { mask.setPointerCapture(ev.pointerId); } catch (_) {}
      } else {
        // Avoid phantom undo entries when clicking on a FullScreen slide with click circle turned off!
        if (sel.step.crop_mode === 'FullScreen' && !sel.step.show_click_indicator) {
          return;
        }
        if (sel.step.kind === 'TypeText') {
          state.userPannedSteps.add(sel.step.id);
        }
        sel.step.click_pos = [pt.ox, pt.oy];
        applyStageOverlays(sel.step, sel.idx + 1);
        syncOutlineClickDot(sel.step);
        sendIpc('update_step', {
          id: sel.step.id,
          click_pos: [pt.ox, pt.oy],
        });
      }
    } else if (state.tool === 'box') {
      const handleEl = ev.target.closest('.field-highlight-handle');
      const boxEl = ev.target.closest('.field-highlight.is-editable');
      const existingRects = getStepHighlightRects(sel.step);
      if (handleEl || boxEl) {
        const idx = Number((handleEl || boxEl).dataset.hlIdx);
        if (Number.isInteger(idx) && idx >= 0 && idx < existingRects.length) {
          const cloned = existingRects.map((r) => ({ x: r.x, y: r.y, w: r.w, h: r.h }));
          sel.step.highlight_rects = cloned;
          sel.step.show_field_highlight = true;
          state.boxEditDrag = {
            stepId: sel.step.id,
            pointerId: ev.pointerId,
            idx,
            mode: handleEl ? handleEl.dataset.handle : 'move',
            origRect: { ...cloned[idx] },
            startOrig: [pt.ox, pt.oy],
            startClient: [ev.clientX, ev.clientY],
            crop,
            moved: false,
          };
          try { mask.setPointerCapture(ev.pointerId); } catch (_) {}
          return;
        }
      }
      state.boxDrag = { stepId: sel.step.id, pointerId: ev.pointerId, start: pt, cur: pt, crop };
      try { mask.setPointerCapture(ev.pointerId); } catch (_) {}
      if (dragHighlightBox) {
        dragHighlightBox.hidden = false;
        updateRectPreview(dragHighlightBox, state.boxDrag);
      }
    } else if (state.tool === 'blur') {
      state.blurDrag = { stepId: sel.step.id, pointerId: ev.pointerId, start: pt, cur: pt, crop };
      try { mask.setPointerCapture(ev.pointerId); } catch (_) {}
      dragBox.hidden = false;
      updateRectPreview(dragBox, state.blurDrag);
    }
  });

  mask.addEventListener('pointermove', (ev) => {
    if (state.arrowDrag && state.arrowDrag.pointerId === ev.pointerId) {
      const sel = getSelectedStep();
      if (!sel || sel.step.id !== state.arrowDrag.stepId) {
        cancelAllDrags();
        return;
      }
      const dxPx = ev.clientX - state.arrowDrag.startX;
      const dyPx = ev.clientY - state.arrowDrag.startY;
      if (!state.arrowDrag.moved && Math.hypot(dxPx, dyPx) < 6) return;
      state.arrowDrag.moved = true;
      // Freeze crop during drag so camera never jumps mid-drag when zoomed!
      const pt = screenToOrigWithCrop(ev.clientX, ev.clientY, state.arrowDrag.startCrop);
      if (state.arrowDrag.mode === 'end') {
        sel.step.drag_to_pos = [pt.ox, pt.oy];
      } else {
        sel.step.click_pos = state.arrowDrag.startOrig;
        sel.step.drag_to_pos = [pt.ox, pt.oy];
      }
      scheduleStageOverlays(sel.step, sel.idx + 1, state.arrowDrag.startCrop);
      return;
    }

    if (state.panDrag && state.panDrag.pointerId === ev.pointerId) {
      const sel = getSelectedStep();
      if (!sel || sel.step.id !== state.panDrag.stepId) {
        cancelAllDrags();
        return;
      }
      const dxPx = ev.clientX - state.panDrag.startX;
      const dyPx = ev.clientY - state.panDrag.startY;
      if (!state.panDrag.moved && Math.hypot(dxPx, dyPx) < 5) return;
      state.panDrag.moved = true;
      const rect = mask.getBoundingClientRect();
      const { startCrop, startCenter } = state.panDrag;
      const nx = Math.min(1, Math.max(0, startCenter[0] - (dxPx / Math.max(1, rect.width)) * startCrop.w));
      const ny = Math.min(1, Math.max(0, startCenter[1] - (dyPx / Math.max(1, rect.height)) * startCrop.h));
      sel.step.click_pos = [nx, ny];
      scheduleStageOverlays(sel.step, sel.idx + 1);
      return;
    }

    if (state.boxEditDrag && state.boxEditDrag.pointerId === ev.pointerId) {
      const ed = state.boxEditDrag;
      const sel = getSelectedStep();
      if (!sel || sel.step.id !== ed.stepId || !Array.isArray(sel.step.highlight_rects) || !sel.step.highlight_rects[ed.idx]) {
        cancelAllDrags();
        return;
      }
      if (!ed.moved && Math.hypot(ev.clientX - ed.startClient[0], ev.clientY - ed.startClient[1]) < 3) {
        return;
      }
      ed.moved = true;
      const pt = screenToOrigWithCrop(ev.clientX, ev.clientY, ed.crop);
      const dx = pt.ox - ed.startOrig[0];
      const dy = pt.oy - ed.startOrig[1];
      const o = ed.origRect;
      const minW = 0.014;
      const minH = 0.012;
      let x = o.x;
      let y = o.y;
      let w = o.w;
      let h = o.h;
      if (ed.mode === 'move') {
        x = Math.min(1 - o.w, Math.max(0, o.x + dx));
        y = Math.min(1 - o.h, Math.max(0, o.y + dy));
      } else {
        if (ed.mode.includes('w')) {
          const right = o.x + o.w;
          x = Math.min(right - minW, Math.max(0, o.x + dx));
          w = right - x;
        }
        if (ed.mode.includes('e')) {
          w = Math.min(1 - o.x, Math.max(minW, o.w + dx));
        }
        if (ed.mode.includes('n')) {
          const bottom = o.y + o.h;
          y = Math.min(bottom - minH, Math.max(0, o.y + dy));
          h = bottom - y;
        }
        if (ed.mode.includes('s')) {
          h = Math.min(1 - o.y, Math.max(minH, o.h + dy));
        }
      }
      sel.step.highlight_rects[ed.idx] = { x, y, w, h };
      if (!sel.step.ui_info) sel.step.ui_info = {};
      sel.step.ui_info.element_rect = sel.step.highlight_rects[0] || null;
      scheduleStageOverlays(sel.step, sel.idx + 1, ed.crop);
      return;
    }

    if (state.boxDrag && state.boxDrag.pointerId === ev.pointerId) {
      const sel = getSelectedStep();
      if (!sel || sel.step.id !== state.boxDrag.stepId) {
        cancelAllDrags();
        return;
      }
      state.boxDrag.cur = screenToOrigWithCrop(ev.clientX, ev.clientY, state.boxDrag.crop);
      if (dragHighlightBox) updateRectPreview(dragHighlightBox, state.boxDrag);
      return;
    }

    if (state.blurDrag && state.blurDrag.pointerId === ev.pointerId) {
      const sel = getSelectedStep();
      if (!sel || sel.step.id !== state.blurDrag.stepId) {
        cancelAllDrags();
        return;
      }
      state.blurDrag.cur = screenToOrigWithCrop(ev.clientX, ev.clientY, state.blurDrag.crop);
      updateRectPreview(dragBox, state.blurDrag);
    }
  });

  const finishPointerDrag = (ev) => {
    if (state.arrowDrag && state.arrowDrag.pointerId === ev.pointerId) {
      const ad = state.arrowDrag;
      state.arrowDrag = null;
      try { mask.releasePointerCapture(ad.pointerId); } catch (_) {}
      const sel = getSelectedStep();
      if (!sel || sel.step.id !== ad.stepId) return;
      if (!ad.moved) {
        if (ad.mode === 'end') {
          sel.step.drag_to_pos = ad.startOrig;
        } else {
          sel.step.click_pos = ad.startOrig;
        }
      }
      applyStageOverlays(sel.step, sel.idx + 1);
      syncOutlineClickDot(sel.step);
      sendIpc('update_step', {
        id: sel.step.id,
        click_pos: sel.step.click_pos,
        drag_to_pos: sel.step.drag_to_pos ?? null,
      });
      return;
    }

    if (state.panDrag && state.panDrag.pointerId === ev.pointerId) {
      const pan = state.panDrag;
      state.panDrag = null;
      mask.classList.remove('panning');
      try { mask.releasePointerCapture(pan.pointerId); } catch (_) {}
      const sel = getSelectedStep();
      if (!sel || sel.step.id !== pan.stepId) return;
      if (!pan.moved) {
        sel.step.click_pos = pan.clickOrig;
      }
      if (sel.step.kind === 'TypeText') {
        state.userPannedSteps.add(sel.step.id);
      }
      applyStageOverlays(sel.step, sel.idx + 1);
      if (sel.step.click_pos) {
        sendIpc('update_step', {
          id: sel.step.id,
          click_pos: sel.step.click_pos,
        });
      }
      return;
    }

    if (state.boxEditDrag && state.boxEditDrag.pointerId === ev.pointerId) {
      const ed = state.boxEditDrag;
      state.boxEditDrag = null;
      try { mask.releasePointerCapture(ed.pointerId); } catch (_) {}
      const sel = getSelectedStep();
      if (!sel || sel.step.id !== ed.stepId || !ed.moved) return;
      const nextRects = getStepHighlightRects(sel.step);
      sel.step.highlight_rects = nextRects;
      sel.step.show_field_highlight = nextRects.length > 0;
      if (!sel.step.ui_info) sel.step.ui_info = {};
      sel.step.ui_info.element_rect = nextRects[0] || null;
      renderFocusStage(state.project.steps);
      syncOutlineClickDot(sel.step);
      sendIpc('update_step', {
        id: sel.step.id,
        highlight_rects: nextRects,
        element_rect: nextRects[0] || null,
        show_field_highlight: nextRects.length > 0,
      });
      return;
    }

    if (state.boxDrag && state.boxDrag.pointerId === ev.pointerId) {
      const { stepId, start, cur, pointerId } = state.boxDrag;
      state.boxDrag = null;
      if (dragHighlightBox) dragHighlightBox.hidden = true;
      try { mask.releasePointerCapture(pointerId); } catch (_) {}
      const sel = getSelectedStep();
      if (!sel || sel.step.id !== stepId) return;

      let x = Math.min(start.ox, cur.ox);
      let y = Math.min(start.oy, cur.oy);
      let w = Math.abs(cur.ox - start.ox);
      let h = Math.abs(cur.oy - start.oy);
      if (w < 0.014 || h < 0.010) {
        w = 0.24;
        h = 0.056;
        x = Math.min(1 - w - 0.015, Math.max(0.015, start.ox - w * 0.5));
        y = Math.min(1 - h - 0.015, Math.max(0.015, start.oy - h * 0.5));
      }
      const box = { x, y, w, h };
      const existing = getStepHighlightRects(sel.step).map((r) => ({ x: r.x, y: r.y, w: r.w, h: r.h }));
      const nextRects = [...existing, box];
      if (!sel.step.ui_info) sel.step.ui_info = {};
      sel.step.highlight_rects = nextRects;
      sel.step.ui_info.element_rect = nextRects[0];
      sel.step.show_field_highlight = true;
      state.userPannedSteps.delete(sel.step.id);
      const payload = {
        id: sel.step.id,
        highlight_rects: nextRects,
        element_rect: nextRects[0],
        show_field_highlight: true,
      };
      if (!sel.step.click_pos) {
        sel.step.click_pos = [x + w * 0.5, y + h * 0.5];
        payload.click_pos = sel.step.click_pos;
      }
      renderFocusStage(state.project.steps);
      syncOutlineClickDot(sel.step);
      sendIpc('update_step', payload);
      return;
    }

    if (state.blurDrag && state.blurDrag.pointerId === ev.pointerId) {
      const { stepId, start, cur, pointerId } = state.blurDrag;
      state.blurDrag = null;
      dragBox.hidden = true;
      try { mask.releasePointerCapture(pointerId); } catch (_) {}

      const sel = getSelectedStep();
      if (!sel || sel.step.id !== stepId) return;
      const x = Math.min(start.ox, cur.ox);
      const y = Math.min(start.oy, cur.oy);
      const w = Math.abs(cur.ox - start.ox);
      const h = Math.abs(cur.oy - start.oy);
      if (w > 0.008 && h > 0.008) {
        flushAllPendingSaves();
        const next = [...(sel.step.blur_rects || []), { x, y, w, h }];
        sel.step.blur_rects = next;
        sendIpc('update_step', { id: sel.step.id, blur_rects: next });
      }
    }
  };

  function cancelAllDrags() {
    if (state.arrowDrag) {
      try { mask.releasePointerCapture(state.arrowDrag.pointerId); } catch (_) {}
      state.arrowDrag = null;
    }
    if (state.panDrag) {
      try { mask.releasePointerCapture(state.panDrag.pointerId); } catch (_) {}
      state.panDrag = null;
      mask.classList.remove('panning');
    }
    if (state.boxEditDrag) {
      try { mask.releasePointerCapture(state.boxEditDrag.pointerId); } catch (_) {}
      state.boxEditDrag = null;
    }
    if (state.boxDrag) {
      try { mask.releasePointerCapture(state.boxDrag.pointerId); } catch (_) {}
      state.boxDrag = null;
      if (dragHighlightBox) dragHighlightBox.hidden = true;
    }
    if (state.blurDrag) {
      try { mask.releasePointerCapture(state.blurDrag.pointerId); } catch (_) {}
      state.blurDrag = null;
      dragBox.hidden = true;
    }
  }

  mask.addEventListener('pointerup', finishPointerDrag);
  mask.addEventListener('pointercancel', cancelAllDrags);

  function updateRectPreview(el, drag) {
    const { start, cur } = drag;
    const x = Math.min(start.u, cur.u);
    const y = Math.min(start.v, cur.v);
    const w = Math.abs(cur.u - start.u);
    const h = Math.abs(cur.v - start.v);
    el.style.left = `${x * 100}%`;
    el.style.top = `${y * 100}%`;
    el.style.width = `${w * 100}%`;
    el.style.height = `${h * 100}%`;
  }

  // Export Modal Controls
  document.querySelectorAll('#mp4QualityCards .q-card').forEach((card) => {
    card.addEventListener('click', () => {
      if (!state.settings) return;
      state.settings.mp4_quality = card.dataset.mp4q;
      syncExportDialogValues();
      sendIpc('update_settings', state.settings);
    });
  });

  document.querySelectorAll('#videoPaceSeg [data-pace]').forEach((btn) => {
    btn.addEventListener('click', () => {
      if (!state.settings) return;
      state.settings.video_pace = btn.dataset.pace;
      syncExportDialogValues();
      sendIpc('update_settings', state.settings);
    });
  });

  const exportDlg = document.getElementById('exportDialog');
  document.getElementById('exportProfileSelect').addEventListener('change', (e) => {
    if (!state.settings) return;
    const pid = e.target.value;
    state.settings.active_profile_id = pid;
    syncActiveProfileBranding(state.settings);
    applyBrandingAndTheme();
    syncExportDialogValues();
    sendIpc('select_profile', { id: pid });
  });

  document.getElementById('btnExportEditBrand').addEventListener('click', async () => {
    await closeDialogAnimated(exportDlg, 'cancel');
    openSettingsModal('branding');
  });

  const exportPayload = () => ({
    profile_id: document.getElementById('exportProfileSelect')?.value || state.settings?.active_profile_id,
  });
  const guardExportClick = (fn) => () => {
    if (!state.project?.steps?.length) return;
    closeDialogAnimated(exportDlg, 'export');
    fn();
  };
  document.getElementById('btnDoExportDocx').addEventListener('click', guardExportClick(() => sendIpc('export_docx', exportPayload())));
  document.getElementById('btnDoExportPdf').addEventListener('click', guardExportClick(() => sendIpc('export_pdf', exportPayload())));
  document.getElementById('btnDoExportPptx').addEventListener('click', guardExportClick(() => sendIpc('export_pptx', exportPayload())));
  document.getElementById('btnDoExportMp4').addEventListener(
    'click',
    guardExportClick(() =>
      sendIpc('export_mp4', {
        ...exportPayload(),
        quality: state.settings?.mp4_quality || 'FullHd1080p',
        video_pace: state.settings?.video_pace || 'Normal',
      })
    )
  );
  document.getElementById('btnDoExportHtml').addEventListener('click', guardExportClick(() => sendIpc('export_html', exportPayload())));
  document.getElementById('btnDoExportGuideslide')?.addEventListener(
    'click',
    guardExportClick(() => sendIpc('export_guideslide', exportPayload()))
  );

  // Settings Modal: WAI-ARIA Tabs (Click + ArrowLeft/ArrowRight/Home/End)
  const settingsTabList = document.getElementById('settingsTabs');
  const settingsTabs = Array.from(document.querySelectorAll('#settingsTabs .modal-tab'));
  settingsTabs.forEach((tab) => {
    tab.addEventListener('click', () => switchSettingsTab(tab.dataset.stab, false));
  });
  settingsTabList?.addEventListener('keydown', (e) => {
    if (!['ArrowLeft', 'ArrowRight', 'Home', 'End'].includes(e.key)) return;
    const curIdx = settingsTabs.indexOf(document.activeElement);
    if (curIdx < 0) return;
    e.preventDefault();
    let nextIdx = curIdx;
    if (e.key === 'ArrowRight') nextIdx = (curIdx + 1) % settingsTabs.length;
    else if (e.key === 'ArrowLeft') nextIdx = (curIdx - 1 + settingsTabs.length) % settingsTabs.length;
    else if (e.key === 'Home') nextIdx = 0;
    else if (e.key === 'End') nextIdx = settingsTabs.length - 1;
    switchSettingsTab(settingsTabs[nextIdx].dataset.stab, true);
  });

  const activeDraftProfile = () => (state.settingsDraft ? getActiveProfile(state.settingsDraft) : null);

  document.getElementById('setProfileSelect').addEventListener('change', (e) => {
    if (!state.settingsDraft) return;
    state.settingsDraft.active_profile_id = e.target.value;
    syncActiveProfileBranding(state.settingsDraft);
    applyBrandingAndTheme();
    syncSettingsDialogValues();
  });

  document.getElementById('btnNewProfile').addEventListener('click', () => {
    sendIpc('create_profile', {});
  });

  document.getElementById('btnDeleteProfile').addEventListener('click', () => {
    const prof = activeDraftProfile();
    if (!prof || getProfilesList(state.settingsDraft).length <= 1) return;
    openConfirm(
      t('confirm_del_tpl_title', 'Sjabloon verwijderen?'),
      `Weet je zeker dat je het sjabloon '${prof.name}' en de gekoppelde bestanden wilt verwijderen?`,
      t('delete', 'Verwijderen'),
      () => sendIpc('delete_profile', { id: prof.id })
    );
  });

  document.querySelectorAll('[data-import-brand]').forEach((btn) => {
    btn.addEventListener('click', () => {
      const prof = activeDraftProfile();
      sendIpc('import_brand', {
        target: btn.dataset.importBrand || 'all',
        profile_id: prof?.id,
      });
    });
  });
  document.querySelectorAll('[data-clear-brand]').forEach((btn) => {
    btn.addEventListener('click', () => {
      const prof = activeDraftProfile();
      sendIpc('clear_brand', {
        target: btn.dataset.clearBrand || 'all',
        profile_id: prof?.id,
      });
    });
  });
  document.getElementById('btnSettingsClearBrand').addEventListener('click', () => {
    const prof = activeDraftProfile();
    sendIpc('clear_brand', { target: 'all', profile_id: prof?.id });
  });

  document.getElementById('setProfileName').addEventListener('input', (e) => {
    const prof = activeDraftProfile();
    if (!prof) return;
    prof.name = e.target.value;
    const opt = document.querySelector(`#setProfileSelect option[value="${CSS.escape(prof.id)}"]`);
    if (opt) opt.textContent = e.target.value.trim() || 'Sjabloon';
  });

  document.getElementById('setCompany').addEventListener('input', (e) => {
    const prof = activeDraftProfile();
    if (!prof || !state.settingsDraft) return;
    prof.branding.company_name = e.target.value;
    syncActiveProfileBranding(state.settingsDraft);
  });

  document.querySelectorAll('#accentSwatches .swatch').forEach((sw) => {
    sw.addEventListener('click', () => {
      const prof = activeDraftProfile();
      if (!prof || !state.settingsDraft) return;
      prof.branding.accent_color = hexToRgb(sw.dataset.color);
      syncActiveProfileBranding(state.settingsDraft);
      applyBrandingAndTheme();
      syncSettingsDialogValues();
    });
  });
  document.getElementById('setAccentCustom').addEventListener('input', (e) => {
    const prof = activeDraftProfile();
    if (!prof || !state.settingsDraft) return;
    const hex = e.target.value;
    prof.branding.accent_color = hexToRgb(hex);
    syncActiveProfileBranding(state.settingsDraft);
    applyBrandingAndTheme();
    let matchedPreset = false;
    document.querySelectorAll('#accentSwatches .swatch').forEach((sw) => {
      const hit = sw.dataset.color.toLowerCase() === hex.toLowerCase();
      sw.classList.toggle('active', hit);
      if (hit) matchedPreset = true;
    });
    const customWrap = document.getElementById('accentCustomWrap');
    const customDot = document.getElementById('accentCustomDot');
    if (customWrap && customDot) {
      customWrap.classList.toggle('active', !matchedPreset);
      customDot.style.background = matchedPreset ? '' : hex;
    }
  });

  document.getElementById('setShowNumbers').addEventListener('change', (e) => {
    const prof = activeDraftProfile();
    if (!prof || !state.settingsDraft) return;
    prof.branding.show_step_numbers = e.target.checked;
    syncActiveProfileBranding(state.settingsDraft);
  });

  document.getElementById('setLanguage')?.addEventListener('change', (e) => {
    if (!state.settingsDraft) return;
    state.settingsDraft.language = e.target.value || 'auto';
    applyBrandingAndTheme();
    renderAll();
  });

  document.getElementById('setDefCrop').addEventListener('change', (e) => {
    if (state.settingsDraft) state.settingsDraft.default_crop_mode = e.target.value;
  });

  document.getElementById('setCaptureTyping')?.addEventListener('change', (e) => {
    if (state.settingsDraft) state.settingsDraft.capture_typing = e.target.checked;
    const sc = document.getElementById('setCaptureShortcuts');
    if (sc) sc.disabled = !e.target.checked;
  });

  document.getElementById('setCaptureShortcuts').addEventListener('change', (e) => {
    if (state.settingsDraft) state.settingsDraft.capture_shortcuts = e.target.checked;
  });

  document.getElementById('btnRelaunchAdmin')?.addEventListener('click', () => {
    flushAllPendingSaves();
    closeDialogAnimated(document.getElementById('settingsDialog'), 'cancel');
    sendIpc('relaunch_as_admin');
  });

  document.getElementById('setAutoCheckUpdates').addEventListener('change', (e) => {
    if (state.settingsDraft) state.settingsDraft.auto_check_updates = e.target.checked;
  });

  document.getElementById('btnCheckUpdates').addEventListener('click', () => {
    sendIpc('check_updates');
  });

  document.getElementById('btnInstallUpdate').addEventListener('click', () => {
    flushAllPendingSaves();
    closeDialogAnimated(document.getElementById('settingsDialog'), 'cancel');
    sendIpc('install_update');
  });

  document.getElementById('btnOpenReleasesPage').addEventListener('click', () => {
    const url = state.latestUpdate?.release_url || 'https://github.com/chendo24/Guideslide/releases';
    sendIpc('open_url', { url });
  });

  document.getElementById('btnExportSettings')?.addEventListener('click', () => {
    const s = collectSettingsDraftFromDom();
    if (!s) return;
    sendIpc('export_settings_bundle', s);
  });

  document.getElementById('btnImportSettings')?.addEventListener('click', () => {
    sendIpc('import_settings_bundle');
  });

  document.getElementById('btnCancelSettings').addEventListener('click', () => {
    closeDialogAnimated(document.getElementById('settingsDialog'), 'cancel');
  });

  document.getElementById('btnSaveSettings').addEventListener('click', () => {
    flushAllPendingSaves();
    const s = collectSettingsDraftFromDom();
    if (!s) return;
    state.settings = cloneJson(s);
    state.settingsDraft = null;
    applyBrandingAndTheme();
    sendIpc('update_settings', state.settings);
    closeDialogAnimated(document.getElementById('settingsDialog'), 'save');
    showToast(
      'success',
      t('settings_saved_title', 'Instellingen opgeslagen'),
      t('settings_saved_msg', 'Je voorkeuren zijn direct toegepast.')
    );
  });

  // Global Clipboard Image Paste (Ctrl+V from Windows Snipping Tool / PrintScreen)
  document.addEventListener('paste', (e) => {
    if (state.recording || document.querySelector('dialog[open]')) return;
    if (state.view !== 'editor' || state.editingOverview) return;
    const items = Array.from(e.clipboardData?.items || []);
    const imgItem = items.find((it) => it.kind === 'file' && it.type.startsWith('image/'));
    if (!imgItem) return;
    const file = imgItem.getAsFile();
    if (!file) return;
    e.preventDefault();
    const sel = getSelectedStep();
    const reader = new FileReader();
    reader.onload = () => {
      if (typeof reader.result === 'string') {
        flushAllPendingSaves();
        sendIpc('paste_step_image', {
          id: sel ? sel.step.id : null,
          image_base64: reader.result,
        });
      }
    };
    reader.readAsDataURL(file);
  });

  // Global Keyboard Shortcuts (respects native text undo inside inputs/textareas!)
  document.addEventListener('keydown', (e) => {
    if (state.recording) return;
    if (document.querySelector('dialog[open]')) return;

    const mod = e.ctrlKey || e.metaKey;
    const key = e.key.toLowerCase();
    const activeEl = document.activeElement;
    const inEditableField = Boolean(
      activeEl &&
        (activeEl.tagName === 'TEXTAREA' ||
          (activeEl.tagName === 'INPUT' &&
            !['checkbox', 'radio', 'range', 'button', 'color'].includes(activeEl.type)) ||
          activeEl.isContentEditable)
    );

    if (mod && key === 's') {
      e.preventDefault();
      flushAllPendingSaves();
      setSaveChipState(false);
      sendIpc('save_now');
    } else if (mod && key === 'z' && !e.shiftKey) {
      if (!inEditableField && state.view === 'editor' && (state.canUndo || pendingStepSaves.size > 0 || pendingMetaDirty)) {
        e.preventDefault();
        performUndo();
      }
    } else if ((mod && key === 'y') || (mod && e.shiftKey && key === 'z')) {
      if (!inEditableField && state.view === 'editor' && state.canRedo) {
        e.preventDefault();
        performRedo();
      }
    } else if (mod && e.key === '\\') {
      e.preventDefault();
      toggleRail();
    } else if (e.key === 'Escape' && state.stepReorderDrag) {
      stopStepReorder(false);
    } else if (e.key === 'Escape' && state.railOverlayOpen) {
      closeRailOverlayIfNarrow();
    } else if (state.view === 'editor' && e.altKey && e.key === 'ArrowLeft') {
      e.preventDefault();
      stepBy(-1);
    } else if (state.view === 'editor' && e.altKey && e.key === 'ArrowRight') {
      e.preventDefault();
      stepBy(1);
    }
  });
}

function stepBy(delta) {
  const steps = state.project?.steps || [];
  if (!steps.length) return;

  if (state.editorMode === 'document') {
    const sel = getSelectedStep();
    const nextIdx = Math.min(steps.length - 1, Math.max(0, (sel ? sel.idx : 0) + delta));
    state.selectedStepId = steps[nextIdx].id;
    syncActiveStepIdToBackend();
    syncOutlineSelection();
    const card = document.getElementById(`doc-step-${steps[nextIdx].id}`);
    if (card) card.scrollIntoView({ behavior: 'smooth', block: 'start' });
    return;
  }

  if (state.editingOverview) {
    if (delta < 0) return;
    flushAllPendingSaves();
    state.selectedStepId = steps[0].id;
    state.editingOverview = false;
    state.editorMode = 'step';
    renderViewVisibility();
    renderEditor();
    return;
  }

  const sel = getSelectedStep();
  const nextIdx = Math.min(steps.length - 1, Math.max(0, (sel ? sel.idx : 0) + delta));
  if (sel && nextIdx === sel.idx) return;

  flushAllPendingSaves();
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
  // Safety net: never leave the boot overlay stuck even if an image fails on startup
  setTimeout(dismissBootOverlay, 1600);
  sendIpc('init');
});
