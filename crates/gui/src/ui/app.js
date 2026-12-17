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
    decisionStep: 0,
    decisionSelections: {},
    decisionCustomOpen: {},
    decisionCustomText: {},
    decisionAddToDir: false,
    lastDecisionKey: "",
    forks: [],
    changes: [],
    reviewError: null,
  };

  const escapeHtml = (s) =>
    String(s ?? "")
      .replace(/&/g, "&amp;")
      .replace(/</g, "&lt;")
      .replace(/>/g, "&gt;")
      .replace(/"/g, "&quot;");

  const renderInlineCode = (s) =>
    escapeHtml(s).replace(/`([^`]+)`/g, "<code>$1</code>");

  // Wire static buttons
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
    post({
      kind: "save_settings",
      base_url: $("settings-base-url").value.trim(),
      model: $("settings-model").value.trim(),
      api_key: $("settings-api-key").value.trim(),
      auto_commit: $("settings-auto-commit").checked,
    });
    $("settings-api-key").value = "";
    closeSettings();
  });

  $("tab-chat").addEventListener("click", () => setTab("chat"));
  $("tab-review").addEventListener("click", () => {
    setTab("review");
    post({ kind: "list_changes" });
  });

  $("btn-direction").addEventListener("click", () => toggleDirection());
  $("btn-direction-close").addEventListener("click", () => toggleDirection(false));
  $("btn-direction-save").addEventListener("click", () => {
    post({ kind: "save_direction", text: $("direction-input").value });
    toggleDirection(false);
  });

  $("btn-terminal").addEventListener("click", () => toggleTerminal());
  $("btn-terminal-close").addEventListener("click", () => toggleTerminal(false));
  $("btn-terminal-run").addEventListener("click", sendTerminalLine);
  $("terminal-input").addEventListener("keydown", (e) => {
    if (e.key === "Enter") {
      e.preventDefault();
      sendTerminalLine();
    }
  });

  $("btn-send").addEventListener("click", sendPrompt);
  $("btn-cancel").addEventListener("click", () => post({ kind: "cancel" }));
  $("btn-build").addEventListener("click", () => post({ kind: "build" }));
  $("btn-maintain").addEventListener("click", () => post({ kind: "maintain" }));
  $("btn-auto").addEventListener("click", () => post({ kind: "auto" }));
  $("btn-pause-auto").addEventListener("click", () => post({ kind: "pause_auto" }));

  $("btn-review-refresh").addEventListener("click", () => post({ kind: "list_changes" }));
  $("btn-review-toggle-all").addEventListener("click", () => {
    state.allReviewCollapsed = !state.allReviewCollapsed;
    $("btn-review-toggle-all").textContent = state.allReviewCollapsed ? "Expand all" : "Collapse all";
    document.querySelectorAll(".review-card-body").forEach((el) => {
      el.classList.toggle("hidden", state.allReviewCollapsed);
    });
  });

  $("prompt-input").addEventListener("keydown", (e) => {
    if (e.key === "Enter" && !e.shiftKey) {
      e.preventDefault();
      sendPrompt();
    } else if (e.key === "Enter" && e.metaKey) {
      e.preventDefault();
      sendPrompt();
    }
  });

  document.addEventListener("keydown", (e) => {
    if (e.key === "Escape") {
      if (!$("settings-modal").classList.contains("hidden")) {
        closeSettings();
      } else if (state.directionOpen) {
        toggleDirection(false);
      } else if (state.streaming) {
        post({ kind: "cancel" });
      }
    } else if (e.metaKey && e.key.toLowerCase() === "j") {
      e.preventDefault();
      toggleTerminal();
    }
  });

  function sendPrompt() {
    const input = $("prompt-input");
    const text = input.value.trim();
    if (!text) return;
    post({ kind: "send", prompt: text });
    input.value = "";
  }

  function sendTerminalLine() {
    const input = $("terminal-input");
    const text = input.value;
    if (!text.trim()) return;
    post({ kind: "terminal_input", text: text + "\n" });
    input.value = "";
  }

  function setTab(tab) {
    state.activeTab = tab;
    $("tab-chat").classList.toggle("active", tab === "chat");
    $("tab-review").classList.toggle("active", tab === "review");
    $("chat-view").classList.toggle("hidden", tab !== "chat");
    $("review-view").classList.toggle("hidden", tab !== "review");
  }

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
    if (state.terminalOpen) $("terminal-input").focus();
  }

  function openSettings() {
    $("settings-modal").classList.remove("hidden");
    $("settings-base-url").focus();
  }

  function closeSettings() {
    $("settings-modal").classList.add("hidden");
  }

  // Delegate clicks on inline approval / proposal buttons rendered inside #transcript
  $("transcript").addEventListener("click", (e) => {
    const btn = e.target.closest("button[data-action]");
    if (!btn) return;
    const action = btn.dataset.action;
    if (action === "allow" || action === "deny") {
      post({ kind: "approval", call_id: btn.dataset.callId, approved: action === "allow" });
    } else if (action === "accept" || action === "decline") {
      post({ kind: "proposal", row_index: Number(btn.dataset.rowIndex), accepted: action === "accept" });
    } else if (action === "another") {
      post({ kind: "another_suggestion" });
    }
  });

  function renderDiffLines(diffText) {
    return diffText
      .split("\n")
      .map((line) => {
        let cls = "";
        if (line.startsWith("+++") || line.startsWith("---") || line.startsWith("diff --git") || line.startsWith("new file") || line.startsWith("index ")) {
          cls = "meta";
        } else if (line.startsWith("@@")) {
          cls = "hunk";
        } else if (line.startsWith("+")) {
          cls = "add";
        } else if (line.startsWith("-")) {
          cls = "del";
        }
        return `<span class="diff-line ${cls}">${escapeHtml(line)}</span>`;
      })
      .join("");
  }

  function renderReview(changes, error) {
    const feed = $("review-feed");
    const badge = $("review-badge");
    const summary = $("review-summary");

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
    summary.textContent = `${changes.length} changed file${changes.length === 1 ? "" : "s"}`;

    feed.innerHTML = changes
      .map((c, idx) => {
        const status = c.status || "M";
        const stageLabel = c.staged ? "Unstage" : "Stage";
        const stageKind = c.staged ? "unstage_file" : "stage_file";
        return `
          <article class="review-card" data-idx="${idx}">
            <div class="review-card-header" data-toggle-card="${idx}">
              <div class="review-card-left">
                <span class="status-badge ${escapeHtml(status)}">${escapeHtml(status)}</span>
                <span class="review-path">${escapeHtml(c.path)}</span>
              </div>
              <button class="btn-ghost btn-sm" data-stage-kind="${stageKind}" data-path="${escapeHtml(c.path)}">${stageLabel}</button>
            </div>
            <div class="review-card-body ${state.allReviewCollapsed ? "hidden" : ""}" id="review-body-${idx}">
              <pre class="diff-body">${renderDiffLines(c.diff || "")}</pre>
            </div>
          </article>
        `;
      })
      .join("");
  }

  $("review-feed").addEventListener("click", (e) => {
    const stageBtn = e.target.closest("button[data-stage-kind]");
    if (stageBtn) {
      e.stopPropagation();
      post({ kind: stageBtn.dataset.stageKind, path: stageBtn.dataset.path });
      return;
    }
    const header = e.target.closest("[data-toggle-card]");
    if (header) {
      const idx = header.dataset.toggleCard;
      const body = $("review-body-" + idx);
      if (body) body.classList.toggle("hidden");
    }
  });

  function renderDecisionHost(forks) {
    const host = $("decision-host");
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
    const isCustom = sel === -1;

    const stepperHtml =
      forks.length > 1
        ? `<div class="dc-stepper">
             <span>${idx + 1} of ${forks.length}</span>
             ${forks
               .map(
                 (_, i) =>
                   `<button class="dc-step-dot ${i === idx ? "active" : ""}" data-dc-step="${i}">${i + 1}</button>`
               )
               .join("")}
           </div>`
        : "";

    const evidenceHtml = fork.evidence
      ? `<details class="dc-evidence">
           <summary>Why this came up</summary>
           <div class="dc-evidence-body">${renderInlineCode(fork.evidence)}</div>
         </details>`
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

    const ruleHtml = fork.rule
      ? `<div class="dc-rule"><strong>Rule:</strong> ${renderInlineCode(fork.rule)}</div>`
      : "";

    const isLast = idx === forks.length - 1;
    const primaryLabel = isLast ? "Continue" : "Next";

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
          <button class="btn-primary" id="dc-continue">${primaryLabel}</button>
          <button class="btn-ghost" id="dc-dig">Dig deeper</button>
          <button class="btn-ghost" id="dc-pi">Let Pi decide</button>
        </div>
      </div>
    `;

    host.querySelectorAll("[data-dc-step]").forEach((b) =>
      b.addEventListener("click", () => {
        state.decisionStep = Number(b.dataset.dcStep);
        renderDecisionHost(state.forks);
      })
    );
    host.querySelectorAll("[data-dc-opt]").forEach((el) =>
      el.addEventListener("click", () => {
        state.decisionSelections[idx] = Number(el.dataset.dcOpt);
        renderDecisionHost(state.forks);
      })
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
    if (addDir) {
      addDir.addEventListener("change", (e) => {
        state.decisionAddToDir = e.target.checked;
      });
    }
    const backBtn = $("dc-back");
    if (backBtn) {
      backBtn.addEventListener("click", () => {
        state.decisionStep = Math.max(0, idx - 1);
        renderDecisionHost(state.forks);
      });
    }
    $("dc-continue").addEventListener("click", () => {
      if (!isLast) {
        state.decisionStep = idx + 1;
        renderDecisionHost(state.forks);
        return;
      }
      const answers = state.forks.map((f, i) => {
        const s = state.decisionSelections[i] ?? 0;
        const choice = s === -1 ? (state.decisionCustomText[i] || "").trim() : f.options[s]?.label || "";
        return { question: f.question, answer: choice };
      });
      post({ kind: "decision_continue", answers, add_to_direction: state.decisionAddToDir });
    });
    $("dc-dig").addEventListener("click", () => {
      post({ kind: "decision_dig_deeper", question: fork.question });
    });
    $("dc-pi").addEventListener("click", () => {
      post({ kind: "decision_let_pi_decide", questions: state.forks.map((f) => f.question) });
    });
  }

  // Public API invoked from Rust via evaluateJavaScript
  window.piApp = {
    applyState(p) {
      state.streaming = Boolean(p.streaming);
      $("workspace-name").textContent = p.workspace_name || "Pi-Max";

      // Threads sidebar
      const list = $("thread-list");
      const threads = p.threads || [];
      list.innerHTML = threads
        .map(
          (t) =>
            `<button class="thread-item ${t.id === p.active_session ? "active" : ""}" data-sid="${escapeHtml(t.id)}" title="${escapeHtml(t.title)}">${escapeHtml(t.title)}</button>`
        )
        .join("");
      list.querySelectorAll(".thread-item").forEach((btn) =>
        btn.addEventListener("click", () => post({ kind: "open_session", session_id: btn.dataset.sid }))
      );

      // Config pill & settings fields (only overwrite settings inputs when modal is closed)
      $("config-pill").textContent = p.config_label || "Not configured";
      if ($("settings-modal").classList.contains("hidden")) {
        $("settings-base-url").value = p.base_url || "";
        $("settings-model").value = p.model || "";
        $("settings-auto-commit").checked = p.auto_commit !== false;
        $("settings-key-hint").textContent = p.has_api_key ? "(key saved)" : "(optional for local)";
      }

      // Direction input (only overwrite when closed)
      if (!state.directionOpen && typeof p.direction === "string") {
        $("direction-input").value = p.direction;
      }

      // Streaming / Auto controls
      $("btn-cancel").classList.toggle("hidden", !state.streaming);
      $("btn-auto").classList.toggle("active", Boolean(p.auto_active));
      $("auto-banner").classList.toggle("hidden", !p.auto_active);
      if (p.auto_label) $("auto-banner-text").textContent = p.auto_label;

      // Status bar
      const statusText = p.status || "";
      $("status-bar").classList.toggle("hidden", !statusText);
      $("status-text").textContent = statusText;

      // Terminal
      $("terminal-status").textContent = p.terminal_status || "idle";
      if (typeof p.terminal_text === "string") {
        const scr = $("terminal-screen");
        scr.textContent = p.terminal_text;
        scr.scrollTop = scr.scrollHeight;
      }

      // Review changes
      if (p.review_updated) {
        renderReview(p.changes, p.review_error);
      }

      // Structured Decision Cards
      renderDecisionHost(p.decision_forks || []);
    },

    patchTranscript(rows) {
      const scroll = $("transcript-scroll");
      const nearBottom = scroll.scrollHeight - scroll.scrollTop - scroll.clientHeight < 64;
      const root = $("transcript");

      // Reconcile rows by stable index so open <details> stay untouched
      while (root.children.length > rows.length) {
        root.removeChild(root.lastElementChild);
      }
      rows.forEach((row, i) => {
        let el = root.children[i];
        if (!el || el.dataset.sig !== row.sig) {
          const next = document.createElement("div");
          next.className = "row " + row.kind;
          next.dataset.sig = row.sig;
          next.innerHTML = row.html;
          if (el) root.replaceChild(next, el);
          else root.appendChild(next);
        }
      });

      if (nearBottom) {
        scroll.scrollTop = scroll.scrollHeight;
      }
    },
  };
})();
