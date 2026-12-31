(function () {
  const post = (msg) => {
    try {
      window.webkit.messageHandlers.pi.postMessage(JSON.stringify(msg));
    } catch (err) {
      console.error("bridge post failed", err);
    }
  };

  const $ = (id) => document.getElementById(id);

  let state = {
    activeTab: "chat",
    directionOpen: false,
    terminalOpen: false,
    streaming: false,
    allReviewCollapsed: false,
    planCollapsed: false,
    stickToBottom: true,
    reviewedPaths: new Set(),
    pendingImages: [],
    dirEntries: {},
    expandedDirs: new Set(),
    selectedFile: null,
    dirRequest: null,
    lastThreadsKey: "",
    lastWorkspacesKey: "",
    lastPresetsKey: "",
    lastPlanKey: "",
    lastMilestonesKey: "",
    lastDirectionKey: "",
    lastDirectionWorkspace: "",
    directionRefresh: false,
    decisionStep: 0,
    decisionSelections: {},
    decisionCustomOpen: {},
    decisionCustomText: {},
    decisionAddToDir: false,
    lastDecisionKey: "",
    forks: [],
    sidebarWidth: 248,
    sidebarCollapsed: false,
    sidebarDragging: false,
    sidebarDragStartX: 0,
    sidebarDragStartWidth: 248,
    sidebarRevision: 0,
  };

  const drafts = new Map();
  const dot = '<span class="activity-dot" aria-label="Running"></span>';
  let currentKey;
  let draftTimer;
  let lastDraftSave = "";
  function saveDraftText() {
    clearTimeout(draftTimer);
    if (!currentKey) return;
    const values = new Map(Array.from(drafts, ([key, value]) => [key, value.text]));
    values.set(currentKey, $("prompt-input").value);
    const encoder = new TextEncoder();
    const entries = [];
    let remaining = 960000;
    for (const [key, text] of Array.from(values).reverse()) {
      if (!text || entries.length === 64 || encoder.encode(key).byteLength > 8192) continue;
      const bytes = encoder.encode(JSON.stringify([key, text])).byteLength + 1;
      if (encoder.encode(text).byteLength > 200000 || bytes > remaining) continue;
      entries.push([key, text]);
      remaining -= bytes;
    }
    const payload = JSON.stringify(entries);
    if (payload === lastDraftSave) return;
    lastDraftSave = payload;
    post({kind: "save_composer_drafts", entries});
  }
  window.addEventListener("blur", saveDraftText);
  const localKeys = ["pendingImages", "decisionStep", "decisionSelections", "decisionCustomOpen",
    "decisionCustomText", "decisionAddToDir", "lastDecisionKey", "forks"];

  function selectThread(p) {
    const key = JSON.stringify([p.workspace_path, p.active_session]);
    if (currentKey === key) return;
    const input = $("prompt-input");
    if (currentKey) {
      const local = Object.fromEntries(localKeys.map(k => [k, state[k]]));
      drafts.set(currentKey, { text: input.value, local });
    }
    if (currentKey) saveDraftText();
    const draft = drafts.get(key);
    input.value = draft?.text || "";
    sizeComposer();
    Object.assign(state, draft?.local || { pendingImages: [], lastDecisionKey: "", forks: [], decisionAddToDir: false });
    drafts.delete(key);
    currentKey = key;
    state.lastDraftState=null;
    state.stickToBottom = true;
    $("btn-jump-latest").classList.add("hidden");
    $("transcript").replaceChildren();
    renderAttachments();
    renderDecisionHost(p.decision_forks || [], p.advance_card);
  }

  const escapeHtml = (s) =>
    String(s ?? "")
      .replace(/&/g, "&amp;")
      .replace(/</g, "&lt;")
      .replace(/>/g, "&gt;")
      .replace(/"/g, "&quot;");

  const renderInlineCode = (s) =>
    escapeHtml(s).replace(/`([^`]+)`/g, "<code>$1</code>");

  function filterThreads() {
    const term = $("thread-filter").value.trim().toLocaleLowerCase();
    for (const row of $("thread-list").children) {
      const label = row.querySelector("[data-sid]").title;
      row.classList.toggle("hidden", !label.toLocaleLowerCase().includes(term));
    }
  }
  $("thread-filter").addEventListener("input", filterThreads);

  function editTitle(row) {
    const button = row.querySelector("[data-sid]");
    const input = document.createElement("input");
    input.className = "thread-title";
    input.maxLength = 120;
    input.setAttribute("aria-label", "Rename thread");
    input.value = button.title;
    button.classList.add("hidden");
    row.prepend(input);
    input.focus();
    input.select();
    const finish = save => {
      input.onblur = null;
      input.remove();
      button.classList.remove("hidden");
      if (save && input.value.trim() !== button.title) {
        state.lastThreadsKey = "";
        post({ kind: "rename_session", session_id: button.dataset.sid, title: input.value.trim() });
      }
    };
    input.onblur = () => finish(true);
    input.onkeydown = e => {
      if (e.isComposing || !["Enter", "Escape"].includes(e.key)) return;
      e.stopPropagation();
      e.preventDefault();
      finish(e.key === "Enter");
    };
  }

  // Sidebar geometry stays local during a drag. Native persistence happens only on pointerup,
  // so an agent streaming repaint cannot pull an active resize back to its saved width.
  const sidebarMin = 180;
  const sidebarMax = 480;
  const sidebarClamp = width => Math.max(sidebarMin, Math.min(sidebarMax, Math.round(width)));

  const sidebarAvailable = () => Math.max(sidebarMin, Math.min(sidebarMax, document.documentElement.clientWidth - 480));
  const sidebarVisibleWidth = () => Math.min(state.sidebarWidth, sidebarAvailable());
  const sidebarDragWidth = value => Math.min(sidebarClamp(value), sidebarAvailable());

  function renderSidebar() {
    const app = $("app");
    app.classList.toggle("sidebar-collapsed", state.sidebarCollapsed);
    app.classList.toggle("sidebar-resizing", state.sidebarDragging);
    $("sidebar").style.setProperty("--sidebar-width", `${sidebarVisibleWidth()}px`);
    $("sidebar-divider").setAttribute("aria-valuenow", String(sidebarVisibleWidth()));
    $("sidebar-divider").setAttribute("aria-valuemax", String(sidebarAvailable()));
    $("btn-sidebar-collapse").setAttribute("aria-expanded", String(!state.sidebarCollapsed));
    $("btn-sidebar-collapse").title = state.sidebarCollapsed ? "Expand sidebar" : "Collapse sidebar";
    $("sidebar-strip-toggle").title = state.sidebarCollapsed ? "Expand sidebar" : "Collapse sidebar";
    $("sidebar-strip-toggle").classList.toggle("hidden", !state.sidebarCollapsed);
  }

  function saveSidebar() {
    post({ kind: "save_sidebar_layout", width: state.sidebarWidth, collapsed: state.sidebarCollapsed, revision: ++state.sidebarRevision });
  }

  function toggleSidebar() {
    state.sidebarCollapsed = !state.sidebarCollapsed;
    renderSidebar();
    saveSidebar();
  }

  $("btn-sidebar-collapse").addEventListener("click", toggleSidebar);
  $("sidebar-strip-toggle").addEventListener("click", toggleSidebar);

  const divider = $("sidebar-divider");
  divider.addEventListener("pointerdown", event => {
    if (event.button !== 0 || state.sidebarCollapsed) return;
    event.preventDefault();
    state.sidebarDragging = true;
    state.sidebarDragStartX = event.clientX;
    state.sidebarDragStartWidth = sidebarVisibleWidth();
    if (divider.setPointerCapture) divider.setPointerCapture(event.pointerId);
    renderSidebar();
  });
  divider.addEventListener("pointermove", event => {
    if (!state.sidebarDragging) return;
    event.preventDefault();
    state.sidebarWidth = sidebarDragWidth(state.sidebarDragStartWidth + event.clientX - state.sidebarDragStartX);
    renderSidebar();
  });
  const finishSidebarDrag = event => {
    if (!state.sidebarDragging) return;
    event.preventDefault();
    if (event.type === "pointerup") state.sidebarWidth = sidebarDragWidth(state.sidebarDragStartWidth + event.clientX - state.sidebarDragStartX);
    state.sidebarDragging = false;
    if (divider.hasPointerCapture?.(event.pointerId)) divider.releasePointerCapture(event.pointerId);
    renderSidebar();
    saveSidebar();
  };
  divider.addEventListener("pointerup", finishSidebarDrag);
  divider.addEventListener("pointercancel", finishSidebarDrag);
  divider.addEventListener("lostpointercapture", () => {
    if (!state.sidebarDragging) return;
    state.sidebarDragging = false;
    renderSidebar();
    saveSidebar();
  });
  divider.addEventListener("keydown", event => {
    if (state.sidebarCollapsed || !["ArrowLeft", "ArrowRight", "Home", "End"].includes(event.key)) return;
    event.preventDefault();
    if (event.key === "Home") state.sidebarWidth = sidebarMin;
    else if (event.key === "End") state.sidebarWidth = sidebarAvailable();
    else state.sidebarWidth = sidebarDragWidth(sidebarVisibleWidth() + (event.key === "ArrowRight" ? 16 : -16));
    renderSidebar();
    saveSidebar();
  });
  divider.addEventListener("dblclick", () => {
    state.sidebarWidth = 248;
    renderSidebar();
    saveSidebar();
  });
  window.addEventListener("resize", renderSidebar);
  renderSidebar();

  // Sidebar & Settings
  $("btn-desk").addEventListener("click", () => { setTab("chat"); post({ kind: "open_desk" }); });
  $("btn-new-session").addEventListener("click", () => post({ kind: "new_session" }));
  $("btn-open-workspace").addEventListener("click", () => post({ kind: "open_workspace" }));
  $("btn-settings").addEventListener("click", openSettings);
  $("config-pill").addEventListener("click", openSettings);
  $("btn-settings-close").addEventListener("click", closeSettings);
  $("btn-settings-cancel").addEventListener("click", closeSettings);
  $("settings-modal").addEventListener("click", (e) => {
    if (e.target === $("settings-modal")) closeSettings();
  });
  $("btn-settings-save").addEventListener("click", () => {
    if (state.isDesk) {
      const grants = [];
      for (const row of $("desk-grants").querySelectorAll(".desk-grant")) {
        const scope = row._scope;
        for (const action of ["build","maintain","auto","task"]) {
          if (!row.querySelector('[data-grant="'+action+'"]').checked) continue;
          const item={workspace:scope.workspace,action};
          if (action === "auto" || action === "task") {
            item.expected_direction=scope.direction;
            item.editable_paths=row.querySelector('[data-paths="'+action+'"]').value.split("\n").map(p=>p.trim()).filter(Boolean);
          }
          if (action === "task") item.prompt=row.querySelector("[data-prompt]").value.trim();
          grants.push(item);
        }
      }
      post({kind:"desk_policy",enabled:$("desk-review-enabled").checked,
        interval_minutes:Number($("desk-review-interval").value),grants});
    }
    post({
      kind: "save_settings",
      base_url: $("settings-base-url").value.trim(),
      model: $("settings-model").value.trim(),
      api_key: $("settings-api-key").value.trim(),
      director_preset: $("settings-director").value.trim(),
      auto_commit: $("settings-auto-commit").checked,
    });
    $("settings-api-key").value = "";
    closeSettings();
  });
  $("btn-save-preset").addEventListener("click", () => {
    const name = $("settings-preset-name").value.trim();
    if (!name) return;
    post({
      kind: "save_preset",
      name,
      base_url: $("settings-base-url").value.trim(),
      model: $("settings-model").value.trim(),
      api_key: $("settings-api-key").value.trim(),
    });
    $("settings-preset-name").value = "";
  });

  // Tabs
  $("tab-chat").addEventListener("click", () => setTab("chat"));
  $("tab-review").addEventListener("click", () => {
    setTab("review");
    post({ kind: "list_changes" });
  });
  $("tab-files").addEventListener("click", () => {
    setTab("files");
    post({ kind: "list_dir", path: "" });
  });

  // Direction & Terminal
  $("btn-direction").addEventListener("click", () => {
    const opening = !state.directionOpen;
    if (opening) {
      state.directionRefresh = true;
      post({ kind: "open_direction" });
    }
    toggleDirection();
  });
  $("btn-direction-close").addEventListener("click", () => toggleDirection(false));
  $("btn-direction-save").addEventListener("click", () => {
    post({ kind: "save_direction", text: $("direction-input").value });
    state.directionSavePending=true;
  });
  $("btn-terminal").addEventListener("click", () => toggleTerminal());
  $("btn-terminal-close").addEventListener("click", () => toggleTerminal(false));
  const terminal = $("terminal-screen");
  const sendKeys = text => post({ kind: "terminal_input", text });
  const keys = {
    Enter: "\r", Backspace: "\x7f", Tab: "\t", Escape: "\x1b",
    ArrowUp: "\x1b[A", ArrowDown: "\x1b[B", ArrowRight: "\x1b[C", ArrowLeft: "\x1b[D",
    Home: "\x1b[H", End: "\x1b[F", Delete: "\x1b[3~", PageUp: "\x1b[5~", PageDown: "\x1b[6~"
  };
  terminal.addEventListener("keydown", e => {
    if (e.metaKey || e.isComposing || (e.key === "Escape" && state.streaming)) return;
    let text = keys[e.key];
    if (!text && Array.from(e.key).length === 1) {
      text = e.ctrlKey ? String.fromCharCode(e.key.toUpperCase().charCodeAt(0) & 31) : e.key;
    }
    if (text) {
      e.preventDefault();
      e.stopPropagation();
      sendKeys(text);
    }
  });
  terminal.addEventListener("paste", e => {
    e.preventDefault();
    sendKeys(e.clipboardData.getData("text/plain"));
  });

  function reportDeskDraft() {
    const editing=!!$("prompt-input").value.trim() || state.pendingImages.length>0 || !$("settings-modal").classList.contains("hidden");
    if (state.lastDraftState===editing) return;
    state.lastDraftState=editing;
    post({kind:"draft_status",editing});
  }
  function sizeComposer() {
    const box = $("prompt-input");
    if (!box.getClientRects().length) return;
    box.style.height = "auto";
    box.style.height = Math.min(box.scrollHeight, Math.round(window.innerHeight * 0.24), 180) + "px";
  }
  window.addEventListener("resize", sizeComposer);
  $("prompt-input").addEventListener("input", () => {
    clearTimeout(draftTimer);
    draftTimer = setTimeout(saveDraftText, 250);
    sizeComposer();
    reportDeskDraft();
  });
  // Composer & Image attachments
  $("btn-install-update").addEventListener("click",()=>{
    post({kind:"install_update",drafts:{text:$("prompt-input").value,images:state.pendingImages,other:[...drafts]}});
  });
  $("btn-send").addEventListener("click", sendPrompt);
  $("btn-cancel").addEventListener("click", () => post({ kind: "cancel" }));
  $("btn-build").addEventListener("click", () => post({ kind: "build" }));
  $("btn-maintain").addEventListener("click", () => post({ kind: "maintain" }));
  $("btn-auto").addEventListener("click", () => post({ kind: "auto" }));
  $("transcript-scroll").addEventListener("scroll", () => {
    const el = $("transcript-scroll");
    state.stickToBottom = el.scrollHeight - el.scrollTop - el.clientHeight < 20;
    $("btn-jump-latest").classList.toggle("hidden", state.stickToBottom);
  });
  $("btn-jump-latest").addEventListener("click", () => {
    const scroll = $("transcript-scroll");
    state.stickToBottom = true;
    scroll.scrollTop = scroll.scrollHeight;
    $("prompt-input").focus({ preventScroll: true });
    $("btn-jump-latest").classList.add("hidden");
  });
  if (typeof ResizeObserver !== "undefined") {
    const observer = new ResizeObserver(() => {
      if (state.stickToBottom) {
        const el = $("transcript-scroll");
        el.scrollTop = el.scrollHeight;
      }
    });
    observer.observe($("transcript-scroll"));
    observer.observe($("transcript"));
  }

  $("btn-pause-auto").addEventListener("click", () => post({ kind: "pause_auto" }));
  $("plan-bar-toggle").addEventListener("click", () => {
    state.planCollapsed = !state.planCollapsed;
    $("plan-bar-steps").classList.toggle("hidden", state.planCollapsed);
    $("plan-bar-toggle").setAttribute("aria-expanded", String(!state.planCollapsed));
    $("plan-bar-caret").textContent = state.planCollapsed ? "▸" : "▾";
  });

  function addImageFile(file) {
    if (!file || !file.type.startsWith("image/")) return;
    const target = state.pendingImages;
    const reader = new FileReader();
    reader.onload = () => {
      if (typeof reader.result === "string") {
        target.push(reader.result);
        renderAttachments();
      }
    };
    reader.readAsDataURL(file);
  }

  $("btn-attach").addEventListener("click", () => post({ kind: "attach_images" }));
  document.addEventListener("dragover", e => e.preventDefault());
  document.addEventListener("drop", e => {
    e.preventDefault();
    Array.from(e.dataTransfer?.files || []).forEach(addImageFile);
  });

  $("prompt-input").addEventListener("paste", (e) => {
    const items = e.clipboardData?.items || [];
    for (const item of items) {
      if (item.type.startsWith("image/")) {
        e.preventDefault();
        addImageFile(item.getAsFile());
      }
    }
  });

  function renderAttachments() {
    reportDeskDraft();
    const host = $("composer-attachments");
    if (state.pendingImages.length === 0) {
      host.classList.add("hidden");
      host.innerHTML = "";
      return;
    }
    host.classList.remove("hidden");
    host.innerHTML = state.pendingImages
      .map(
        (url, idx) =>
          `<div class="att-chip"><img src="${url}" /><button class="att-remove" data-rm-img="${idx}">×</button></div>`
      )
      .join("");
    host.querySelectorAll("[data-rm-img]").forEach((btn) =>
      btn.addEventListener("click", () => {
        state.pendingImages.splice(Number(btn.dataset.rmImg), 1);
        renderAttachments();
      })
    );
  }

  // Review toolbar
  const reviewActions = $("review-actions");
  const closeReviewActions = (focus = false) => {
    if (!reviewActions.open) return;
    reviewActions.open = false;
    if (focus) reviewActions.querySelector("summary").focus({preventScroll: true});
  };
  reviewActions.addEventListener("click", event => {
    if (event.target.closest("button")) closeReviewActions(true);
  });
  reviewActions.addEventListener("keydown", event => {
    if (event.key === "Escape" && reviewActions.open) {
      event.stopPropagation();
      closeReviewActions(true);
    }
  });
  document.addEventListener("pointerdown", event => {
    if (!reviewActions.contains(event.target)) closeReviewActions();
  });
  $("btn-commit-all").addEventListener("click", () => {
    const msg = $("commit-msg-input").value.trim() || "Update workspace changes";
    post({ kind: "commit_task", message: msg });
    $("commit-msg-input").value = "";
  });
  $("btn-stage-all").addEventListener("click", () => post({ kind: "stage_all" }));
  $("btn-unstage-all").addEventListener("click", () => post({ kind: "unstage_all" }));
  $("btn-undo-commit").addEventListener("click", () => post({ kind: "undo_last_commit" }));
  $("btn-review-refresh").addEventListener("click", () => post({ kind: "list_changes" }));
  $("btn-review-toggle-all").addEventListener("click", () => {
    state.allReviewCollapsed = !state.allReviewCollapsed;
    $("btn-review-toggle-all").textContent = state.allReviewCollapsed ? "Expand all" : "Collapse all";
    document.querySelectorAll(".review-card-body").forEach((el) => {
      el.classList.toggle("hidden", state.allReviewCollapsed);
      el.closest(".review-card")?.querySelector("[data-toggle-card]")?.setAttribute("aria-expanded", String(!state.allReviewCollapsed));
    });
  });

  // Both AppKit key-window and WebKit focus events can arrive on activation.
  let refreshTimer;
  function refreshWorkspace() {
    if (state.isDesk) return;
    clearTimeout(refreshTimer);
    refreshTimer = setTimeout(() => {
      if (!state.root) return;
      post({ kind: state.streaming ? "refresh_changes" : "list_changes" });
      post({ kind: "list_dir", path: "" });
      for (const path of state.expandedDirs) post({ kind: "list_dir", path });
      if (state.selectedFile) post({ kind: "read_file", path: state.selectedFile });
    }, 80);
  }
  window.addEventListener("focus", refreshWorkspace);

  // Files tab
  $("files-filter").addEventListener("input", renderFileList);
  $("btn-file-copy-path").addEventListener("click", () => {
    if (state.selectedFile && navigator.clipboard) {
      navigator.clipboard.writeText(state.selectedFile).catch(() => {});
    }
  });
  $("btn-file-open-ext").addEventListener("click", () => {
    if (state.selectedFile) post({ kind: "open_file_external", path: state.selectedFile });
  });

  const quick = $("quick");
  const query = $("quick-input");
  let files = [], threads = [], selected = 0;

  function showResults() {
    const term = query.value.toLowerCase().trim();
    const matches = text => text.toLowerCase().includes(term);
    const rows = threads.filter(t => matches(t.title)).slice(0, 10);
    for (const path of files) {
      if (matches(path)) rows.push({ path, title: path });
      if (rows.length >= 50) break;
    }
    const host = $("quick-results");
    selected = 0;
    host.replaceChildren();
    if (!rows.length) host.textContent = "No matches";
    rows.forEach(({ title, path, id }, i) => {
      const btn = document.createElement("button");
      btn.className = i ? "" : "selected";
      btn.textContent = (path ? "File   " : "Thread   ") + title;
      btn.onclick = () => {
        quick.close();
        if (path) openFileInFiles(path);
        else {
          setTab("chat");
          post({ kind: "open_session", session_id: id });
        }
      };
      host.appendChild(btn);
    });
  }
  $("btn-quick").onclick = () => {
    files = [];
    query.value = "";
    quick.showModal();
    query.focus();
    showResults();
    if(!state.isDesk)post({ kind: "quick_files" });
  };
  query.oninput = showResults;
  query.onkeydown = e => {
    const rows = $("quick-results").children;
    if (!rows.length) return;
    if (e.key === "Enter") rows[selected].click();
    if (e.key === "ArrowDown" || e.key === "ArrowUp") {
      e.preventDefault();
      rows[selected].className = "";
      selected = (selected + (e.key === "ArrowDown" ? 1 : -1) + rows.length) % rows.length;
      rows[selected].className = "selected";
      rows[selected].scrollIntoView({block: "nearest"});
    }
  };

  function updateTokens() {
    const usage = state.usage;
    const el = $("tokens");
    if (!usage?.measured) {
      el.textContent = "";
      el.title = "";
      return;
    }
    el.textContent = usage.tokens.toLocaleString() +
      (usage.limit ? " / " + usage.limit.toLocaleString() : "") + " tokens" +
      (usage.cost != null ? " · " + usage.cost : "");
    el.title = usage.model + " · Last provider request" +
      (usage.prompt_tokens != null && usage.completion_tokens != null
        ? " · Turn totals: " + usage.prompt_tokens.toLocaleString() + " input, " + usage.completion_tokens.toLocaleString() + " output"
        : "") + (usage.cost != null ? " · Catalog rates for reported tokens, not an invoice" : "");
  }

  // Keyboard shortcuts
  $("prompt-input").addEventListener("keydown", (e) => {
    if (e.isComposing || e.keyCode === 229) return;
    if (e.key === "Enter" && !e.shiftKey) {
      e.preventDefault();
      sendPrompt();
    } else if (e.key === "Enter" && e.metaKey) {
      e.preventDefault();
      sendPrompt();
    }
  });

  document.addEventListener("keydown", (e) => {
    if (quick.open) return;
    if (e.metaKey && $("settings-modal").classList.contains("hidden")) {
      const action = {n: "btn-new-session", k: "btn-quick", 0: "btn-desk", 1: "tab-chat", 2: "tab-review", 3: "tab-files"}[e.key.toLowerCase()];
      if (action) {
        e.preventDefault();
        if (state.isDesk && (action === "tab-review" || action === "tab-files")) return;
        if (action === "btn-new-session") setTab("chat");
        $(action).click();
        return;
      }
    }
    if (e.key === "Escape") {
      if (!$("settings-modal").classList.contains("hidden")) closeSettings();
      else if (state.directionOpen) toggleDirection(false);
      else if (state.streaming) post({ kind: "cancel" });
    } else if (e.metaKey && e.key.toLowerCase() === "j") {
      e.preventDefault();
      toggleTerminal();
    }
  });

  function sendPrompt() {
    if (state.newThreadPending || state.streaming) return;
    const input = $("prompt-input");
    const text = input.value.trim();
    if (!text && state.pendingImages.length === 0) return;
    if (state.pendingImages.length > 0) {
      post({ kind: "send_with_images", prompt: text || "Describe this image.", images: state.pendingImages.slice() });
      state.pendingImages = [];
      renderAttachments();
    } else {
      post({ kind: "send", prompt: text });
    }
    input.value = "";
    saveDraftText();
    sizeComposer();
    reportDeskDraft();
  }

  function setTab(tab) {
    if (state.isDesk && tab !== "chat") return;
    state.activeTab = tab;
    for (const name of ["chat", "review", "files"]) {
      const selected = name === tab;
      const button = $("tab-" + name);
      button.classList.toggle("active", selected);
      button.setAttribute("aria-selected", String(selected));
      button.tabIndex = selected ? 0 : -1;
      $(name + "-view").classList.toggle("hidden", !selected);
    }
    if (tab === "chat") sizeComposer();
  }

  $("workspace-tabs").addEventListener("keydown", event => {
    if (!["ArrowLeft", "ArrowRight", "Home", "End"].includes(event.key) || state.isDesk) return;
    event.preventDefault();
    const tabs = ["chat", "review", "files"];
    const i = tabs.indexOf(state.activeTab);
    const next = event.key === "Home" ? 0 : event.key === "End" ? 2 : (i + (event.key === "ArrowLeft" ? 2 : 1)) % 3;
    const tab = $("tab-" + tabs[next]);
    tab.click();
    tab.focus();
  });

  function toggleDirection(force) {
    state.directionOpen = typeof force === "boolean" ? force : !state.directionOpen;
    $("direction-bar").classList.toggle("hidden", !state.directionOpen);
    $("btn-direction").classList.toggle("active", state.directionOpen);
    if (state.directionOpen) $("direction-input").focus();
  }

  function toggleTerminal(force) {
    state.terminalOpen = typeof force === "boolean" ? force : !state.terminalOpen;
    $("terminal-drawer").classList.toggle("hidden", !state.terminalOpen);
    $("btn-terminal").classList.toggle("active", state.terminalOpen);
    if (state.terminalOpen) {
      terminal.focus();
      if ($("terminal-status").textContent !== "running") sendKeys("");
    } else {
      $("prompt-input").focus();
    }
  }

  function renderDeskPolicy(policy) {
    $("desk-policy-section").classList.toggle("hidden", !policy);
    if (!policy) return;
    const key=JSON.stringify(policy);
    if (state.lastDeskPolicy===key) return;
    state.lastDeskPolicy=key;
    $("desk-review-enabled").checked=!!policy.enabled;
    $("desk-review-interval").value=policy.interval_minutes || 60;
    const host=$("desk-grants");host.replaceChildren();
    for (const scope of policy.scopes || []) {
      const group=document.createElement("div");group.className="desk-grant";group._scope=scope;
      const label=document.createElement("strong");label.textContent=scope.workspace.split("/").pop();label.title=scope.workspace;group.appendChild(label);
      const note=document.createElement("p");note.className="muted";note.textContent=scope.milestone || "No current milestone";group.appendChild(note);
      for (const [action,text] of [["build","Build discoveries"],["maintain","Maintain reviews"],["auto","Run Auto once for this milestone"],["task","Run this exact task once"]]) {
        const grant=(policy.grants || []).find(g=>g.workspace===scope.workspace&&g.action===action);
        const scoped=action==="auto"||action==="task";
        const valid=!!grant&&(!scoped||grant.expected_direction===scope.direction);
        const field=document.createElement("label");field.className="checkbox-field";
        const input=document.createElement("input");input.type="checkbox";input.dataset.grant=action;input.checked=valid;
        input.disabled=scoped&&(!scope.direction||(action==="auto"&&!scope.milestone));
        const span=document.createElement("span");span.textContent=text+(grant&&!valid?" (scope changed; reapprove)":scoped&&grant&&(policy.used_grants||[]).includes(grant.id)?" (used; uncheck to revoke)":"");
        field.append(input,span);group.appendChild(field);
        if (scoped) {
          const sub=document.createElement("div");sub.className="desk-grant-scope";
          const paths=document.createElement("textarea");paths.rows=2;paths.dataset.paths=action;
          paths.placeholder="Allowed files or folders, one per line (src/ or src/main.rs)";
          paths.setAttribute("aria-label",text+" allowed paths");paths.value=valid?(grant.editable_paths||[]).join("\n"):"";
          sub.appendChild(paths);sub.hidden=!input.checked;input.addEventListener("change",()=>sub.hidden=!input.checked);
          if(action==="task"){const prompt=document.createElement("textarea");prompt.rows=2;prompt.dataset.prompt="";prompt.placeholder="Exact task";prompt.setAttribute("aria-label","Exact task");prompt.value=valid?(grant.prompt||""):"";sub.appendChild(prompt);}
          group.appendChild(sub);
        }
      }
      host.appendChild(group);
    }
  }

  let settingsOpener;
  function openSettings(event) {
    if (!$("settings-modal").classList.contains("hidden")) return;
    settingsOpener = event?.currentTarget || document.activeElement;
    $("app").inert = true;
    $("settings-modal").classList.remove("hidden");
    reportDeskDraft();
    $("settings-base-url").focus();
  }

  function closeSettings() {
    if ($("settings-modal").classList.contains("hidden")) return;
    $("settings-modal").classList.add("hidden");
    $("app").inert = false;
    if (settingsOpener?.isConnected && settingsOpener.getClientRects().length) settingsOpener.focus({ preventScroll: true });
    settingsOpener = null;
    state.lastDeskPolicy = null;
    reportDeskDraft();
  }

  $("settings-modal").addEventListener("keydown", event => {
    if (event.key !== "Tab") return;
    const nodes = Array.from($("settings-modal").querySelectorAll("button, input, select, textarea, summary, a[href]"))
      .filter(node => !node.disabled && node.tabIndex >= 0 && node.getClientRects().length);
    const target = event.shiftKey ? nodes.at(-1) : nodes[0];
    const boundary = event.shiftKey ? nodes[0] : nodes.at(-1);
    if (target && document.activeElement === boundary) {
      event.preventDefault();
      target.focus();
    }
  });

  // Delegate transcript button clicks (Approvals, Proposals, Copy)
  $("transcript").addEventListener("click", (e) => {
    const btn = e.target.closest("button[data-action]");
    if (!btn) return;
    const action = btn.dataset.action;
    if (action === "allow" || action === "deny") {
      post({ kind: "approval", call_id: btn.dataset.callId, approved: action === "allow" });
    } else if (action === "accept" || action === "decline") {
      post({ kind: "proposal", row_index: Number(btn.dataset.rowIndex), accepted: action === "accept" });
    } else if (action === "trusted-check-allow" || action === "trusted-check-decline") {
      if (!state.streaming) post({kind:"trusted_check_decision",job_id:btn.dataset.jobId,approved:action === "trusted-check-allow"});
    } else if (action === "desk-approve" || action === "desk-decline") {
      if (!state.streaming) post({kind:"desk_decision", proposal_id:btn.dataset.proposalId, approved:action === "desk-approve"});
    } else if (action === "another") {
      post({ kind: "another_suggestion" });
    } else if (action === "copy-msg") {
      const row = btn.closest(".row.assistant");
      const body = row?.querySelector(".assistant-body");
      if (body && navigator.clipboard) {
        navigator.clipboard.writeText(body.innerText || "").catch(() => {});
        btn.textContent = "Copied";
        setTimeout(() => { btn.textContent = "Copy"; }, 1200);
      }
    } else if (action === "copy-code") {
      const block = btn.closest(".code-block");
      const pre = block?.querySelector("pre");
      if (pre && navigator.clipboard) {
        navigator.clipboard.writeText(pre.innerText || "").catch(() => {});
        btn.textContent = "Copied";
        setTimeout(() => { btn.textContent = "Copy"; }, 1200);
      }
    } else if (action === "reveal-desk-file") {
      post({kind:"reveal_desk_file",job_id:btn.dataset.jobId,path:btn.dataset.path});
    } else if (action === "open-file") {
      openFileInFiles(btn.dataset.path);
    }
  });

  /// The ancestor directories of a workspace-relative file path, outermost first:
  /// `crates/gui/src/render.rs` -> `["crates", "crates/gui", "crates/gui/src"]`. The file itself
  /// is not part of the chain.
  function ancestorDirs(path) {
    const dirs = [];
    const segments = String(path).split("/").filter(Boolean);
    segments.pop();
    let prefix = "";
    for (const segment of segments) {
      prefix = prefix ? `${prefix}/${segment}` : segment;
      dirs.push(prefix);
    }
    return dirs;
  }

  /// A transcript path link: switch to the Files tab, expand the path's parent directories so the
  /// file's tree row is on screen, select it, and show its contents. It posts the same
  /// `list_dir` / `read_file` round trips the tree rows post and reuses `renderFileList` /
  /// `renderFileContent` rather than duplicating any of that logic.
  function openFileInFiles(path) {
    if (!path) return;
    setTab("files");
    state.selectedFile = path;
    state.dirRequest = { file: path, dirs: ancestorDirs(path) };
    loadOpenFileDirs();
  }

  /// List whatever the requested file's ancestors are still missing, then read the file. The
  /// native side answers each `list_dir` with a `dir_updated` state push, which calls back into
  /// this so a deep path walks one directory per push until the whole chain is on screen.
  function loadOpenFileDirs() {
    const request = state.dirRequest;
    if (!request) return;
    if (request.file !== state.selectedFile) {
      state.dirRequest = null;
      return;
    }
    // The root listing arrives on launch and after a workspace switch; without it the tree is
    // empty, so ask for it before walking down to the file.
    if (!state.dirEntries[""]) {
      post({ kind: "list_dir", path: "" });
      return;
    }
    const next = request.dirs.find((dir) => !state.dirEntries[dir]);
    if (next) {
      state.expandedDirs.add(next);
      post({ kind: "list_dir", path: next });
      return;
    }
    state.dirRequest = null;
    renderFileList();
    post({ kind: "read_file", path: request.file });
  }

  // Escape every token before adding trusted markup.
  function highlight(source) {
    const pattern = /(\/\/[^\n]*|#[^\n]*|"(?:\\.|[^"\\\n])*"|'(?:\\.|[^'\\\n])*'|\b(?:fn|let|var|const|impl|async|await|return|type|function|class|pub|struct|enum|use|import|from|def|if|else|match|for|while|in|true|false|null|None|Some|mut|self|mod|export|new|try|catch|throw)\b|\b\d+(?:\.\d+)?\b)/g;
    return source.split(pattern).map((part, i) => {
      if (!(i % 2)) return escapeHtml(part);
      const kind = /^[#/]/.test(part) ? "comment" : /^['"]/.test(part) ? "string" : /^\d/.test(part) ? "number" : "keyword";
      return '<span class="syntax-' + kind + '">' + escapeHtml(part) + "</span>";
    }).join("");
  }

  function decorateAssistant(row) {
    const body = row.querySelector(".assistant-body");
    if (!body) return;
    body.querySelectorAll("pre code").forEach(code => {
      code.innerHTML = code.classList.contains("language-diff")
        ? renderDiffLines(code.textContent) : highlight(code.textContent);
    });
    body.querySelectorAll("a[href]").forEach(link => {
      const href = link.getAttribute("href");
      if (/^https?:\/\//i.test(href)) {
        link.addEventListener("click", e => {
          e.preventDefault();
          post({ kind: "open_url", url: href });
        });
        return;
      }
      link.removeAttribute("href");
      let path;
      try { path = decodeURIComponent(href.split("#")[0]); } catch { return; }
      path = path.replace(/^file:\/\//, "").replace(/^\.\//, "").replace(/:\d+(?::\d+)?$/, "");
      if (path.startsWith(state.root + "/")) path = path.slice(state.root.length + 1);
      if (!path || path.startsWith("/") || path.includes(":") || path.split("/").includes("..")) return;
      const button = document.createElement("button");
      button.className = "file-link";
      button.dataset.action = "open-file";
      button.dataset.path = path;
      button.textContent = link.textContent;
      link.replaceWith(button);
    });
    const walker = document.createTreeWalker(body, NodeFilter.SHOW_TEXT);
    const nodes = [];
    while (walker.nextNode()) {
      if (!walker.currentNode.parentElement.closest("pre,button,a")) nodes.push(walker.currentNode);
    }
    for (const node of nodes) {
      const text = node.data;
      let offset = 0;
      const fragment = document.createDocumentFragment();
      const pattern = /(?:\.?\/)?(?:[\w.-]+\/)*[\w-][\w.-]*\.[a-zA-Z][\w]{0,10}\b(?::\d+(?::\d+)?)?/g;
      for (const match of text.matchAll(pattern)) {
        if (match.index && /[\w./:]/.test(text[match.index - 1])) continue;
        let path = match[0].replace(/:\d+(?::\d+)?$/, "").replace(/^\.\//, "");
        if (path.startsWith(state.root + "/")) path = path.slice(state.root.length + 1);
        if (path.startsWith("/") || path.split("/").includes("..")) continue;
        if (!path.includes("/") && !(state.dirEntries[""] || []).some(f => f.path === path)) continue;
        fragment.append(text.slice(offset, match.index));
        const btn = document.createElement("button");
        btn.className = "file-link";
        btn.dataset.action = "open-file";
        btn.dataset.path = path;
        btn.textContent = match[0];
        fragment.append(btn);
        offset = match.index + match[0].length;
      }
      if (offset) {
        fragment.append(text.slice(offset));
        node.replaceWith(fragment);
      }
    }
  }

  function renderDiffLines(diffText) {
    return diffText
      .split("\n")
      .map((line) => {
        let cls = "";
        if (line.startsWith("+++") || line.startsWith("---") || line.startsWith("diff --git") || line.startsWith("new file") || line.startsWith("index ")) cls = "meta";
        else if (line.startsWith("@@")) cls = "hunk";
        else if (line.startsWith("+")) cls = "add";
        else if (line.startsWith("-")) cls = "del";
        return `<span class="diff-line ${cls}">${escapeHtml(line)}</span>`;
      })
      .join("");
  }

  function renderReview(changes, error) {
    const feed = $("review-feed");
    const badge = $("review-badge");
    const summary = $("review-summary");
    const files = $("review-files");
    files.classList.toggle("hidden", Boolean(error) || !changes?.length);
    if (files.classList.contains("hidden")) files.replaceChildren();

    if (error) {
      badge.classList.add("hidden");
      summary.textContent = "Git unavailable";
      feed.innerHTML = `<div class="review-empty">${escapeHtml(error)}</div>`;
      return;
    }

    if (!changes || changes.length === 0) {
      badge.classList.add("hidden");
      summary.textContent = "Working tree clean";
      feed.innerHTML = `<div class="review-empty">No uncommitted changes in this workspace.</div>`;
      return;
    }

    badge.textContent = String(changes.length);
    badge.classList.remove("hidden");
    const stagedCount = changes.filter((c) => c.staged).length;
    summary.textContent = `${changes.length} changed file${changes.length === 1 ? "" : "s"}${stagedCount ? ` · ${stagedCount} staged` : ""}`;

    files.innerHTML = changes.map((c, index) => {
      const name = c.path.split("/").at(-1);
      return `<button type="button" class="review-file-item" data-jump-review="${index}" title="${escapeHtml(c.path)}"><span class="status-badge ${escapeHtml(c.status || "M")}">${escapeHtml(c.status || "M")}</span><span>${escapeHtml(name)}</span></button>`;
    }).join("");
    const previousTop = feed.scrollTop;
    const selected = state.reviewFilePath;
    const selectedIndex = changes.findIndex(c => c.path === selected);
    if (selectedIndex >= 0) files.children[selectedIndex]?.setAttribute("aria-current", "true");
    feed.innerHTML = changes
      .map((c, idx) => {
        const status = c.status || "M";
        const stageLabel = c.staged ? "Unstage" : "Stage";
        const stageKind = c.staged ? "unstage_file" : "stage_file";
        const isReviewed = state.reviewedPaths.has(c.path);
        const collapsed = state.allReviewCollapsed || isReviewed;
        return `
          <article class="review-card ${isReviewed ? "reviewed" : ""}" data-idx="${idx}">
            <div class="review-card-header">
              <div class="review-card-left">
                <span class="status-badge ${escapeHtml(status)}">${escapeHtml(status)}</span>
                <button type="button" class="review-path review-path-toggle" data-toggle-card="${idx}" aria-controls="review-body-${idx}" aria-expanded="${!collapsed}" title="${escapeHtml(c.path)}">${escapeHtml(c.path)}</button>
              </div>
              <div class="review-card-right">
                <label class="reviewed-label" data-stop-prop="1">
                  <input type="checkbox" data-review-check="${escapeHtml(c.path)}" ${isReviewed ? "checked" : ""} />
                  <span>Reviewed</span>
                </label>
                <button class="btn-ghost btn-sm" data-stage-kind="${stageKind}" data-path="${escapeHtml(c.path)}">${stageLabel}</button>
                <button class="btn-ghost btn-danger btn-sm" data-discard-path="${escapeHtml(c.path)}">Discard</button>
              </div>
            </div>
            <div class="review-card-body ${collapsed ? "hidden" : ""}" id="review-body-${idx}">
              <pre class="diff-body">${renderDiffLines(c.diff || "")}</pre>
            </div>
          </article>
        `;
      })
      .join("");
    feed.scrollTop = previousTop;
  }

  $("review-files").addEventListener("click", event => {
    const link = event.target.closest("[data-jump-review]");
    if (!link) return;
    const button = $("review-feed").querySelector(`[data-toggle-card="${link.dataset.jumpReview}"]`);
    if (!button) return;
    if (button.getAttribute("aria-expanded") === "false") button.click();
    state.reviewFilePath = button.title;
    $("review-files").querySelector('[aria-current="true"]')?.removeAttribute("aria-current");
    link.setAttribute("aria-current", "true");
    button.closest(".review-card").scrollIntoView({block: "start"});
    button.focus({preventScroll: true});
  });

  $("review-feed").addEventListener("click", (e) => {
    if (e.target.closest("[data-stop-prop]")) {
      const cb = e.target.closest("input[data-review-check]");
      if (cb) {
        const p = cb.dataset.reviewCheck;
        if (cb.checked) state.reviewedPaths.add(p);
        else state.reviewedPaths.delete(p);
        const card = cb.closest(".review-card");
        if (card) {
          card.classList.toggle("reviewed", cb.checked);
          const body = card.querySelector(".review-card-body");
          if (body) body.classList.toggle("hidden", cb.checked);
          card.querySelector("[data-toggle-card]")?.setAttribute("aria-expanded", String(!cb.checked));
        }
      }
      return;
    }
    const stageBtn = e.target.closest("button[data-stage-kind]");
    if (stageBtn) {
      e.stopPropagation();
      post({ kind: stageBtn.dataset.stageKind, path: stageBtn.dataset.path });
      return;
    }
    const discardBtn = e.target.closest("button[data-discard-path]");
    if (discardBtn) {
      e.stopPropagation();
      post({ kind: "discard_file", path: discardBtn.dataset.discardPath });
      return;
    }
    const header = e.target.closest("[data-toggle-card]");
    if (header) {
      const idx = header.dataset.toggleCard;
      const body = $("review-body-" + idx);
      if (body) header.setAttribute("aria-expanded", String(!body.classList.toggle("hidden")));
    }
  });

  /// The header's milestone pill: the workspace's CURRENT milestone as one quiet label, hidden
  /// entirely when `PROJECT_DIRECTION.md` declares no roadmap or no CURRENT milestone.
  function renderMilestonePill(label) {
    const pill = $("milestone-pill");
    if (!label) {
      pill.classList.add("hidden");
      $("milestone-pill-text").textContent = "";
      return;
    }
    $("milestone-pill-text").textContent = label;
    pill.title = label;
    pill.classList.remove("hidden");
  }

  /// The Direction drawer's roadmap: every milestone in document order with its status and its
  /// `Exit criteria:` line. Hidden when the workspace declares no milestones.
  function renderMilestones(milestones) {
    const section = $("milestones-section");
    if (!milestones || milestones.length === 0) {
      section.classList.add("hidden");
      $("milestones-list").innerHTML = "";
      return;
    }

    section.classList.remove("hidden");
    $("milestones-list").innerHTML = milestones
      .map((m) => {
        const status = String(m.status || "").toUpperCase();
        const cls = status === "CURRENT" ? "current" : status === "DONE" ? "done" : "";
        const criteria = typeof m.exit_criteria === "string" && m.exit_criteria
          ? `<div class="milestone-criteria ${cls === "done" ? "hidden" : ""}">${escapeHtml("Exit criteria: " + m.exit_criteria)}</div>`
          : "";
        return `
          <div class="milestone-row ${cls}" ${cls === "done" ? 'data-collapsed="true"' : ""}>
            <div class="milestone-row-head">
              <span class="milestone-number">${escapeHtml("M" + m.number)}</span>
              <span class="milestone-title">${escapeHtml(m.title)}</span>
              <span class="milestone-status ${escapeHtml(status.toLowerCase())}">${escapeHtml(status)}</span>
              ${cls === "done" && criteria ? '<button class="milestone-toggle btn-ghost btn-sm" aria-expanded="false" aria-label="Expand completed milestone">▸</button>' : ""}
            </div>
            ${criteria}
          </div>
        `;
      })
      .join("");
    $("milestones-list").querySelectorAll(".milestone-toggle").forEach(button => {
      button.onclick = () => {
        const row = button.closest(".milestone-row");
        const expanded = row.dataset.collapsed === "true";
        row.dataset.collapsed = String(!expanded);
        row.querySelector(".milestone-criteria").classList.toggle("hidden", !expanded);
        button.setAttribute("aria-expanded", String(expanded));
        button.setAttribute("aria-label", expanded ? "Collapse completed milestone" : "Expand completed milestone");
        button.textContent = expanded ? "▾" : "▸";
      };
    });
  }

  function renderFileList() {
    const q = ($("files-filter").value || "").trim().toLowerCase();
    const list = $("files-list");
    const rootItems = state.dirEntries[""] || [];
    if (rootItems.length === 0) {
      list.innerHTML = `<div class="muted" style="padding:10px;font-size:12px;">No files in this directory</div>`;
      return;
    }

    const rows = [];
    function walk(dirPath, depth) {
      const entries = state.dirEntries[dirPath] || [];
      for (const item of entries) {
        if (q && !item.is_dir && !item.path.toLowerCase().includes(q)) {
          continue;
        }
        if (item.is_dir) {
          const isOpen = state.expandedDirs.has(item.path);
          const pad = 8 + depth * 14;
          rows.push(
            `<button class="tree-row tree-dir" style="padding-left:${pad}px" data-dir-path="${escapeHtml(item.path)}" title="${escapeHtml(item.path)}">` +
              `<span class="tree-caret">${isOpen ? "▾" : "▸"}</span>` +
              `<span class="tree-name">${escapeHtml(item.name)}</span>` +
            `</button>`
          );
          if (isOpen) {
            walk(item.path, depth + 1);
          }
        } else {
          const pad = 22 + depth * 14;
          const active = item.path === state.selectedFile ? "active" : "";
          rows.push(
            `<button class="tree-row tree-file ${active}" style="padding-left:${pad}px" data-file-path="${escapeHtml(item.path)}" title="${escapeHtml(item.path)}">` +
              `<span class="tree-name">${escapeHtml(item.name)}</span>` +
            `</button>`
          );
        }
      }
    }

    walk("", 0);
    list.innerHTML = rows.length
      ? rows.join("")
      : `<div class="muted" style="padding:10px;font-size:12px;">No matching files</div>`;

    list.querySelectorAll("[data-dir-path]").forEach((btn) =>
      btn.addEventListener("click", () => {
        const dp = btn.dataset.dirPath;
        if (state.expandedDirs.has(dp)) {
          state.expandedDirs.delete(dp);
          renderFileList();
        } else {
          state.expandedDirs.add(dp);
          if (!state.dirEntries[dp]) {
            post({ kind: "list_dir", path: dp });
          } else {
            renderFileList();
          }
        }
      })
    );
    list.querySelectorAll("[data-file-path]").forEach((btn) =>
      btn.addEventListener("click", () => {
        state.selectedFile = btn.dataset.filePath;
        renderFileList();
        post({ kind: "read_file", path: state.selectedFile });
      })
    );
  }

  function renderFileContent(path, content, error) {
    $("files-viewer-path").textContent = path || "Select a file to view";
    $("files-viewer-path").classList.toggle("muted", !path);
    $("btn-file-copy-path").classList.toggle("hidden", !path);
    $("btn-file-open-ext").classList.toggle("hidden", !path);
    const body = $("files-viewer-body");
    if (error) {
      body.innerHTML = `<div class="review-empty">${escapeHtml(error)}</div>`;
      return;
    }
    if (typeof content !== "string") { body.replaceChildren(); return; }
    const lines = content.split("\n");
    body.innerHTML = lines
      .map(
        (ln, i) =>
          `<div class="code-line"><span class="code-ln">${i + 1}</span><span class="code-text">${highlight(ln)}</span></div>`
      )
      .join("");
  }

  function renderDecisionHost(forks, card) {
    const host = $("decision-host");
    const old = state.advance;
    state.advance = card;
    if (card) {
      if (JSON.stringify(old) === JSON.stringify(card)) return;
      state.forks = forks;
      state.lastDecisionKey = "";
      host.innerHTML = '<div class="decision-card"><p>' + escapeHtml(card.evidence) +
        '</p><button class="btn-primary" id="advance-confirm">' + escapeHtml(card.label) +
        '</button> <button class="btn-ghost" id="advance-stay">Stay here</button></div>';
      $("advance-confirm").disabled = !card.valid;
      $("advance-confirm").onclick = () => post({kind:"advance_milestone", card, approved:true});
      $("advance-stay").onclick = () => post({kind:"advance_milestone", card, approved:false});
      return;
    }
    if (!forks || forks.length === 0) {
      host.innerHTML = "";
      state.forks = [];
      state.lastDecisionKey = "";
      return;
    }

    const key = JSON.stringify(forks);
    if (key !== state.lastDecisionKey) {
      state.lastDecisionKey = key;
      state.forks = forks;
      state.decisionStep = 0;
      state.decisionSelections = {};
      state.decisionCustomOpen = {};
      state.decisionCustomText = {};
      forks.forEach((f, i) => {
        const recIdx = f.options.findIndex((o) => o.recommended);
        state.decisionSelections[i] = recIdx >= 0 ? recIdx : 0;
      });
    }

    const idx = Math.min(state.decisionStep, forks.length - 1);
    const fork = forks[idx];
    const sel = state.decisionSelections[idx] ?? 0;

    const stepperHtml =
      forks.length > 1
        ? `<div class="dc-stepper">
             <span>${idx + 1} of ${forks.length}</span>
             ${forks.map((_, i) => `<button class="dc-step-dot ${i === idx ? "active" : ""}" data-dc-step="${i}">${i + 1}</button>`).join("")}
           </div>`
        : "";

    const evidenceHtml = fork.evidence
      ? `<details class="dc-evidence"><summary>Why this came up</summary><div class="dc-evidence-body">${renderInlineCode(fork.evidence)}</div></details>`
      : "";

    const optionsHtml = fork.options
      .map(
        (o, oi) => `
          <label class="dc-option ${sel === oi ? "selected" : ""}" data-dc-opt="${oi}">
            <input type="radio" name="dc-${idx}" ${sel === oi ? "checked" : ""} />
            <div>
              <div class="dc-option-label">
                <span>${renderInlineCode(o.label)}</span>
                ${o.recommended ? '<span class="dc-rec-pill">Recommended</span>' : ""}
              </div>
              ${o.detail ? `<div class="dc-option-detail">${renderInlineCode(o.detail)}</div>` : ""}
            </div>
          </label>
        `
      )
      .join("");

    const customHtml = state.decisionCustomOpen[idx]
      ? `<input class="dc-custom-input" id="dc-custom-input" placeholder="Type your custom decision…" value="${escapeHtml(state.decisionCustomText[idx] || "")}" />`
      : `<button class="dc-custom-toggle" id="dc-custom-toggle">+ Custom answer</button>`;

    const ruleHtml = fork.rule ? `<div class="dc-rule"><strong>Rule:</strong> ${renderInlineCode(fork.rule)}</div>` : "";
    const isLast = idx === forks.length - 1;

    host.innerHTML = `
      <div class="decision-card">
        <div class="dc-top">
          <span class="dc-kicker">Decision needed</span>
          ${stepperHtml}
        </div>
        <div class="dc-question">${renderInlineCode(fork.question)}</div>
        ${evidenceHtml}
        <div class="dc-options">${optionsHtml}</div>
        ${customHtml}
        ${ruleHtml}
        <label class="checkbox-field">
          <input type="checkbox" id="dc-add-dir" ${state.decisionAddToDir ? "checked" : ""} />
          <span>Add choices to Project Direction</span>
        </label>
        <div class="dc-actions">
          ${idx > 0 ? '<button class="btn-ghost" id="dc-back">Back</button>' : ""}
          <button class="btn-primary" id="dc-continue">${isLast ? "Continue" : "Next"}</button>
          <button class="btn-ghost" id="dc-dig">Dig deeper</button>
          <button class="btn-ghost" id="dc-pi">Let Pi decide</button>
        </div>
      </div>
    `;

    host.querySelectorAll("[data-dc-step]").forEach((b) =>
      b.addEventListener("click", () => { state.decisionStep = Number(b.dataset.dcStep); renderDecisionHost(state.forks); })
    );
    host.querySelectorAll("[data-dc-opt]").forEach((el) =>
      el.addEventListener("click", () => { state.decisionSelections[idx] = Number(el.dataset.dcOpt); renderDecisionHost(state.forks); })
    );
    const customToggle = $("dc-custom-toggle");
    if (customToggle) {
      customToggle.addEventListener("click", () => {
        state.decisionCustomOpen[idx] = true;
        state.decisionSelections[idx] = -1;
        renderDecisionHost(state.forks);
        const inp = $("dc-custom-input");
        if (inp) inp.focus();
      });
    }
    const customInput = $("dc-custom-input");
    if (customInput) {
      customInput.addEventListener("input", (e) => {
        state.decisionSelections[idx] = -1;
        state.decisionCustomText[idx] = e.target.value;
      });
    }
    const addDir = $("dc-add-dir");
    if (addDir) addDir.addEventListener("change", (e) => { state.decisionAddToDir = e.target.checked; });
    const backBtn = $("dc-back");
    if (backBtn) backBtn.addEventListener("click", () => { state.decisionStep = Math.max(0, idx - 1); renderDecisionHost(state.forks); });
    $("dc-continue").addEventListener("click", () => {
      if (!isLast) { state.decisionStep = idx + 1; renderDecisionHost(state.forks); return; }
      const answers = state.forks.map((f, i) => {
        const s = state.decisionSelections[i] ?? 0;
        const choice = s === -1 ? (state.decisionCustomText[i] || "").trim() : f.options[s]?.label || "";
        return { question: f.question, answer: choice };
      });
      post({ kind: "decision_continue", answers, add_to_direction: state.decisionAddToDir });
    });
    $("dc-dig").addEventListener("click", () => post({ kind: "decision_dig_deeper", question: fork.question }));
    $("dc-pi").addEventListener("click", () => post({ kind: "decision_let_pi_decide", questions: state.forks.map((f) => f.question) }));
  }

  window.piApp = {
    loadDraftText(entries) {
      if (!Array.isArray(entries)) return;
      for (const [key, text] of entries.slice().reverse()) {
        if (typeof key === "string" && typeof text === "string" && !drafts.has(key)) drafts.set(key, {text});
      }
    },
    draftSaveFailed() {
      lastDraftSave = "";
      $("status-bar").classList.remove("hidden");
      $("status-text").textContent = "Couldn’t save this draft locally. Copy it before closing.";
    },
    restoreUpdateDrafts(data) {
      $("prompt-input").value=typeof data?.text==="string"?data.text:"";
      sizeComposer();
      state.pendingImages=Array.isArray(data?.images)?data.images:[];
      if(Array.isArray(data?.other)){for(const [key,value] of data.other)drafts.set(key,value);}
      renderAttachments();
      post({kind:"update_drafts_restored",text:$("prompt-input").value,images:state.pendingImages.length});
    },
    refreshWorkspace,
    quickFiles(paths) {
      files = paths;
      if (quick.open) showResults();
    },
    attachImages(images) {
      state.pendingImages.push(...images);
      renderAttachments();
    },
    applyState(p) {
      if (p.sidebar) {
        const nativeRevision = Number(p.sidebar.revision || 0);
        const width = sidebarClamp(p.sidebar.width || 248);
        const collapsed = Boolean(p.sidebar.collapsed);
        if (nativeRevision >= state.sidebarRevision && !state.sidebarDragging) {
          // The bridge has accepted this layout; an older paint must not undo it.
          state.sidebarRevision = nativeRevision;
          if (width !== state.sidebarWidth || collapsed !== state.sidebarCollapsed) {
            state.sidebarWidth = width;
            state.sidebarCollapsed = collapsed;
            renderSidebar();
          }
        }
      }
      state.isDesk = Boolean(p.is_desk);
      const update=p.self_update;
      $("self-update").classList.toggle("hidden",!update?.message);
      $("self-update-text").textContent=update?.message||"";
      $("btn-install-update").classList.toggle("hidden",!update?.ready);
      $("btn-desk").classList.toggle("active", state.isDesk);
      $("btn-desk").classList.toggle("desk-working",Boolean(p.desk_running||(state.isDesk&&p.streaming)));
      $("desk-topbar").classList.toggle("desk-working",Boolean(state.isDesk&&p.streaming));
      $("btn-desk").querySelector(".desk-running").innerHTML = p.desk_running || (state.isDesk && p.streaming) ? dot : "";
      for (const id of ["tab-review","tab-files","btn-direction","btn-build","btn-maintain","btn-auto","branch","milestone-pill"]) {
        $(id).classList.toggle("desk-hidden", state.isDesk);
      }
      $("settings-workspace-group").classList.toggle("hidden", state.isDesk);
      $("settings-director").closest("label").classList.toggle("hidden", state.isDesk);
      $("verify-direction-note").classList.toggle("hidden",state.isDesk);
      $("prompt-input").placeholder = state.isDesk ? "Think with Agent Max, or ask about your projects…" : "What do you want to build or fix?";
      $("quick-label").textContent=state.isDesk?"Search threads · ⌘K":"Search threads & files · ⌘K";
      $("quick-input").placeholder=state.isDesk?"Search threads…":"Search threads and files…";
      $("workspace-tabs").classList.toggle("hidden",state.isDesk);
      $("desk-topbar").classList.toggle("hidden",!state.isDesk);
      if (state.isDesk) setTab("chat");
      state.usage = p.usage;
      updateTokens();
      if (state.root !== p.workspace_path) {
        state.root = p.workspace_path;
        state.reviewedPaths.clear();
        state.reviewFilePath = null;
        $("commit-msg-input").value = "";
        $("files-filter").value = "";
        $("thread-filter").value = "";
        state.lastThreadsKey = "";
        state.directionRefresh = true;
        toggleDirection(false);
        closeSettings();
      }
      selectThread(p);
      state.streaming = Boolean(p.streaming);
      state.newThreadPending = Boolean(p.new_thread_pending);
      $("btn-new-session").disabled = state.newThreadPending;
      $("btn-send").disabled = state.streaming || state.newThreadPending;
      $("btn-build").disabled = state.streaming || state.newThreadPending;
      $("btn-maintain").disabled = state.streaming || state.newThreadPending;
      $("recovery").classList.toggle("hidden", !p.pending || state.streaming || p.auto_active);
      if (p.pending) {
        $("pending-title").textContent = (p.pending.verified_uncommitted ? "Verified, uncommitted · " : "Interrupted · ") + p.pending.title + " · " + p.pending.stage;
        const recover = (inspect,resume_exact=false) => post({kind:"recover", inspect,resume_exact, session:p.pending.session, workspace:p.workspace_path});
        $("reverify-task").classList.toggle("hidden", !p.pending.can_reverify);
        $("reverify-task").onclick = () => recover(false,true);
        $("inspect-task").onclick = () => recover(true);
        $("dismiss-task").onclick = () => recover(false);
      }
      $("workspace-name").textContent = p.workspace_name || "Agent Max";
      $("workspace-name").title = p.workspace_name || "Agent Max";

      // Multi-workspace switcher (memoized so streaming never causes flicker)
      const wsList = p.recent_workspaces || [];
      const running=wsList.filter(w=>w.running).length;
      const needs=wsList.filter(w=>!w.running&&w.needs_review).length;
      $("workspace-summary").textContent=[running?running+" running":"",needs?needs+(needs===1?" needs review":" need review"):""].filter(Boolean).join(" · ");
      const wsKey = JSON.stringify([p.workspace_path, wsList, state.isDesk]);
      if (wsKey !== state.lastWorkspacesKey) {
        state.lastWorkspacesKey = wsKey;
        const wsSec = $("workspaces-section");
        if (wsList.length > 1 || (state.isDesk && wsList.length > 0)) {
          wsSec.classList.remove("hidden");
          $("workspace-list").innerHTML = wsList
            .map(
              (w) =>
                `<button class="workspace-item ${w.path === p.workspace_path ? "active" : ""}" data-ws-path="${escapeHtml(w.path)}" title="${escapeHtml(w.name + " · " + w.path + (w.needs_review ? " · Needs review" : ""))}">${w.running ? dot : ""}${w.notice ? `<span class="workspace-notice">${escapeHtml(w.notice)}</span>` : ""}${escapeHtml(w.name)}</button>`
            )
            .join("");
          $("workspace-list").querySelectorAll("[data-ws-path]").forEach((btn) =>
            btn.addEventListener("click", () => post({ kind: "switch_workspace", path: btn.dataset.wsPath }))
          );
        } else {
          wsSec.classList.add("hidden");
        }
      }

      // Threads sidebar (memoized so streaming never drops clicks or flickers hover)
      threads = p.threads || [];
      $("branch").textContent = "⑂ " + (p.branch || "");
      $("branch").title = p.branch || "";
      $("branch").classList.toggle("hidden", !p.branch);
      const threadsKey = JSON.stringify([p.active_session, threads, p.streaming]);
      if (threadsKey !== state.lastThreadsKey && !$("thread-list").querySelector(".thread-title:focus")) {
        state.lastThreadsKey = threadsKey;
        const list = $("thread-list");
        list.innerHTML = threads
          .map(
            (t) =>
              `<div class="thread-row ${t.id === p.active_session ? "active" : ""}">
                 <button class="thread-item" data-sid="${escapeHtml(t.id)}" title="${escapeHtml(t.title)}">${p.streaming && t.id === p.active_session ? dot : ""}${escapeHtml(t.title)}</button>
                 <button class="thread-rename" title="Rename thread" aria-label="Rename thread">✎</button>
                 <button class="thread-delete" data-del-sid="${escapeHtml(t.id)}" title="Delete thread">×</button>
               </div>`
          )
          .join("");
        list.querySelectorAll("[data-sid]").forEach((btn) =>
          btn.addEventListener("click", () => post({ kind: "open_session", session_id: btn.dataset.sid }))
        );
        filterThreads();
        list.querySelectorAll(".thread-rename").forEach(btn =>
          btn.onclick = () => editTitle(btn.parentElement)
        );
        list.querySelectorAll("[data-del-sid]").forEach((btn) =>
          btn.addEventListener("click", (e) => {
            e.stopPropagation();
            post({ kind: "delete_session", session_id: btn.dataset.delSid });
          })
        );
      }

      // Config pill, settings & presets
      $("config-pill").textContent = p.config_label || "Not configured";
      if ($("settings-modal").classList.contains("hidden")) {
        renderDeskPolicy(p.desk_policy);
        $("settings-base-url").value = p.base_url || "";
        $("settings-director").value = p.director_preset || "";
        $("settings-model").value = p.model || "";
        $("settings-auto-commit").checked = p.auto_commit !== false;
        $("settings-key-hint").textContent = p.has_api_key ? "(key saved)" : "(optional for local)";
      }
      const presets = p.presets || [];
      const presetsKey = JSON.stringify(presets);
      if (presetsKey !== state.lastPresetsKey) {
        state.lastPresetsKey = presetsKey;
        const director = $("settings-director");
        const chosen = $("settings-modal").classList.contains("hidden") ? (p.director_preset || "") : director.value;
        director.innerHTML = '<option value="">Use Builder provider</option>' +
          presets.map(pr => `<option value="${escapeHtml(pr.name)}">${escapeHtml(pr.name)}</option>`).join("");
        if (chosen && !presets.some(pr => pr.name === chosen)) {
          const missing = document.createElement("option");
          missing.value = chosen;
          missing.textContent = chosen + " (missing preset)";
          director.appendChild(missing);
        }
        director.value = chosen;
        $("presets-section").classList.toggle("hidden", presets.length === 0);
        $("presets-list").innerHTML = presets
          .map((pr) => `<button class="btn-chip" data-apply-preset="${escapeHtml(pr.name)}">${escapeHtml(pr.name)}</button>`)
          .join("");
        $("presets-list").querySelectorAll("[data-apply-preset]").forEach((btn) =>
          btn.addEventListener("click", () => {
            post({ kind: "apply_preset", name: btn.dataset.applyPreset });
            closeSettings();
          })
        );
      }

      const directionKey = JSON.stringify([p.workspace_path, p.direction, p.direction_source]);
      if (directionKey !== state.lastDirectionKey) {
        state.lastDirectionKey = directionKey;
        $("direction-file-label").textContent = p.direction_source?.authoritative
          ? "(PROJECT_DIRECTION.md)"
          : "(read-only legacy fallback)";
        $("direction-source-status").textContent = p.direction_source?.authoritative
          ? "Edits are saved to PROJECT_DIRECTION.md."
          : ".pi/direction.md is read-only. Saving creates PROJECT_DIRECTION.md and leaves the legacy file unchanged.";
        const roadmapState=p.direction_source?.roadmap_state;
        if(roadmapState==="invalid") $("direction-source-status").textContent="Roadmap needs repair. Check milestone order, one CURRENT milestone, and exit criteria.";
        else if(roadmapState==="unstructured") $("direction-source-status").textContent+=" Build can turn this direction into milestones without replacing your notes.";
        else if(roadmapState==="exhausted") $("direction-source-status").textContent+=" All milestones are done.";
        else if(roadmapState==="unreadable") $("direction-source-status").textContent="Direction could not be read safely.";
      }
      if (state.directionSavePending && p.direction_save_result) {
        state.directionSavePending=false;
        if (p.direction_save_result==="saved") {state.lastDirectionKey="";state.directionRefresh=true;toggleDirection(false);}
        else { $("direction-source-status").textContent=p.direction_save_result==="invalid"?"Direction was not saved: check the roadmap structure or file permissions. Your draft is kept.":"Direction changed externally. Your draft is kept; copy it before reopening to refresh."; }
      }
      if ((!state.directionOpen && typeof p.direction === "string") || state.directionRefresh || state.lastDirectionWorkspace !== p.workspace_path) {
        const input=$("direction-input");
        input.value=p.direction||"";
        if(state.directionRefresh&&state.directionOpen){input.setSelectionRange(0,0);input.scrollTop=0;}
        state.directionRefresh = false;
      }
      state.lastDirectionWorkspace = p.workspace_path;

      // Milestone roadmap (memoized so streaming repaints never re-render it)
      const milestones = p.milestones || [];
      const milestoneKey = JSON.stringify([p.milestone_label || null, milestones]);
      if (milestoneKey !== state.lastMilestonesKey) {
        state.lastMilestonesKey = milestoneKey;
        renderMilestonePill(p.milestone_label || null);
        renderMilestones(milestones);
      }

      $("btn-cancel").classList.toggle("hidden", !p.turn_running);
      const liveEl = $("live-activity");
      if (state.streaming && p.live_activity) {
        liveEl.classList.remove("hidden");
        $("live-activity-text").textContent = p.live_activity;
      } else {
        liveEl.classList.add("hidden");
      }
      $("btn-auto").disabled = state.streaming || state.newThreadPending || Boolean(p.auto_active);
      $("btn-auto").classList.toggle("active", Boolean(p.auto_active));
      $("auto-banner").classList.toggle("hidden", !p.auto_active);
      if (p.auto_label) $("auto-banner-text").textContent = p.auto_label;

      const planSteps = p.plan_steps || [];
      const planKey = JSON.stringify([planSteps, state.planCollapsed]);
      if (planKey !== state.lastPlanKey) {
        state.lastPlanKey = planKey;
        const planBar = $("plan-bar");
        if (planSteps.length === 0) {
          planBar.classList.add("hidden");
        } else {
          planBar.classList.remove("hidden");
          const doneCount = planSteps.filter((s) => s.status === "done").length;
          const activeStep = planSteps.find((s) => s.status === "in_progress");
          $("plan-bar-title").textContent = activeStep
            ? `Plan · ${doneCount}/${planSteps.length} · ${activeStep.title}`
            : `Plan · ${doneCount}/${planSteps.length} complete`;
          $("plan-bar-steps").innerHTML = planSteps
            .map((s) => {
              const st = s.status || "pending";
              const icon = st === "done" ? "✓" : st === "in_progress" ? "●" : "○";
              return `<div class="plan-step ${escapeHtml(st)}"><span class="plan-icon">${icon}</span><span>${escapeHtml(s.title)}</span></div>`;
            })
            .join("");
          $("plan-bar-steps").classList.toggle("hidden", state.planCollapsed);
        }
      }

      const statusText = p.status || "";
      $("status-bar").classList.toggle("hidden", !statusText);
      $("status-text").textContent = statusText;

      $("terminal-status").textContent = p.terminal_status || "idle";
      if (typeof p.terminal_text === "string") {
        const scr = $("terminal-screen");
        if (scr.textContent !== p.terminal_text) {
          scr.textContent = p.terminal_text;
          scr.scrollTop = scr.scrollHeight;
        }
      }

      if (p.review_updated) {
        renderReview(p.changes, p.review_error);
      }

      if (p.dir_reset) {
        state.dirEntries = {};
        clearTimeout(refreshTimer);
        state.expandedDirs.clear();
        state.selectedFile = null;
        state.dirRequest = null;
      }
      if (p.dir_updated) {
        state.dirEntries[p.dir_path || ""] = p.dir_items || [];
        if (state.dirRequest) {
          loadOpenFileDirs();
        } else {
          renderFileList();
        }
      }
      if (p.file_content_updated) {
        state.selectedFile = p.file_view_path || null;
        renderFileContent(p.file_view_path, p.file_view_content, p.file_view_error);
      }

      if (p.advance_card || state.advance || JSON.stringify(p.decision_forks || []) !== JSON.stringify(state.forks)) renderDecisionHost(p.decision_forks || [], p.advance_card);
    },

    patchTranscript(rows) { this.patchTranscriptDelta(0, rows.length, rows, false); },

    patchTranscriptDelta(start, total, rows, force = true) {
      const scroll = $("transcript-scroll");
      const shouldStick = state.stickToBottom;
      const readingPosition = scroll.scrollTop;
      const root = $("transcript");
      $("desk-empty").classList.toggle("hidden",!state.isDesk||total>0||state.streaming);

      while (root.children.length > total) {
        root.removeChild(root.lastElementChild);
      }
      rows.forEach((row, offset) => {
        const i = start + offset;
        let el = root.children[i];
        if (!el || force || el.dataset.sig !== row.sig) {
          const wasOpen = el?.querySelector("details")?.open;
          const next = document.createElement("div");
          next.className = "row " + row.kind;
          next.dataset.sig = row.sig;
          next.innerHTML = row.html;
          if (row.kind === "assistant") decorateAssistant(next);
          if (wasOpen) {
            const det = next.querySelector("details");
            if (det) det.open = true;
          }
          if (el) root.replaceChild(next, el);
          else root.appendChild(next);
        }
      });

      if (shouldStick) {
        scroll.scrollTop = scroll.scrollHeight;
      } else {
        scroll.scrollTop = readingPosition;
      }
    },
  };
})();
