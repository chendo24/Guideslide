/* ============================================================================
   GUIDESLIDE — Living Document Frontend Controller
   Zero duplicate settings, draft-safe Instellingen, pointer-captured media
   canvas, aspect-accurate crops, multi-step save queue. 100% local.
   ============================================================================ */

const state = {
  project: null,
  projectId: null,
  projectDirName: '',
  settings: null,
  settingsDraft: null,
  library: [],
  recording: false,
  paused: false,
  aiInstalled: false,
  aiInstalledPresets: [],
  canUndo: false,
  canRedo: false,
  forceSyncInputs: false,
  appVersion: '0.8.0',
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
  editingOverview: false,
  railCollapsed: false,
  railOverlayOpen: false,

  tool: 'move',          // 'move' | 'box' | 'blur'
  imgRev: 1,
  draggingStepId: null,
  blurDrag: null,
  boxDrag: null,
  panDrag: null,
  arrowDrag: null,
  pendingConfirm: null,
  lastRecordedLabel: '',
  outlineSignature: '',
  stageLoadToken: 0,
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

const preloadedShots = new Map();

function setPreloadedShot(url, loader) {
  if (!url) return;
  if (!preloadedShots.has(url) && preloadedShots.size >= 40) {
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
  // Deprioritize hidden adjacent slides so they never compete with the active hero image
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
  const icon = document.getElementById('recStopIcon');
  const spin = document.getElementById('recStopSpinner');
  const lbl = document.getElementById('recStopLabel');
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
      dragSvg.innerHTML = '';
    }
    if (fieldBox) fieldBox.hidden = true;
  }
}

function wireProgressiveImg(imgEl, wrapperEl) {
  if (!imgEl || !wrapperEl) return;
  if (imgEl.complete && imgEl.naturalWidth > 0) {
    wrapperEl.classList.remove('is-loading');
    return;
  }
  wrapperEl.classList.add('is-loading');
  const done = () => wrapperEl.classList.remove('is-loading');
  imgEl.addEventListener('load', done, { once: true });
  imgEl.addEventListener('error', done, { once: true });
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
  DragDrop: 'Slepen',
  TypeText: 'Typen',
  Shortcut: 'Sneltoets',
  ManualNote: 'Notitie',
};

const TONE_PRESETS = ['Vriendelijk (je/jij)', 'Zakelijk (u)', 'Kort & bondig'];

function normalizeToneValue(raw) {
  const low = (raw || '').toLowerCase();
  if (low.includes('zakelijk') || low.includes('(u)')) return 'Zakelijk (u)';
  if (low.includes('kort') || low.includes('bondig')) return 'Kort & bondig';
  return 'Vriendelijk (je/jij)';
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
  const outsideDialog = (e, dlg) => {
    const r = dlg.getBoundingClientRect();
    return e.clientX < r.left || e.clientX > r.right || e.clientY < r.top || e.clientY > r.bottom;
  };

  document.querySelectorAll('dialog').forEach((dlg) => {
    dlg.addEventListener('cancel', (ev) => {
      ev.preventDefault();
      closeDialogAnimated(dlg);
    });
    dlg.addEventListener('close', () => {
      dlg.returnValue = '';
      if (dlg.id === 'settingsDialog' && state.settingsDraft) {
        // Revert any live accent or language preview if the user cancelled/dismissed without saving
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
          closeDialogAnimated(dlg);
        }
        pressedOutside = false;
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

/* --- Rust -> JS Event Receiver --- */
window.__gs_receive = function (msg) {
  const { type, data } = msg;
  switch (type) {
    case 'drag_hover': {
      const ov = document.getElementById('dropOverlay');
      if (ov) ov.hidden = !data?.active || state.recording;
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
      state.aiInstalled = Boolean(data.ai_installed);
      state.aiInstalledPresets = data.ai_installed_presets || [];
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

      if (switchedProject) {
        cancelAllPendingSaves();
        state.forceSyncInputs = true;
        state.editingOverview = false;
        state.selectedStepId = null;
        state.lastSelectedStepIdx = 0;
        state.outlineSignature = '';
        preloadedShots.clear();
      } else if (backendForceSync) {
        cancelAllPendingSaves();
        state.forceSyncInputs = true;
      } else {
        // Re-apply in-flight unsaved edits so background state pushes (update check, AI install) never revert typing!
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
          recLastEl.textContent = t('rec_hint', "Klik op het scherm om dia's vast te leggen");
        }
      } else if (prevRecording && !state.recording) {
        setStopButtonBusy(false);
        state.elevatedWindowApp = null;
      } else if (!state.recording && state.stoppingRecording) {
        setStopButtonBusy(false);
      }

      // If Settings modal is currently open, preserve user's unsaved draft fields while
      // updating brand files & installed AI state that changed on disk!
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
        ? `${baseSummary} '${appName}' draait met beheerdersrechten, waardoor Windows klikken daarop blokkeert. Gebruik de cameraknop (📷) in de opnamebalk of open GuideSlide via Start → rechtermuisknop → 'Als administrator uitvoeren'.`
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
    case 'ai_install_done':
      hideProgress();
      showToast('success', 'Schrijfhulp klaar!', data.message);
      break;
    case 'toast':
      if (data.clear_progress) hideProgress();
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
              label: 'Nu bijwerken',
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
      if (data.clear_progress !== false) hideProgress();
      showToast('error', 'Melding', data.message || 'Er ging iets mis.');
      break;
    case 'require_recording_consent':
      openRecordingConsentDialog(Boolean(data.new_guide));
      break;
    case 'settings_bundle_done':
      handleSettingsBundleDone(data);
      break;
  }
};

function openRecordingConsentDialog(newGuide) {
  const dlg = document.getElementById('consentDialog');
  if (!dlg) return;
  dlg.dataset.newGuide = newGuide ? '1' : '0';
  const cbScreen = document.getElementById('consentScreenClicks');
  const cbTyping = document.getElementById('consentTyping');
  const btnAllow = document.getElementById('btnConsentAllow');
  if (cbScreen) cbScreen.checked = false;
  if (cbTyping) cbTyping.checked = state.settings?.capture_typing !== false;
  if (btnAllow) btnAllow.disabled = true;
  openDialogSafe(dlg);
}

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
    // Refresh disk-backed template/logo files while preserving unsaved draft edits (name/company/accent/numbers)!
    merged.branding.logo_path = fp.branding.logo_path;
    merged.branding.logo_source_name = fp.branding.logo_source_name;
    merged.branding.docx_template_path = fp.branding.docx_template_path;
    merged.branding.docx_source_name = fp.branding.docx_source_name;
    merged.branding.pptx_template_path = fp.branding.pptx_template_path;
    merged.branding.pptx_source_name = fp.branding.pptx_source_name;
    merged.branding.template_source_name = fp.branding.template_source_name;
    merged.branding.font_name = fp.branding.font_name;
    // Only pull accent_color from disk if disk actually changed (e.g. brand file import extracted a new color)
    const diskColorChanged =
      !prevDisk ||
      JSON.stringify(prevDisk.branding?.accent_color) !== JSON.stringify(fp.branding?.accent_color);
    if (diskColorChanged) {
      merged.branding.accent_color = [...(fp.branding.accent_color || [43, 89, 240])];
    }
    return merged;
  });

  // Keep user's selected draft profile unless a brand-new profile was just created or the draft one was deleted!
  if (hadNewProfileAdded || !draft.profiles.some((p) => p.id === prevDraftActiveId)) {
    draft.active_profile_id = fresh.active_profile_id;
  }
  syncActiveProfileBranding(draft);
  const diskAiPresetChanged =
    prevDisk && fresh.ai?.builtin_preset && prevDisk.ai?.builtin_preset !== fresh.ai.builtin_preset;
  if (diskAiPresetChanged && state.aiInstalledPresets.includes(fresh.ai.builtin_preset)) {
    draft.ai.builtin_preset = fresh.ai.builtin_preset;
  }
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

function applyBrandingAndTheme() {
  const activeSettings = state.settingsDraft || state.settings;
  if (!activeSettings) return;
  const root = document.documentElement;
  const dark = Boolean(state.settings?.dark_mode);
  root.dataset.theme = dark ? 'dark' : 'light';

  const activeProf = getActiveProfile(activeSettings);
  const [r, g, b] = activeProf?.branding?.accent_color || activeSettings.branding?.accent_color || [43, 89, 240];
  root.style.setProperty('--accent-r', r);
  root.style.setProperty('--accent-g', g);
  root.style.setProperty('--accent-b', b);

  // Dark-mode readable accent foreground (prevents ink-black #1c1917 or deep blue from becoming invisible on #252321!)
  if (dark) {
    const lum = (0.2126 * r + 0.7152 * g + 0.0722 * b) / 255;
    if (lum < 0.36) {
      const lift = lum < 0.12 ? 0.72 : 0.42;
      const lr = Math.round(r + (255 - r) * lift);
      const lg = Math.round(g + (255 - g) * lift);
      const lb = Math.round(b + (255 - b) * lift);
      root.style.setProperty('--accent-ui-r', lr);
      root.style.setProperty('--accent-ui-g', lg);
      root.style.setProperty('--accent-ui-b', lb);
    } else {
      root.style.setProperty('--accent-ui-r', r);
      root.style.setProperty('--accent-ui-g', g);
      root.style.setProperty('--accent-ui-b', b);
    }
  } else {
    root.style.setProperty('--accent-ui-r', r);
    root.style.setProperty('--accent-ui-g', g);
    root.style.setProperty('--accent-ui-b', b);
  }

  document.getElementById('btnThemeLight').classList.toggle('active', !dark);
  document.getElementById('btnThemeDark').classList.toggle('active', dark);

  if (window.GS_I18N) {
    window.GS_I18N.applyDomTranslations(resolveActiveLangForUi(), state.detectedSystemLanguage);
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
  setValSafe('popAiContext', state.project?.ai_context || '');
  document.getElementById('libCountChip').textContent = state.library.length;

  syncAiMenuState();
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
    syncTranslateDialogAiState();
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
  if (railLbl && avail) railLbl.textContent = `Update v${ver} ${t('update_avail_short', 'Update beschikbaar').split(' ').slice(-1)[0] || ''}`.trim();
  if (toggleDot) toggleDot.hidden = !avail;
  if (tabDot) tabDot.hidden = !avail;
}

function syncAiMenuState() {
  const preset = state.settings?.ai?.builtin_preset || 'Qwen15B';
  const aiReady = state.aiInstalledPresets.includes(preset);
  document.getElementById('aiStatusDot').classList.toggle('ready', aiReady);

  const popStatus = document.getElementById('popAiStatus');
  popStatus.classList.toggle('ready', aiReady);
  popStatus.textContent = aiReady
    ? t('ai_ready', 'Klaar op deze pc')
    : t('ai_not_downloaded', 'Nog niet gedownload');

  const singleBtn = document.getElementById('btnPopAiSingle');
  if (singleBtn) {
    const canRewriteSingle =
      aiReady && state.view === 'editor' && !state.editingOverview && Boolean(getSelectedStep());
    singleBtn.hidden = !canRewriteSingle;
  }

  const primaryTitle = document.getElementById('popAiPrimaryTitle');
  const primaryBadge = document.getElementById('popAiPrimaryBadge');
  const primarySub = document.getElementById('popAiPrimarySub');
  const sizeLabel = preset === 'Qwen3B' ? '~2,0 GB' : preset === 'Qwen15B' ? '~1,1 GB' : '~400 MB';

  if (aiReady) {
    primaryTitle.textContent = t('ai_all_title', 'Alles herschrijven met AI');
    if (primaryBadge) primaryBadge.textContent = t('ai_all_badge', 'Lokaal taalmodel');
    primarySub.textContent = t(
      'ai_all_desc',
      'Herschrijft elke titel, uitleg en inleiding in jouw schrijfstijl (inclusief foto-controle).'
    );
  } else {
    primaryTitle.textContent = t('ai_download_title', 'AI-schrijfhulp downloaden');
    if (primaryBadge) primaryBadge.textContent = sizeLabel;
    primarySub.textContent = t(
      'ai_download_desc',
      'Herschrijft elke titel, uitleg en inleiding vlot in jouw schrijfstijl (100% lokaal).'
    );
  }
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
    hdrBtn.title = `${t('guide_lang_tooltip', 'Taal van deze handleiding wijzigen of vertalen')} (${meta.native})`;
  }
  if (covLbl) covLbl.textContent = meta.native;
}

function syncTranslateDialogCta() {
  const btn = document.getElementById('btnTranslateApply');
  if (!btn) return;
  const mode = document.querySelector('input[name="translateMode"]:checked')?.value || 'quick';
  const copy = Boolean(document.getElementById('translateCreateCopy')?.checked);
  let base =
    mode === 'ai'
      ? t('translate_apply_ai', 'Vertalen met AI')
      : mode === 'meta'
        ? t('translate_apply_meta', 'Taal instellen')
        : t('translate_apply_quick', 'Snel omzetten');
  if (copy) {
    base += t('translate_apply_copy_suffix', ' (kopie)');
  }
  btn.textContent = base;
}

function syncTranslateDialogAiState() {
  const preset = state.settings?.ai?.builtin_preset || 'Qwen15B';
  const aiReady = state.aiInstalledPresets.includes(preset);
  const aiRadio = document.getElementById('translateModeAi');
  const aiCard = document.getElementById('translateModeAiCard');
  const aiNotice = document.getElementById('translateAiNotice');
  const aiBadge = document.getElementById('translateAiBadge');
  if (aiRadio) aiRadio.disabled = !aiReady;
  if (aiCard) aiCard.classList.toggle('is-disabled', !aiReady);
  if (aiNotice) aiNotice.hidden = aiReady;
  if (aiBadge) {
    aiBadge.classList.toggle('ready', aiReady);
    aiBadge.textContent = aiReady
      ? t('translate_mode_ai_badge', 'Aanbevolen · 100% lokaal')
      : t('translate_mode_ai_badge_missing', 'AI niet gedownload');
  }
  return aiReady;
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
  if (curEl) curEl.textContent = `${currentMeta.native} (${currentMeta.code.toUpperCase()})`;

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

  const aiReady = syncTranslateDialogAiState();
  const aiRadio = document.getElementById('translateModeAi');
  const quickRadio = document.getElementById('translateModeQuick');
  if (aiReady && aiRadio) {
    aiRadio.checked = true;
  } else if (quickRadio) {
    quickRadio.checked = true;
  }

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
    : t('rec_label', 'Opname');
  document.getElementById('iconPause').toggleAttribute('hidden', Boolean(state.paused));
  document.getElementById('iconResume').toggleAttribute('hidden', !state.paused);
  const recLastEl = document.getElementById('recLast');
  const shotBtn = document.getElementById('btnRecShot');
  const showElevatedHint = Boolean(state.elevatedWindowApp && !state.paused);
  if (recLastEl) {
    recLastEl.classList.toggle('is-elevated', showElevatedHint);
    if (showElevatedHint) {
      const msg = `${state.elevatedWindowApp}: ${t('rec_elevated_pill', 'Beheervenster actief — klik op de camera voor een dia')}`;
      recLastEl.textContent = msg;
      recLastEl.title = msg;
    } else {
      const normalText = state.lastRecordedLabel || t('rec_hint', "Klik op het scherm om dia's vast te leggen");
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
   BIBLIOTHEEK GALLERY
   ============================================================================ */
function renderLibrary() {
  if (state.view !== 'library') return;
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
    grid.innerHTML = `<div class="muted-text" style="grid-column:1/-1;padding:36px 16px;text-align:center">${escapeHtml(t('no_manuals_found', 'Geen handleidingen gevonden. Klik links op Nieuwe opname om te beginnen.'))}</div>`;
    return;
  }

  for (const item of list) {
    const card = document.createElement('article');
    card.className = 'guide-card';
    card.tabIndex = 0;

    const coverVer = encodeURIComponent(item.updated_at || item.updated_label || '1');
    const coverHtml = item.has_cover
      ? `<img src="/api/cover/${encodeURIComponent(item.dir_name)}?u=${coverVer}" alt="" loading="lazy" decoding="async">`
      : `<div class="guide-cover-placeholder">
           <svg width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.6"><rect x="3" y="3" width="18" height="18" rx="3"/><circle cx="12" cy="12" r="3"/></svg>
           <span>${escapeHtml(t('empty_page', 'Lege pagina'))}</span>
         </div>`;

    const itemLang = (item.language || '').trim().toLowerCase();
    const langMeta = itemLang && window.GS_I18N?.getLangMeta ? window.GS_I18N.getLangMeta(itemLang) : null;
    const langBadgeHtml = itemLang
      ? `<span class="guide-lang-pill-card" title="${escapeHtml(langMeta ? langMeta.native : itemLang.toUpperCase())}">${escapeHtml(itemLang.toUpperCase())}</span>`
      : '';

    card.innerHTML = `
      <div class="guide-cover${item.has_cover ? ' is-loading' : ''}">
        ${coverHtml}
        <span class="guide-step-pill">${item.step_count} ${escapeHtml(diaWord(item.step_count))}</span>
        ${langBadgeHtml}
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
        <div class="guide-card-meta">${escapeHtml(t('updated_prefix', 'Bijgewerkt'))} · ${escapeHtml(item.updated_label)}</div>
      </div>
    `;

    card.querySelector('.guide-card-title').textContent = item.title;
    if (item.has_cover) {
      wireProgressiveImg(card.querySelector('.guide-cover img'), card.querySelector('.guide-cover'));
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

    grid.appendChild(card);
  }
}

/* ============================================================================
   EDITOR RENDERING (Left Outline + Focused Paper Sheet / Scrolling Document)
   ============================================================================ */
function syncOutlineClickDot(step) {
  if (!step) return;
  const thumb = document.querySelector(`.outline-step[data-id="${CSS.escape(step.id)}"] .outline-thumb`);
  if (!thumb) return;
  let dot = thumb.querySelector('.outline-thumb-dot');
  if (step.show_click_indicator && step.click_pos) {
    if (!dot) {
      dot = document.createElement('span');
      dot.className = 'outline-thumb-dot';
      thumb.appendChild(dot);
    }
    dot.style.left = `${step.click_pos[0] * 100}%`;
    dot.style.top = `${step.click_pos[1] * 100}%`;
  } else if (dot) {
    dot.remove();
  }
}

function renderEditor() {
  if (!state.project) return;
  const steps = state.project.steps || [];

  document.getElementById('sidebarGuideTitle').textContent = state.project.title || t('untitled_manual', 'Naamloze handleiding');
  document.getElementById('sidebarGuideMeta').textContent = `${t('cover_page', 'Voorblad')} · ${steps.length} ${diaWord(steps.length)}`;
  document.getElementById('btnSelectOverview').classList.toggle(
    'active',
    state.view === 'editor' && state.editorMode === 'step' && state.editingOverview
  );
  const contBtn = document.getElementById('btnContinueRecord');
  if (contBtn) contBtn.hidden = steps.length === 0;

  syncActiveStepIdToBackend();
  syncAiMenuState();

  const emptyEl = document.getElementById('emptyStage');
  const focusEl = document.getElementById('focusStage');
  const docEl = document.getElementById('documentStage');

  // Render the active hero stage BEFORE sidebar thumbnails so the hero LCP image
  // always enters WebView2's async protocol pool at high priority first!
  if (steps.length === 0 && !state.editingOverview) {
    emptyEl.hidden = false;
    focusEl.hidden = true;
    docEl.hidden = true;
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

function renderOutlineList(steps) {
  const listEl = document.getElementById('stepList');

  if (steps.length === 0) {
    state.outlineSignature = '';
    listEl.innerHTML = `<div class="muted-text" style="padding:18px 8px;text-align:center;font-size:12px">${escapeHtml(t('no_slides_yet', "Nog geen dia's."))}</div>`;
    return;
  }

  const activeLang = resolveActiveLangForUi();
  const sig = `${activeLang}\n` + steps
    .map((s) => `${s.id}|${s.title}|${s.kind}|${s.flagged_misclick ? 1 : 0}|${s.check_note ? 1 : 0}|${stepShotKey(s)}|${s.show_click_indicator ? 1 : 0}|${s.click_pos ? `${s.click_pos[0].toFixed(2)},${s.click_pos[1].toFixed(2)}` : ''}`)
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
    item.tabIndex = 0;
    item.setAttribute('role', 'button');
    item.dataset.id = step.id;

    const hasShot = Boolean(step.screenshot_file);
    const thumbInner = hasShot
      ? `<img src="${escapeHtml(stepShotUrl(step, true))}" alt="" loading="lazy" decoding="async">` +
        (step.show_click_indicator && step.click_pos
          ? `<span class="outline-thumb-dot" style="left:${step.click_pos[0] * 100}%;top:${step.click_pos[1] * 100}%"></span>`
          : '')
      : `<svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" style="color:var(--ink-muted)"><path d="M14 2H6a2 2 0 0 0-2 2v16a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2V8z"/><polyline points="14 2 14 8 20 8"/></svg>`;

    const metaParts = [kindLabel(step.kind)];
    if (step.blur_rects?.length) metaParts.push(`${step.blur_rects.length} ${t('outline_blurred_suffix', 'vervaagd')}`);

    item.innerHTML = `
      <div class="outline-thumb${hasShot ? ' is-loading' : ''}">
        ${thumbInner}
        <span class="outline-num">${idx + 1}</span>
      </div>
      <div class="outline-info">
        <div class="outline-title"></div>
        <div class="outline-meta">
          <span>${escapeHtml(metaParts.join(' · '))}</span>
          ${step.flagged_misclick || (step.check_note && step.check_note.trim()) ? `<span class="outline-dot-warn">· ${escapeHtml(t('outline_check_label', 'Controleer'))}</span>` : ''}
        </div>
      </div>
    `;

    item.querySelector('.outline-title').textContent = step.title || `${t('dia_badge', 'Dia')} ${idx + 1}`;
    if (hasShot) {
      wireProgressiveImg(item.querySelector('.outline-thumb img'), item.querySelector('.outline-thumb'));
    }

    const selectThisStep = () => {
      flushAllPendingSaves();
      state.view = 'editor';
      state.selectedStepId = step.id;
      state.editingOverview = false;
      closeRailOverlayIfNarrow();
      renderViewVisibility();
      if (state.editorMode === 'document') {
        syncActiveStepIdToBackend();
        syncAiMenuState();
        syncOutlineSelection();
        const target = document.getElementById(`doc-step-${step.id}`);
        if (target) target.scrollIntoView({ behavior: 'smooth', block: 'start' });
      } else {
        renderEditor();
      }
    };
    item.addEventListener('click', selectThisStep);
    item.addEventListener('keydown', (e) => {
      if (e.key === 'Enter' || e.key === ' ') {
        e.preventDefault();
        selectThisStep();
      }
    });

    item.addEventListener('dragstart', (e) => {
      state.draggingStepId = step.id;
      item.classList.add('dragging');
      e.dataTransfer.effectAllowed = 'move';
    });
    item.addEventListener('dragend', () => {
      state.draggingStepId = null;
      listEl
        .querySelectorAll('.outline-step')
        .forEach((c) => c.classList.remove('dragging', 'drag-over-before', 'drag-over-after'));
    });
    item.addEventListener('dragover', (e) => {
      e.preventDefault();
      if (state.draggingStepId && state.draggingStepId !== step.id) {
        const fromIdx = steps.findIndex((s) => s.id === state.draggingStepId);
        const dropAfter = fromIdx >= 0 && fromIdx < idx;
        item.classList.toggle('drag-over-after', dropAfter);
        item.classList.toggle('drag-over-before', !dropAfter);
      }
    });
    item.addEventListener('dragleave', (e) => {
      if (item.contains(e.relatedTarget)) return;
      item.classList.remove('drag-over-before', 'drag-over-after');
    });
    item.addEventListener('drop', (e) => {
      e.preventDefault();
      item.classList.remove('drag-over-before', 'drag-over-after');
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
  flushAllPendingSaves();
  const ids = steps.map((s) => s.id);
  const [moved] = ids.splice(fromIdx, 1);
  ids.splice(toIdx, 0, moved);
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
      let cx = 0.5, cy = 0.5;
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

      if (step.kind === 'TypeText' && step.ui_info?.element_rect && !state.panDrag) {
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
      logoImg.src = `/api/brand/logo?v=${state.imgRev}`;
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
  const appName = step.ui_info?.app_name || '';
  const appCrumb = document.getElementById('sheetAppCrumb');
  if (appName) {
    const lowApp = appName.toLowerCase();
    if (lowApp === 'taakbalk') {
      appCrumb.textContent = 'op de Taakbalk';
    } else if (lowApp === 'bureaublad') {
      appCrumb.textContent = 'op het Bureaublad';
    } else if (lowApp === 'taskbar' || lowApp === 'desktop') {
      appCrumb.textContent = `on ${appName}`;
    } else {
      appCrumb.textContent = `in ${appName}`;
    }
  } else {
    appCrumb.textContent = '';
  }
  appCrumb.hidden = !appName;

  document.getElementById('btnStepUp').disabled = idx === 0;
  document.getElementById('btnStepDown').disabled = idx === steps.length - 1;
  const checkNote = (step.check_note || '').trim();
  const showAlert = Boolean(step.flagged_misclick || checkNote);
  document.getElementById('misclickAlert').hidden = !showAlert;
  if (showAlert) {
    document.getElementById('misclickTitle').textContent = step.flagged_misclick
      ? `${t('photo_check', 'Foto-controle')} · Aandachtspunt`
      : `${t('photo_check', 'Foto-controle')} · Tip`;
    document.getElementById('misclickMsg').textContent =
      checkNote || 'Dit lijkt op een dubbele klik op dezelfde plek.';
  }

  // Inline Editorial Title, Description & Tip Callout (always sync when switching to another slide!)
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

  // Hero Media Block (with clean '+ Foto toevoegen of plakken' slot on text-only Notitie dia's!)
  const mediaBlock = document.getElementById('heroMediaBlock');
  const emptyShotCard = document.getElementById('emptyShotCard');
  if (!step.screenshot_file) {
    ++state.stageLoadToken;
    setStageLoading(false, null);
    mediaBlock.hidden = true;
    if (emptyShotCard) emptyShotCard.hidden = false;
    dismissBootOverlay();
    refreshFallbackTextareas(stSheet);
    return;
  }
  if (emptyShotCard) emptyShotCard.hidden = true;
  mediaBlock.hidden = false;

  // Sync Docked Media Strip
  document.getElementById('toolMoveClick').classList.toggle('active', state.tool === 'move');
  document.getElementById('toolDrawBox')?.classList.toggle('active', state.tool === 'box');
  document.getElementById('toolDrawBlur').classList.toggle('active', state.tool === 'blur');
  syncClickDotToggle(step);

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

  const hasCustomBox = step.kind !== 'TypeText' && shouldShowFieldHighlight(step) && Boolean(effectiveFieldRect(step));
  const clearBoxBtn = document.getElementById('btnClearBox');
  if (clearBoxBtn) clearBoxBtn.hidden = !hasCustomBox;

  const moveLbl = document.getElementById('toolMoveClickLabel');
  if (moveLbl) {
    moveLbl.textContent = step.show_click_indicator
      ? t('tool_clickpoint', 'Klikpunt')
      : t('tool_focus', 'Focus');
  }

  const canPanZoom = state.tool === 'move' && !step.show_click_indicator && step.crop_mode === 'SmartZoom' && (step.zoom_level || 1.55) > 1.05;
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
  const token = ++state.stageLoadToken;

  if (img.dataset.srcKey === nextSrc) {
    setStageLoading(false, step);
    applyStageOverlays(step, idx + 1);
    dismissBootOverlay();
  } else if (preloadedShots.has(nextSrc)) {
    setStageLoading(false, step);
    img.dataset.srcKey = nextSrc;
    img.src = nextSrc;
    applyStageOverlays(step, idx + 1);
    dismissBootOverlay();
  } else {
    // Show smooth shimmer + accessible loading spinner immediately while the hero image decodes
    setStageLoading(true, step);
    const loader = new Image();
    loader.decoding = 'async';
    loader.fetchPriority = 'high';
    loader.src = nextSrc;
    const commit = () => {
      setPreloadedShot(nextSrc, loader);
      if (token !== state.stageLoadToken) return;
      img.dataset.srcKey = nextSrc;
      img.src = nextSrc;
      setStageLoading(false, step);
      applyStageOverlays(step, idx + 1);
      dismissBootOverlay();
    };
    if (typeof loader.decode === 'function') {
      loader.decode().then(commit).catch(() => {
        if (token !== state.stageLoadToken) return;
        img.dataset.srcKey = nextSrc;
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
  if (step.show_field_highlight !== null && step.show_field_highlight !== undefined) {
    return Boolean(step.show_field_highlight);
  }
  return step.kind === 'TypeText';
}

function effectiveFieldRect(step) {
  if (!step) return null;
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

function syncClickDotToggle(step) {
  const btn = document.getElementById('btnToggleClickDot');
  const lbl = document.getElementById('btnToggleClickDotLabel');
  if (!btn || !lbl) return;
  if (step.kind === 'TypeText') {
    const on = shouldShowFieldHighlight(step);
    btn.setAttribute('aria-pressed', on ? 'true' : 'false');
    btn.title = 'Kader rond het invoerveld tonen of verbergen';
    lbl.textContent = on ? t('box_on', 'Kader aan') : t('box_off', 'Kader uit');
  } else {
    const on = Boolean(step.show_click_indicator);
    btn.setAttribute('aria-pressed', on ? 'true' : 'false');
    btn.title = 'Klik-cirkel op deze dia tonen of verbergen';
    lbl.textContent = on ? t('circle_on', 'Cirkel aan') : t('circle_off', 'Cirkel uit');
  }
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

function applyStageOverlays(step, stepNum) {
  const crop = computeNormalizedCrop(step);
  const img = document.getElementById('stageImage');
  const mask = document.getElementById('shotCropMask');
  const viewport = document.getElementById('shotViewport');

  const nonUniformCrop = Math.abs(crop.w - crop.h) > 0.005;
  const natW = step.image_width || img.naturalWidth || 1600;
  const natH = step.image_height || img.naturalHeight || 900;

  if (nonUniformCrop && natW > 0 && natH > 0) {
    // True aspect-preserving ActiveWindow preview (zero horizontal/vertical stretching!)
    const cropAspect = (crop.w * natW) / Math.max(1, crop.h * natH);
    const maxW = Math.max(240, (viewport?.clientWidth || 720));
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

  // Rounded input-field / region outline (`Kader / Omringing`)
  const fieldBox = document.getElementById('fieldHighlight');
  const fieldBadge = document.getElementById('fieldHighlightBadge');
  const fieldDel = document.getElementById('btnRemoveFieldHighlight');
  if (fieldBox) {
    const rawRect = shouldShowFieldHighlight(step) ? effectiveFieldRect(step) : null;
    const mappedBox = rawRect ? mapRect(rawRect) : null;
    if (mappedBox) {
      fieldBox.hidden = false;
      const padX = 0.005;
      const padY = 0.008;
      const bx = Math.max(0.005, mappedBox.x - padX);
      const by = Math.max(0.006, mappedBox.y - padY);
      const bw = Math.min(0.99 - bx, mappedBox.w + padX * 2);
      const bh = Math.min(0.988 - by, mappedBox.h + padY * 2);
      fieldBox.style.left = `${bx * 100}%`;
      fieldBox.style.top = `${by * 100}%`;
      fieldBox.style.width = `${bw * 100}%`;
      fieldBox.style.height = `${bh * 100}%`;
      if (fieldBadge) {
        const showBadge = Boolean(state.settings?.branding?.show_step_numbers) && !step.show_click_indicator;
        fieldBadge.hidden = !showBadge;
        fieldBadge.textContent = stepNum;
        fieldBadge.classList.toggle('flip-bottom', by < 0.08);
        fieldBadge.classList.toggle('flip-left', bx + bw > 0.94);
      }
      if (fieldDel) {
        fieldDel.hidden = state.tool !== 'box';
        fieldDel.classList.toggle('flip-inside', by < 0.06 || bx < 0.06);
      }
    } else {
      fieldBox.hidden = true;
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
      // IMPORTANT: Never use `.hidden` on SVGElement (it is an HTMLElement-only IDL property,
      // so `dragSvg.hidden = false` never removes `[hidden]` in Chromium/WebView2!).
      dragSvg.removeAttribute('hidden');
      if (step.drag_to_pos) {
        const [dmx, dmy] = mapPt(step.drag_to_pos[0], step.drag_to_pos[1]);
        const tx = Math.min(0.98, Math.max(0.02, dmx));
        const ty = Math.min(0.98, Math.max(0.02, dmy));
        const cropAspect = (crop.w * natW) / Math.max(1, crop.h * natH);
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
      } else {
        dragSvg.style.display = 'none';
        dragSvg.innerHTML = '';
      }
    }
  } else {
    marker.hidden = true;
    if (dragSvg) {
      dragSvg.removeAttribute('hidden');
      dragSvg.style.display = 'none';
      dragSvg.innerHTML = '';
    }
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
      if (m.y < 0.06 || m.x + m.w > 0.94) del.classList.add('flip-inside');
      del.textContent = '×';
      del.title = 'Verwijder deze vervaging';
      del.addEventListener('click', (ev) => {
        ev.stopPropagation();
        flushAllPendingSaves();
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
   MODE B: FULL SCROLLING DOCUMENT VIEW
   ============================================================================ */
function renderDocumentView(steps) {
  const container = document.getElementById('documentStage');
  const editorView = document.getElementById('editorView');
  const prevScrollTop = editorView ? editorView.scrollTop : 0;

  // Preserve active textarea focus & caret position across background state pushes (e.g. update check)!
  let restoreFocus = null;
  if (!state.forceSyncInputs && document.activeElement && container.contains(document.activeElement)) {
    const el = document.activeElement;
    if (el.tagName === 'TEXTAREA') {
      const cardEl = el.closest('.doc-step-card');
      restoreFocus = {
        metaKey: el.dataset.docMeta || null,
        stepId: cardEl ? cardEl.dataset.stepId : null,
        fieldType: el.hasAttribute('data-doc-title') ? 'title' : el.hasAttribute('data-doc-desc') ? 'desc' : null,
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
      ${hasLogo ? `<img class="cover-logo" src="/api/brand/logo?v=${state.imgRev}" alt="">` : ''}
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

  const showStepNumbers = Boolean(state.settings?.branding?.show_step_numbers);
  steps.forEach((step, idx) => {
    const card = document.createElement('article');
    card.className = 'doc-step-card';
    card.id = `doc-step-${step.id}`;
    card.dataset.stepId = step.id;

    const appName = step.ui_info?.app_name ? `in ${escapeHtml(step.ui_info.app_name)}` : '';
    const localizedKind = kindLabel(step.kind);

    let shotHtml = '';
    if (step.screenshot_file) {
      const crop = computeNormalizedCrop(step);
      const natW = step.image_width || 1600;
      const natH = step.image_height || 900;
      const cropAspect = ((crop.w * natW) / Math.max(1, crop.h * natH)).toFixed(4);
      const imgStyle = `position:absolute;left:${(-crop.x / crop.w) * 100}%;top:${(-crop.y / crop.h) * 100}%;width:${(1 / crop.w) * 100}%;height:${(1 / crop.h) * 100}%;max-width:none;`;

      let fieldBoxHtml = '';
      const docRawRect = shouldShowFieldHighlight(step) ? effectiveFieldRect(step) : null;
      if (docRawRect) {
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
          const fL = bx + bw > 0.94 ? ' flip-left' : '';
          const badgeHtml = (showStepNumbers && !step.show_click_indicator)
            ? `<span class="field-highlight-badge${fB}${fL}">${idx + 1}</span>`
            : '';
          fieldBoxHtml = `<div class="field-highlight" style="left:${bx * 100}%;top:${by * 100}%;width:${bw * 100}%;height:${bh * 100}%">${badgeHtml}</div>`;
        }
      }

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
        <div class="doc-step-shot is-loading" data-edit-step="${escapeHtml(step.id)}" style="aspect-ratio:${cropAspect}" title="${escapeHtml(t('doc_hover_edit', 'Klik om afbeelding te bewerken'))}">
          <img src="${escapeHtml(stepShotUrl(step, false))}" alt="" loading="lazy" decoding="async" style="${imgStyle}">
          ${fieldBoxHtml}
          ${dragSvgHtml}
          ${markerHtml}
          <span class="doc-step-shot-hover">${escapeHtml(t('doc_hover_edit', 'Klik om afbeelding te bewerken'))}</span>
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
          <span class="step-pill-num">${escapeHtml(t('dia_badge', 'Dia'))} ${idx + 1}</span>
          <span class="doc-kind-pill">${escapeHtml(localizedKind)}</span>
          ${appName ? `<span class="step-app-crumb">${appName}</span>` : ''}
        </div>
        <button type="button" class="text-link" data-focus-step="${escapeHtml(step.id)}">${escapeHtml(t('doc_edit_slide', 'Bewerk dia →'))}</button>
      </div>
      <div class="sheet-prose">
        <textarea class="inline-field step-title-field" rows="1" placeholder="${escapeHtml(t('slide_title_ph', 'Titel van deze dia…'))}" data-doc-title></textarea>
        <textarea class="inline-field step-desc-field" rows="1" placeholder="${escapeHtml(t('slide_desc_ph', 'Voeg een korte uitleg toe voor de lezer…'))}" data-doc-desc></textarea>
      </div>
      ${shotHtml}
      ${tipHtml}
    `;

    const titleField = card.querySelector('[data-doc-title]');
    const descField = card.querySelector('[data-doc-desc]');
    const docShotEl = card.querySelector('.doc-step-shot');
    if (docShotEl) {
      wireProgressiveImg(docShotEl.querySelector('img'), docShotEl);
    }
    titleField.value = step.title || '';
    descField.value = step.description || '';

    const selectOnFocus = () => {
      if (state.selectedStepId !== step.id) {
        state.selectedStepId = step.id;
        syncActiveStepIdToBackend();
        syncAiMenuState();
        syncOutlineSelection();
      }
    };
    titleField.addEventListener('focus', selectOnFocus);
    descField.addEventListener('focus', selectOnFocus);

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
    const shotEl = card.querySelector('[data-edit-step]');
    if (shotEl) shotEl.addEventListener('click', jumpToStep);

    container.appendChild(card);
  });

  const foot = document.createElement('div');
  foot.className = 'doc-footer-bar';
  foot.innerHTML = `
    <button type="button" class="btn btn-surface" data-doc-add-note>${escapeHtml(t('doc_add_note', '+ Notitie-dia'))}</button>
    <button type="button" class="btn btn-surface" data-doc-continue-rec>
      <span class="rec-mini-dot"></span>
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
        targetEl = cardEl.querySelector(restoreFocus.fieldType === 'title' ? '[data-doc-title]' : '[data-doc-desc]');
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
   SETTINGS (DRAFT-BUFFERED) & EXPORT DIALOG SYNC
   ============================================================================ */
function openSettingsModal(stab = 'branding') {
  if (!state.settings) return;
  state.settingsDraft = cloneJson(state.settings);
  hideSettingsTransferBanner();
  syncSettingsDialogValues();
  switchSettingsTab(stab);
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
        label: 'Map openen',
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
    const btns = [];
    let extra = '';
    if (data.ai_preset_installed === false) {
      extra = ' Het gekozen taalmodel is op deze pc nog niet gedownload.';
      btns.push({
        label: 'Naar Schrijfhulp',
        onClick: () => switchSettingsTab('ai'),
      });
    }
    if (document.getElementById('settingsDialog')?.open) {
      showSettingsTransferBanner(
        'ok',
        'Alle instellingen overgenomen!',
        `Geïmporteerd uit ${data.filename || 'bestand'}: ${data.summary || 'alle voorkeuren'}.${extra}`,
        btns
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
  const toneEl = document.getElementById('setAiTone');
  const instrEl = document.getElementById('setAiInstructions');
  const langEl = document.getElementById('setLanguage');
  const cropEl = document.getElementById('setDefCrop');
  const typingEl = document.getElementById('setCaptureTyping');
  const scEl = document.getElementById('setCaptureShortcuts');
  const consentEl = document.getElementById('setRecordingConsent');
  const updEl = document.getElementById('setAutoCheckUpdates');
  if (toneEl) s.ai.tone = toneEl.value;
  if (instrEl) s.ai.custom_instructions = instrEl.value.trim();
  if (langEl) s.language = langEl.value || 'auto';
  if (cropEl) s.default_crop_mode = cropEl.value;
  if (typingEl) s.capture_typing = typingEl.checked;
  if (scEl) s.capture_shortcuts = scEl.checked;
  if (consentEl) s.recording_consent_given = consentEl.checked;
  if (updEl) s.auto_check_updates = updEl.checked;
  return s;
}

function switchSettingsTab(stab) {
  document.querySelectorAll('#settingsTabs .modal-tab').forEach((t) => {
    const active = t.dataset.stab === stab;
    t.classList.toggle('active', active);
    t.setAttribute('aria-selected', active ? 'true' : 'false');
  });
  document.querySelectorAll('.stab-panel').forEach((p) => {
    p.hidden = p.id !== `stab-${stab}`;
  });
}

function syncSettingsDialogValues() {
  const s = state.settingsDraft || state.settings;
  if (!s) return;
  const profiles = getProfilesList(s);
  const prof = getActiveProfile(s);
  if (!prof) return;
  const b = prof.branding || {};

  // Tab 1: Sjablonen (multi-profile selector + fields)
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
    document.getElementById('brandLogoImg').src = `/api/brand/logo?profile=${encodeURIComponent(prof.id)}&v=${state.imgRev}`;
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

  // Tab 2: Schrijfhulp
  const curPreset = s.ai?.builtin_preset || 'Qwen15B';
  document.querySelectorAll('input[name="builtinPreset"]').forEach((r) => {
    r.checked = r.value === curPreset;
  });

  document.querySelectorAll('[data-preset-badge]').forEach((el) => {
    const installed = state.aiInstalledPresets.includes(el.dataset.presetBadge);
    el.classList.toggle('installed', installed);
    el.textContent = installed ? t('installed_check', 'Geïnstalleerd ✓') : t('not_downloaded', 'Niet gedownload');
  });

  const installedCur = state.aiInstalledPresets.includes(curPreset);
  const badge = document.getElementById('settingsAiBadge');
  badge.classList.toggle('ready', installedCur);
  badge.textContent = installedCur
    ? t('ai_installed_ready', 'Geïnstalleerd & klaar voor gebruik')
    : t('ai_not_downloaded', 'Nog niet gedownload');

  const installBtn = document.getElementById('btnSettingsInstallAi');
  const deleteBtn = document.getElementById('btnSettingsDeleteAi');
  installBtn.hidden = installedCur;
  deleteBtn.hidden = !installedCur;

  const normalizedTone = normalizeToneValue(s.ai?.tone);
  const toneSel = document.getElementById('setAiTone');
  if (toneSel && TONE_PRESETS.includes(normalizedTone)) {
    toneSel.value = normalizedTone;
  }
  setValSafe('setAiInstructions', s.ai?.custom_instructions || '');

  // Tab 3: Algemeen & Opnemen (20-Language Picker + Capture Defaults)
  const langSel = document.getElementById('setLanguage');
  if (langSel && window.GS_I18N) {
    window.GS_I18N.populateLanguageSelect(langSel, state.detectedSystemLanguage);
    langSel.value = s.language || 'auto';
  }
  document.getElementById('setDefCrop').value = s.default_crop_mode || 'SmartZoom';
  const typingEl = document.getElementById('setCaptureTyping');
  const scEl = document.getElementById('setCaptureShortcuts');
  const consentEl = document.getElementById('setRecordingConsent');
  const typingOn = s.capture_typing !== false;
  if (typingEl) typingEl.checked = typingOn;
  if (scEl) {
    scEl.checked = Boolean(s.capture_shortcuts);
    scEl.disabled = !typingOn;
  }
  if (consentEl) consentEl.checked = Boolean(s.recording_consent_given);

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

  // Tab 4: Updates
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

  const autoCheckRow = document.getElementById('setAutoCheckUpdates')?.closest('.toggle-row');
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
    if (textEl) {
      textEl.textContent = `GuideSlide v${info.current_version}`;
    }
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
    if (el.matches(':popover-open')) el.hidePopover();
    el.showPopover();
  } catch (_) {}
}

function dismissOverlaysForRecording() {
  const stack = document.getElementById('toastStack');
  if (stack) {
    stack.innerHTML = '';
    hidePopoverSafe('toastStack');
  }
  hideProgress();
  hidePopoverSafe('aiPopover');
  document.querySelectorAll('dialog[open]').forEach((dlg) => {
    try { dlg.close(); } catch (_) {}
  });
}

function showProgress(frac, text, cancellable = false) {
  if (state.recording) return;
  const pill = document.getElementById('progressPill');
  const wasOpen = pill.matches(':popover-open');
  if (!wasOpen) {
    state.cancellingProgress = false;
  }
  if (!state.cancellingProgress) {
    document.getElementById('progressText').textContent = text || 'Bezig…';
  }
  const pct = Math.round(Math.min(1, Math.max(0.03, frac || 0.1)) * 100);
  document.getElementById('progressBarFill').style.width = `${pct}%`;
  document.getElementById('progressPct').textContent = `${pct}%`;

  const cancelBtn = document.getElementById('btnCancelProgress');
  if (cancelBtn) {
    cancelBtn.hidden = !cancellable;
    if (!state.cancellingProgress) {
      cancelBtn.disabled = false;
      cancelBtn.textContent = 'Annuleren';
    }
  }
  if (!wasOpen) {
    promoteTopLayer(pill);
  }
}

function hideProgress() {
  state.cancellingProgress = false;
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

function flushQueuedToastsIfNoModal() {
  if (state.recording || document.querySelector('dialog[open]') || state.queuedToasts.length === 0) return;
  const queued = state.queuedToasts.splice(0);
  queued.forEach((t) => showToast(t.kind, t.title, t.message, t.actions, { ...t.options, suppressWhenModalOpen: false }));
}

function showToast(kind, title, message, actions = [], options = {}) {
  // Never surface top-layer toasts over the compact floating recording bar; queue until recording stops
  if (state.recording) {
    state.queuedToasts.push({ kind, title, message, actions, options });
    return;
  }
  // Queue toasts while any modal dialog is open (browser top-layer inertness makes external toasts unclickable!)
  if (options.suppressWhenModalOpen !== false && document.querySelector('dialog[open]')) {
    state.queuedToasts.push({ kind, title, message, actions, options });
    return;
  }

  const stack = document.getElementById('toastStack');
  const priorFocus = document.activeElement instanceof HTMLElement && !stack.contains(document.activeElement)
    ? document.activeElement
    : null;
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

  const announcement = `${title}. ${message}${actions.length ? ' Acties beschikbaar.' : ''}`;
  if (typeof document.ariaNotify === 'function') {
    try { document.ariaNotify(announcement); } catch (_) {}
  } else {
    const live = document.getElementById('ariaLiveFallback');
    if (live) {
      live.textContent = '';
      requestAnimationFrame(() => { live.textContent = announcement; });
    }
  }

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
    ai_context: state.project.ai_context || '',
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
    ai_context: p.ai_context,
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
    state.project.ai_context = pendingMetaPayload.ai_context;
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

  // Floating Recorder Controls
  document.getElementById('dragGrip').addEventListener('mousedown', () => sendIpc('drag_window'));
  document.getElementById('btnRecPause').addEventListener('click', () => sendIpc('toggle_pause'));
  document.getElementById('btnRecShot').addEventListener('click', () => sendIpc('manual_screenshot'));
  document.getElementById('btnRecStop').addEventListener('click', () => {
    if (state.stoppingRecording) return;
    setStopButtonBusy(true);
    sendIpc('stop_recording');
  });

  // Left Craft Rail Toggle & Narrow Backdrop
  document.getElementById('btnRailToggle').addEventListener('click', toggleRail);
  document.getElementById('btnRailClose').addEventListener('click', toggleRail);
  document.getElementById('railBackdrop').addEventListener('click', closeRailOverlayIfNarrow);
  window.addEventListener('resize', () => {
    syncRailClasses();
    const sel = getSelectedStep();
    if (sel && state.view === 'editor' && state.editorMode === 'step' && !state.editingOverview && sel.step.screenshot_file) {
      applyStageOverlays(sel.step, sel.idx + 1);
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
    // Discard stale debounce timers so redo_stack is NEVER wiped right before redo!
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
    sendIpc('cancel_ai');
  });

  // Navigation: Bibliotheek & Brand Home
  const goToLibrary = () => {
    flushAllPendingSaves();
    state.view = 'library';
    closeRailOverlayIfNarrow();
    renderViewVisibility();
    renderLibrary();
  };
  document.getElementById('navLibrary').addEventListener('click', goToLibrary);
  document.getElementById('btnBrandHome').addEventListener('click', goToLibrary);
  document.getElementById('btnCrumbLib').addEventListener('click', goToLibrary);

  // Centered Mode Switch (Stap | Document)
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

  // Recording CTAs:
  // 'Nieuwe opname' ALWAYS starts a fresh manual; 'Verder opnemen' appends to current manual!
  // Note: dismissOverlaysForRecording() runs when recording actually begins (in case='state'),
  // so opening the consent dialog never flashes or drops pending toasts prematurely.
  document.getElementById('btnRecord').addEventListener('click', () => {
    flushAllPendingSaves();
    closeRailOverlayIfNarrow();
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

  // Schrijfhulp Popover Actions & Per-Manual Context Steering
  document.getElementById('popAiContext').addEventListener('input', (e) => {
    if (!state.project) return;
    state.project.ai_context = e.target.value;
    scheduleMetaSave();
  });
  document.getElementById('btnPopOfflinePolish').addEventListener('click', () => {
    flushAllPendingSaves();
    hidePopoverSafe('aiPopover');
    sendIpc('smart_offline_polish');
  });
  document.getElementById('btnPopAiSingle')?.addEventListener('click', () => {
    const sel = getSelectedStep();
    if (!sel) return;
    const ctxVal = document.getElementById('popAiContext')?.value ?? state.project?.ai_context ?? '';
    if (state.project) state.project.ai_context = ctxVal;
    flushAllPendingSaves();
    hidePopoverSafe('aiPopover');
    sendIpc('polish_single_step_ai', { step_id: sel.step.id, ai_context: ctxVal });
  });
  document.getElementById('btnPopAiPrimary').addEventListener('click', () => {
    const ctxVal = document.getElementById('popAiContext')?.value ?? state.project?.ai_context ?? '';
    if (state.project) state.project.ai_context = ctxVal;
    flushAllPendingSaves();
    hidePopoverSafe('aiPopover');
    const preset = state.settings?.ai?.builtin_preset || 'Qwen15B';
    const aiReady = state.aiInstalledPresets.includes(preset);
    if (!aiReady) {
      sendIpc('install_builtin_ai', { preset });
    } else {
      sendIpc('polish_ai', { ai_context: ctxVal });
    }
  });
  document.getElementById('btnPopAiSettings').addEventListener('click', () => {
    hidePopoverSafe('aiPopover');
    openSettingsModal('ai');
  });
  document.getElementById('btnPopTranslate')?.addEventListener('click', () => {
    hidePopoverSafe('aiPopover');
    openTranslateDialog();
  });

  // Per-Guide Language & Local Translation Triggers + Dialog
  document.getElementById('btnGuideLang')?.addEventListener('click', openTranslateDialog);
  document.getElementById('btnCoverLang')?.addEventListener('click', openTranslateDialog);
  document.getElementById('btnTranslateInstallAi')?.addEventListener('click', () => {
    closeDialogAnimated(document.getElementById('translateDialog'));
    openSettingsModal('ai');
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
    if (mode === 'ai' && !createCopy && targetLang === currentCode) {
      closeDialogAnimated(dlg);
      showToast(
        'info',
        t('translate_title', 'Taal van deze handleiding'),
        'Deze handleiding staat al in deze taal. Kies een andere doeltaal of vink kopie aan.'
      );
      return;
    }
    flushAllPendingSaves();
    closeDialogAnimated(dlg);
    if (mode === 'ai') {
      sendIpc('translate_guide_ai', { language: targetLang, create_copy: createCopy });
    } else if (mode === 'meta') {
      sendIpc('set_guide_language', { language: targetLang, convert_steps: false, create_copy: createCopy });
    } else {
      sendIpc('set_guide_language', { language: targetLang, convert_steps: true, create_copy: createCopy });
    }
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
  document.getElementById('btnRailUpdate').addEventListener('click', () => {
    closeRailOverlayIfNarrow();
    openSettingsModal('updates');
  });

  // Confirm Dialog OK
  document.getElementById('btnConfirmOk').addEventListener('click', () => {
    const fn = state.pendingConfirm;
    state.pendingConfirm = null;
    closeDialogAnimated(document.getElementById('confirmDialog'));
    if (fn) fn();
  });

  // Library Actions
  document.getElementById('libSearch').addEventListener('input', renderLibrary);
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
      document.getElementById('sidebarGuideTitle').textContent = state.project.title || 'Naamloze handleiding';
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
    } else if (
      sel.step.kind === 'LeftClick' ||
      sel.step.kind === 'RightClick' ||
      sel.step.kind === 'DoubleClick' ||
      sel.step.kind === 'DragDrop'
    ) {
      sel.step.show_click_indicator = true;
      sel.step.show_field_highlight = false;
      payload.show_click_indicator = true;
      payload.show_field_highlight = false;
      if (!sel.step.click_pos) {
        sel.step.click_pos = [0.5, 0.5];
        payload.click_pos = [0.5, 0.5];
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

  // Docked Media Toolbar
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

  document.getElementById('btnToggleClickDot').addEventListener('click', () => {
    const sel = getSelectedStep();
    if (!sel) return;
    if (sel.step.kind === 'TypeText') {
      const nextOn = !shouldShowFieldHighlight(sel.step);
      sel.step.show_field_highlight = nextOn;
      sel.step.show_click_indicator = false;
      syncClickDotToggle(sel.step);
      applyStageOverlays(sel.step, sel.idx + 1);
      sendIpc('update_step', {
        id: sel.step.id,
        show_field_highlight: nextOn,
        show_click_indicator: false,
      });
    } else {
      sel.step.show_click_indicator = !sel.step.show_click_indicator;
      const payload = {
        id: sel.step.id,
        show_click_indicator: sel.step.show_click_indicator,
      };
      // If enabling click circle on a step without click_pos (e.g. shortcut/manual shot), center it!
      if (sel.step.show_click_indicator && !sel.step.click_pos) {
        sel.step.click_pos = [0.5, 0.5];
        payload.click_pos = [0.5, 0.5];
      }
      renderFocusStage(state.project.steps);
      syncOutlineClickDot(sel.step);
      sendIpc('update_step', payload);
    }
  });

  const replaceCurrentStepImage = () => {
    flushAllPendingSaves();
    const sel = getSelectedStep();
    if (!sel) return;
    sendIpc('replace_step_image', { id: sel.step.id });
  };
  document.getElementById('btnReplaceShot')?.addEventListener('click', replaceCurrentStepImage);
  document.getElementById('emptyShotCard')?.addEventListener('click', replaceCurrentStepImage);

  const clearFieldHighlight = () => {
    const sel = getSelectedStep();
    if (!sel) return;
    sel.step.show_field_highlight = false;
    const payload = {
      id: sel.step.id,
      show_field_highlight: false,
    };
    // Preserve real UIA element_rect on TypeText steps so toggling 'Kader aan' restores the exact input box!
    if (sel.step.kind !== 'TypeText') {
      if (sel.step.ui_info) sel.step.ui_info.element_rect = null;
      payload.element_rect = null;
    }
    renderFocusStage(state.project.steps);
    sendIpc('update_step', payload);
  };
  document.getElementById('btnClearBox')?.addEventListener('click', clearFieldHighlight);
  document.getElementById('btnRemoveFieldHighlight')?.addEventListener('click', (ev) => {
    ev.stopPropagation();
    clearFieldHighlight();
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
    const maskEl = document.getElementById('shotCropMask');
    const canPan = state.tool === 'move' && !sel.step.show_click_indicator && sel.step.crop_mode === 'SmartZoom' && sel.step.zoom_level > 1.05;
    if (maskEl) {
      maskEl.classList.toggle('pan-cursor', canPan);
    }
    if (state.tool === 'move' && !sel.step.show_click_indicator) {
      const hintEl = document.getElementById('stageHint');
      if (hintEl) {
        hintEl.textContent = canPan
          ? t('hint_pan', 'Klik om te centreren of sleep over de afbeelding om het zoomgebied te verschuiven (zonder cirkel).')
          : t('hint_focus', 'Klik op de afbeelding om het focuspunt te verplaatsen (zonder cirkel).');
      }
    }
    applyStageOverlays(sel.step, sel.idx + 1);
  });
  document.getElementById('zoomSlider').addEventListener('change', (e) => {
    const sel = getSelectedStep();
    if (!sel) return;
    sendIpc('update_step', { id: sel.step.id, zoom_level: parseFloat(e.target.value) });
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

  // Pointer-Captured Screenshot Focus/Pan, Drag-to-Highlight (`Kader`) & Drag-to-Blur (stepId-locked!)
  const mask = document.getElementById('shotCropMask');
  const dragBox = document.getElementById('dragBlurPreview');
  const dragHighlightBox = document.getElementById('dragHighlightPreview');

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

  mask.addEventListener('pointerdown', (ev) => {
    if (ev.button !== 0) return;
    if (ev.target.closest('.blur-box-del') || ev.target.closest('.field-highlight-del')) return;
    const sel = getSelectedStep();
    if (!sel || !sel.step.screenshot_file) return;
    const pt = screenToOrig(ev.clientX, ev.clientY, sel.step);

    if (state.tool === 'move') {
      const canPan = !sel.step.show_click_indicator
        && sel.step.crop_mode === 'SmartZoom'
        && (sel.step.zoom_level || 1.55) > 1.05;
      if (canPan) {
        const crop = computeNormalizedCrop(sel.step);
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
        // On DragDrop slides: grab near destination ring to adjust drop target, or drag anywhere
        // from start -> end to reposition the full drag arrow cleanly!
        const rect = mask.getBoundingClientRect();
        const crop = computeNormalizedCrop(sel.step);
        let mode = 'both';
        if (sel.step.drag_to_pos) {
          const du = (sel.step.drag_to_pos[0] - crop.x) / Math.max(0.001, crop.w);
          const dv = (sel.step.drag_to_pos[1] - crop.y) / Math.max(0.001, crop.h);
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
          startOrig: [pt.ox, pt.oy],
          mode,
          moved: false,
        };
        try { mask.setPointerCapture(ev.pointerId); } catch (_) {}
      } else {
        // Move focus / click position ONLY — NEVER reactivate `show_click_indicator` when turned off!
        sel.step.click_pos = [pt.ox, pt.oy];
        applyStageOverlays(sel.step, sel.idx + 1);
        syncOutlineClickDot(sel.step);
        sendIpc('update_step', {
          id: sel.step.id,
          click_pos: [pt.ox, pt.oy],
        });
      }
    } else if (state.tool === 'box') {
      state.boxDrag = { stepId: sel.step.id, pointerId: ev.pointerId, start: pt, cur: pt };
      try { mask.setPointerCapture(ev.pointerId); } catch (_) {}
      if (dragHighlightBox) {
        dragHighlightBox.hidden = false;
        updateRectPreview(dragHighlightBox, state.boxDrag);
      }
    } else if (state.tool === 'blur') {
      state.blurDrag = { stepId: sel.step.id, pointerId: ev.pointerId, start: pt, cur: pt };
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
      const pt = screenToOrig(ev.clientX, ev.clientY, sel.step);
      if (state.arrowDrag.mode === 'end') {
        sel.step.drag_to_pos = [pt.ox, pt.oy];
      } else {
        sel.step.click_pos = state.arrowDrag.startOrig;
        sel.step.drag_to_pos = [pt.ox, pt.oy];
      }
      applyStageOverlays(sel.step, sel.idx + 1);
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
      applyStageOverlays(sel.step, sel.idx + 1);
      return;
    }

    if (state.boxDrag && state.boxDrag.pointerId === ev.pointerId) {
      const sel = getSelectedStep();
      if (!sel || sel.step.id !== state.boxDrag.stepId) {
        cancelAllDrags();
        return;
      }
      state.boxDrag.cur = screenToOrig(ev.clientX, ev.clientY, sel.step);
      if (dragHighlightBox) updateRectPreview(dragHighlightBox, state.boxDrag);
      return;
    }

    if (state.blurDrag && state.blurDrag.pointerId === ev.pointerId) {
      const sel = getSelectedStep();
      if (!sel || sel.step.id !== state.blurDrag.stepId) {
        cancelAllDrags();
        return;
      }
      state.blurDrag.cur = screenToOrig(ev.clientX, ev.clientY, sel.step);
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
      applyStageOverlays(sel.step, sel.idx + 1);
      if (sel.step.click_pos) {
        sendIpc('update_step', {
          id: sel.step.id,
          click_pos: sel.step.click_pos,
        });
      }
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
        // Single click in Kader tool places a clean default-sized input box right where clicked
        w = 0.24;
        h = 0.056;
        x = Math.min(1 - w - 0.015, Math.max(0.015, start.ox - w * 0.5));
        y = Math.min(1 - h - 0.015, Math.max(0.015, start.oy - h * 0.5));
      }
      const box = { x, y, w, h };
      if (!sel.step.ui_info) sel.step.ui_info = {};
      sel.step.ui_info.element_rect = box;
      sel.step.show_field_highlight = true;
      const payload = {
        id: sel.step.id,
        element_rect: box,
        show_field_highlight: true,
      };
      if (!sel.step.click_pos) {
        sel.step.click_pos = [x + w * 0.5, y + h * 0.5];
        payload.click_pos = sel.step.click_pos;
      }
      renderFocusStage(state.project.steps);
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
    await closeDialogAnimated(exportDlg);
    openSettingsModal('branding');
  });

  document.getElementById('btnDoExportDocx').addEventListener('click', () => {
    closeDialogAnimated(exportDlg);
    sendIpc('export_docx');
  });
  document.getElementById('btnDoExportPdf').addEventListener('click', () => {
    closeDialogAnimated(exportDlg);
    sendIpc('export_pdf');
  });
  document.getElementById('btnDoExportPptx').addEventListener('click', () => {
    closeDialogAnimated(exportDlg);
    sendIpc('export_pptx');
  });
  document.getElementById('btnDoExportMp4').addEventListener('click', () => {
    closeDialogAnimated(exportDlg);
    sendIpc('export_mp4', {
      quality: state.settings?.mp4_quality || 'FullHd1080p',
      video_pace: state.settings?.video_pace || 'Normal',
    });
  });
  document.getElementById('btnDoExportHtml').addEventListener('click', () => {
    closeDialogAnimated(exportDlg);
    sendIpc('export_html');
  });
  document.getElementById('btnDoExportGuideslide')?.addEventListener('click', () => {
    closeDialogAnimated(exportDlg);
    sendIpc('export_guideslide');
  });

  // Settings Modal: Tabs, Multi-Profile Sjablonen, Draft-Buffered Controls & Updates
  document.querySelectorAll('#settingsTabs .modal-tab').forEach((tab) => {
    tab.addEventListener('click', () => switchSettingsTab(tab.dataset.stab));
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

  document.querySelectorAll('input[name="builtinPreset"]').forEach((r) => {
    r.addEventListener('change', () => {
      if (!state.settingsDraft) return;
      state.settingsDraft.ai.builtin_preset = r.value;
      syncSettingsDialogValues();
    });
  });

  document.getElementById('setAiTone').addEventListener('change', (e) => {
    if (state.settingsDraft) state.settingsDraft.ai.tone = e.target.value;
  });

  document.getElementById('setAiInstructions').addEventListener('input', (e) => {
    if (state.settingsDraft) state.settingsDraft.ai.custom_instructions = e.target.value;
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

  document.getElementById('setRecordingConsent')?.addEventListener('change', (e) => {
    if (state.settingsDraft) state.settingsDraft.recording_consent_given = e.target.checked;
  });

  document.getElementById('btnRelaunchAdmin')?.addEventListener('click', () => {
    flushAllPendingSaves();
    closeDialogAnimated(document.getElementById('settingsDialog'));
    sendIpc('relaunch_as_admin');
  });

  // Explicit Windows Recording Consent Dialog wiring
  const consentScreenCb = document.getElementById('consentScreenClicks');
  const consentTypingCb = document.getElementById('consentTyping');
  const btnConsentAllow = document.getElementById('btnConsentAllow');
  consentScreenCb?.addEventListener('change', () => {
    if (btnConsentAllow) btnConsentAllow.disabled = !consentScreenCb.checked;
  });
  btnConsentAllow?.addEventListener('click', () => {
    const dlg = document.getElementById('consentDialog');
    const newGuide = dlg?.dataset.newGuide === '1';
    closeDialogAnimated(dlg);
    sendIpc('grant_recording_consent', {
      capture_typing: consentTypingCb ? Boolean(consentTypingCb.checked) : true,
      new_guide: newGuide,
      start_immediately: true,
    });
  });

  document.getElementById('setAutoCheckUpdates').addEventListener('change', (e) => {
    if (state.settingsDraft) state.settingsDraft.auto_check_updates = e.target.checked;
  });

  document.getElementById('btnCheckUpdates').addEventListener('click', () => {
    sendIpc('check_updates');
  });

  document.getElementById('btnInstallUpdate').addEventListener('click', () => {
    flushAllPendingSaves();
    closeDialogAnimated(document.getElementById('settingsDialog'));
    sendIpc('install_update');
  });

  document.getElementById('btnOpenReleasesPage').addEventListener('click', () => {
    const url = state.latestUpdate?.release_url || 'https://github.com/chendo24/Guideslide/releases';
    sendIpc('open_url', { url });
  });

  document.getElementById('btnSettingsInstallAi').addEventListener('click', () => {
    const preset = state.settingsDraft?.ai?.builtin_preset || state.settings?.ai?.builtin_preset || 'Qwen15B';
    // Close modal so the floating progress pill + Cancel button are interactive outside the modal top-layer!
    closeDialogAnimated(document.getElementById('settingsDialog'));
    sendIpc('install_builtin_ai', { preset });
  });

  document.getElementById('btnSettingsDeleteAi').addEventListener('click', () => {
    const preset = state.settingsDraft?.ai?.builtin_preset || state.settings?.ai?.builtin_preset || 'Qwen15B';
    sendIpc('delete_builtin_ai', { preset });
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
    closeDialogAnimated(document.getElementById('settingsDialog'));
  });

  document.getElementById('btnSaveSettings').addEventListener('click', () => {
    flushAllPendingSaves();
    const s = collectSettingsDraftFromDom();
    if (!s) return;
    state.settings = cloneJson(s);
    state.settingsDraft = null;
    applyBrandingAndTheme();
    sendIpc('update_settings', state.settings);
    closeDialogAnimated(document.getElementById('settingsDialog'));
    showToast(
      'success',
      t('settings_saved_title', 'Instellingen opgeslagen'),
      t('settings_saved_msg', 'Je voorkeuren zijn direct toegepast.')
    );
  });

  // Global Clipboard Image Paste (Ctrl+V from Windows Snipping Tool Win+Shift+S / PrintScreen!)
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

  // Global Keyboard Shortcuts (Ctrl+Z / Ctrl+Y now work reliably across the entire editor!)
  document.addEventListener('keydown', (e) => {
    if (state.recording) return;
    if (document.querySelector('dialog[open]')) return;

    const mod = e.ctrlKey || e.metaKey;
    const key = e.key.toLowerCase();
    const activeEl = document.activeElement;
    const inIsolatedInput = Boolean(
      activeEl && (activeEl.closest('#aiPopover') || activeEl.id === 'libSearch')
    );

    if (mod && key === 's') {
      e.preventDefault();
      flushAllPendingSaves();
      setSaveChipState(false);
      sendIpc('save_now');
    } else if (mod && key === 'z' && !e.shiftKey) {
      if (!inIsolatedInput && state.view === 'editor' && (state.canUndo || pendingStepSaves.size > 0 || pendingMetaDirty)) {
        e.preventDefault();
        performUndo();
      }
    } else if ((mod && key === 'y') || (mod && e.shiftKey && key === 'z')) {
      if (!inIsolatedInput && state.view === 'editor' && state.canRedo) {
        e.preventDefault();
        performRedo();
      }
    } else if (mod && e.key === '\\') {
      e.preventDefault();
      toggleRail();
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

  if (state.editingOverview) {
    // Pressing Alt+Left on the Cover page stays cleanly on the Cover page; Alt+Right jumps to Step 1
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
  setTimeout(dismissBootOverlay, 1800);
  sendIpc('init');
});
