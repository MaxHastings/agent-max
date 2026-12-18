// Runs only under scripts/smoke-macos.py, in the app's WKWebView.
(async () => {
  const find = selector => document.querySelector(selector);
  const click = selector => find(selector).click();
  const wait = async (description, ready) => {
    const end = Date.now() + (description === "native attachment" ? 180000 : description.includes("proactive") ? 45000 : 12000);
    while (!ready()) {
      if (Date.now() > end) throw new Error(description);
      await new Promise(resolve => setTimeout(resolve, 50));
    }
  };
  const post = msg=>window.webkit.messageHandlers.pi.postMessage(JSON.stringify(msg));
  const capture = async name=>{
    if(!window.captureScreenshots)return;
    window.smokeSnapshots ||= {};post({kind:"smoke_snapshot",name});
    await wait("native snapshot "+name,()=>window.smokeSnapshots[name]!==undefined);
    if(!window.smokeSnapshots[name])throw new Error("Native snapshot failed: "+name);
  };
  const report = error => window.webkit.messageHandlers.pi.postMessage(
    JSON.stringify({ kind: "smoke_result", error }));
  try {
    await wait("provider", () => find("#config-pill").textContent === "smoke-builder");

    // Exercise the actual sidebar separator with pointer events in the WKWebView. The
    // host verifies the persisted JSON after a fresh process launch below.
    const sidebar = find("#sidebar");
    const divider = find("#sidebar-divider");
    const pointer = (type, x) => divider.dispatchEvent(new PointerEvent(type, {
      bubbles: true, cancelable: true, pointerId: 41, pointerType: "mouse", button: 0,
      buttons: type === "pointerup" ? 0 : 1, clientX: x, clientY: divider.getBoundingClientRect().top + 100,
    }));
    const drag = async (delta) => {
      const start = divider.getBoundingClientRect().left + divider.getBoundingClientRect().width / 2;
      pointer("pointerdown", start);
      pointer("pointermove", start + delta);
      pointer("pointerup", start + delta);
      await new Promise(resolve => setTimeout(resolve, 100));
    };
    const sidebarWidth = () => sidebar.getBoundingClientRect().width;
    const initialSidebarWidth = sidebarWidth();
    await drag(72);
    await wait("sidebar drag resize", () => Math.abs(sidebarWidth() - initialSidebarWidth - 72) < 2);
    if (find("#app").classList.contains("sidebar-resizing")) throw new Error("sidebar remained in drag state");
    await drag(-10000);
    await wait("sidebar minimum width", () => Math.abs(sidebarWidth() - 180) < 2);
    await drag(10000);
    await wait("sidebar maximum width", () => Math.abs(sidebarWidth() - 480) < 2);
    await drag(-160);
    await wait("sidebar chosen width", () => Math.abs(sidebarWidth() - 320) < 2);
    const chosenSidebarWidth = sidebarWidth();
    click("#btn-sidebar-collapse");
    await wait("sidebar collapse", () => find("#app").classList.contains("sidebar-collapsed") && Math.abs(sidebarWidth() - 44) < 2);
    if (getComputedStyle(find("#thread-list")).display !== "none" || getComputedStyle(find("#sidebar-strip-toggle")).display === "none") throw new Error("collapsed sidebar strip");
    click("#sidebar-strip-toggle");
    await wait("sidebar expand", () => !find("#app").classList.contains("sidebar-collapsed") && Math.abs(sidebarWidth() - chosenSidebarWidth) < 2);

    click("#btn-settings");
    if (find("#settings-model").value !== "smoke-builder") throw new Error("settings");
    await capture("settings");
    find("#settings-director").value = "Director";
    click("#btn-settings-save");
    click("#btn-attach");
    await wait("native attachment", () => find(".att-chip img"));
    const deskScreenshot=find(".att-chip img").src;
    if (window.manualImages) {
      find("#prompt-input").focus();
      await wait("native attachment", () => document.querySelectorAll(".att-chip").length === 3);
    } else {
      const data = new DataTransfer();
      const blob = await (await fetch(find(".att-chip img").src)).blob();
      data.items.add(new File([blob], "image.png", { type: "image/png" }));
      for (const type of ["paste", "drop"]) {
        const event = new Event(type, { bubbles: true, cancelable: true });
        Object.defineProperty(event, type === "paste" ? "clipboardData" : "dataTransfer", { value: data });
        find("#prompt-input").dispatchEvent(event);
      }
    }
    await wait("paste and drop", () => document.querySelectorAll(".att-chip").length === 3);
    find("#prompt-input").value = "Review sample.rs";
    click("#btn-send");
    await wait("active workspace and thread", () => find(".workspace-item .activity-dot") && find(".thread-item .activity-dot"));
    find("#prompt-input").value = "alpha draft";
    click('[data-ws-path$="/beta"]');
    await wait("background activity", () => find("#workspace-name").textContent === "beta" && find('[data-ws-path$="/alpha"] .activity-dot'));
    if (find("#prompt-input").value || find("#transcript").innerText.includes("Review sample")) throw new Error("workspace leak");
    find("#prompt-input").value = "Independent beta request";
    click("#btn-send");
    await wait("two concurrent workers", () => document.querySelectorAll(".workspace-item .activity-dot").length === 2);
    click("#btn-terminal");
    const shell = find("#terminal-screen");
    const key = key => shell.dispatchEvent(new KeyboardEvent("keydown", { key, bubbles: true }));
    await wait("shell", () => find("#terminal-status").textContent === "running");
    for (const ch of "touch concurrent.rs; printf 'pty-%s\\n' live") key(ch);
    key("Enter");
    await wait("interactive PTY", () => shell.textContent.includes("pty-live"));
    click("#btn-terminal-close");
    window.dispatchEvent(new Event("focus"));
    await wait("concurrent review", () => find("#review-feed").textContent.includes("concurrent.rs"));
    if (!find(".thread-item .activity-dot")) throw new Error("Review blocked by model");
    await wait("background notice", () => find(".workspace-notice")?.textContent === "Decision");
    click('[data-ws-path$="/alpha"]');
    await wait("restored draft", () => find("#prompt-input").value === "alpha draft");
    await wait("Decision Card", () => find("#decision-host .decision-card")?.innerText.includes("Which file"));
    click("#tab-review");
    await wait("review diff", () => find("#review-feed").innerText.includes("sample.rs"));
    if(!find("#review-feed").textContent.includes("Binary file added")||find("#review-feed").textContent.includes("IHDR"))throw new Error("Binary asset rendered as text diff");
    await capture("review");
    click("#tab-files");
    await wait("tree", () => find('[data-file-path="sample.rs"]'));
    click('[data-file-path="sample.rs"]');
    await wait("read file", () => find("#files-viewer-body").innerText.includes("fn sample"));
    await capture("files");
    click("#tab-chat");
    await wait("second worker completed", () => find('[data-ws-path$="/beta"] .workspace-notice'));
    const shortcut = key => document.dispatchEvent(new KeyboardEvent("keydown", { metaKey: true, key, bubbles: true }));
    if (!find("#branch").innerText || !find("#tokens").innerText.startsWith("321 / " + (65536).toLocaleString() + " tokens")) throw new Error("measured token indicator");
    if (!find("#tokens").innerText.includes("$0.000481") || !find("#tokens").title.includes("321 input, 80 output")) throw new Error("catalog cost indicator");
    find("#prompt-input").value = "Estimate this turn";
    find("#prompt-input").dispatchEvent(new Event("input"));
    if (find("#tokens").textContent.startsWith("~")) throw new Error("draft estimate leaked");
    click("#btn-send");
    await wait("unknown usage stream", () => find("#transcript").innerText.includes("Estimate this turn") && find("#tokens").textContent === "");
    await wait("unknown usage complete", () => find("#btn-cancel").classList.contains("hidden"));
    if (find("#tokens").textContent !== "") throw new Error("unknown usage must remain quiet");
    await wait("plain and Markdown links", () => [...document.querySelectorAll(".assistant-body")].some(body => body.querySelectorAll('[data-path="sample.rs"]').length === 2));
    click('.assistant-body [data-path="sample.rs"]');
    await wait("assistant file link", () => find("#files-viewer-body .syntax-keyword")?.innerText === "fn" && find("#tab-files.active"));
    // A shell edit bypasses model tools and the Files/Review bridge.
    click("#btn-terminal");
    await wait("alpha shell", () => find("#terminal-status").textContent === "running");
    for (const ch of "echo 'fn updated() {}' > sample.rs; touch added.rs; printf 'edit-%s\\n' done") key(ch);
    key("Enter");
    await wait("external edits", () => shell.textContent.includes("edit-done"));
    click("#btn-terminal-close");
    window.dispatchEvent(new Event("focus"));
    await wait("focus refresh file", () => find("#files-viewer-body").innerText.includes("fn updated"));
    await wait("focus refresh tree", () => find('[data-file-path="added.rs"]'));
    await wait("focus refresh diff", () => find("#review-feed").textContent.includes("fn updated"));
    for (const [k, tab] of [["1", "chat"], ["2", "review"], ["3", "files"]]) {
      shortcut(k);
      if (!find("#tab-" + tab + ".active")) throw new Error("shortcut " + k);
    }
    shortcut("k");
    find("#quick-input").value = "sample";
    find("#quick-input").dispatchEvent(new Event("input"));
    await wait("quick file", () => [...document.querySelectorAll("#quick-results button")].some(b => b.textContent.startsWith("File")));
    [...document.querySelectorAll("#quick-results button")].find(b => b.textContent.startsWith("File")).click();
    find("#prompt-input").value = "alpha draft";
    shortcut("n");
    await wait("new thread", () => find("#prompt-input").value === "" && document.querySelectorAll(".thread-row").length === 2);
    shortcut("k");
    find("#quick-input").value = "review sample";
    find("#quick-input").dispatchEvent(new Event("input"));
    click("#quick-results button");
    await wait("thread draft", () => find("#prompt-input").value === "alpha draft");

    // A real provider stream grows the transcript while the reader is scrolled up.
    // New deltas must preserve that reading position; returning to the bottom must
    // explicitly resume stickiness for subsequent deltas.
    find("#transcript-scroll").scrollTop = find("#transcript-scroll").scrollHeight;
    find("#transcript-scroll").dispatchEvent(new Event("scroll"));
    find("#prompt-input").value = "Long streaming scroll check";
    click("#btn-send");
    await wait("long stream started", () => !find("#btn-cancel").classList.contains("hidden") && find("#transcript").innerText.includes("Long streaming scroll check"));
    await wait("long stream overflow", () => {
      const scroll = find("#transcript-scroll");
      return scroll.scrollHeight > scroll.clientHeight + 100 && scroll.scrollHeight - scroll.scrollTop - scroll.clientHeight < 8;
    });
    const scroll = find("#transcript-scroll");
    scroll.scrollTop = Math.max(0, scroll.scrollHeight * 0.18);
    scroll.dispatchEvent(new Event("scroll"));
    const readingPosition = scroll.scrollTop;
    await wait("scrolled streaming delta", () => find("#transcript").innerText.includes("scroll-delta-20"));
    await new Promise(resolve => setTimeout(resolve, 150));
    if (Math.abs(sidebarWidth() - chosenSidebarWidth) > 2 || find("#app").classList.contains("sidebar-collapsed")) throw new Error("streaming repaint changed sidebar layout");
    if (Math.abs(scroll.scrollTop - readingPosition) > 2) throw new Error("stream snapped scrolled transcript to bottom");
    scroll.scrollTop = scroll.scrollHeight;
    scroll.dispatchEvent(new Event("scroll"));
    await wait("bottom streaming delta", () => find("#transcript").innerText.includes("scroll-delta-40"));
    await wait("resumed bottom sticking", () => scroll.scrollHeight - scroll.scrollTop - scroll.clientHeight < 8);
    await wait("long stream complete", () => find("#btn-cancel").classList.contains("hidden"));

    click(".thread-row.active .thread-rename");
    const editor = find(".thread-title");
    editor.value = "Renamed <sample>";
    editor.dispatchEvent(new KeyboardEvent("keydown", {key: "Enter", bubbles: true}));
    await wait("inline rename", () => find(".thread-row.active .thread-item")?.title === editor.value);
    const filter = find("#thread-filter");
    filter.value = "RENAMED";
    filter.dispatchEvent(new Event("input"));
    if (document.querySelectorAll(".thread-row:not(.hidden)").length !== 1 || find(".thread-row.active.hidden")) throw new Error("filter");
    filter.value = "";
    filter.dispatchEvent(new Event("input"));
    if (document.querySelectorAll(".thread-row:not(.hidden)").length !== 2) throw new Error("filter reset");
    click('[data-ws-path$="/beta"]');
    await wait("internal title fixtures", () => document.querySelectorAll(".thread-row").length === 11);
    const sidebarTitles = [...document.querySelectorAll(".thread-item")].map(button => button.title);
    window.webkit.messageHandlers.pi.postMessage(JSON.stringify({ kind: "smoke_titles", titles: sidebarTitles }));
    click('[data-ws-path$="/alpha"]');
    await wait("alpha restored", () => find("#workspace-name").textContent === "alpha" && document.querySelectorAll(".thread-row").length === 2);
    const internalTitles = sidebarTitles;
    const forbiddenTitle = /Build the next|Maintain this|auto direction loop|roadmap has no CURRENT|Given the same context|Inspect this interrupted|^Decisions:|^Roadmap decision:|^Dig deeper|^Choose the cleanest/;
    if (internalTitles.some(title => forbiddenTitle.test(title))) throw new Error("internal prompt leaked into thread title: " + internalTitles.join(" | "));
    for (const label of ["Build · next step", "Maintain · review", "Auto · direction loop", "Build · roadmap decision", "Suggest another step", "Recover · interrupted task", "Decision · follow-up", "Decision · roadmap", "Decision · dig deeper", "Decision · let agent decide"]) {
      if (!internalTitles.includes(label)) throw new Error("missing sanitized thread title: " + label);
    }
    click("#btn-settings");
    if (find("#settings-director").value !== "Director") throw new Error("director setting");
    click("#btn-settings-close");
    await wait("restored checkpoint", () => find("#recovery:not(.hidden)")?.innerText.includes("Recover sample"));
    click("#inspect-task");
    await wait("explicit transition", () => find("#advance-confirm")?.innerText.includes("Release"));
    click("#advance-confirm");
    await wait("approved transition", () => !find("#advance-confirm"));
    click("#dismiss-task");
    await wait("dismissed checkpoint", () => find("#recovery.hidden"));

    // The sidebar actions share their icon box, horizontal padding, and text metrics.
    const actionStyles = ["btn-new-session", "btn-quick", "btn-open-workspace", "btn-settings"].map(id => {
      const button = find("#" + id);
      const icon = button.querySelector(".icon");
      const label = button.querySelector(":scope > span:last-child");
      const buttonStyle = getComputedStyle(button);
      const iconStyle = getComputedStyle(icon);
      const labelStyle = getComputedStyle(label);
      return {
        id,
        padding: buttonStyle.padding,
        iconWidth: iconStyle.width,
        iconLeft: icon.getBoundingClientRect().left,
        labelLeft: label.getBoundingClientRect().left,
        iconTop: icon.getBoundingClientRect().top,
        labelTop: label.getBoundingClientRect().top,
        lineHeight: labelStyle.lineHeight,
      };
    });
    const first = actionStyles[0];
    for (const style of actionStyles) {
      if (style.padding !== first.padding || style.iconWidth !== first.iconWidth ||
          Math.abs(style.iconLeft - first.iconLeft) > 0.5 || Math.abs(style.labelLeft - first.labelLeft) > 0.5 ||
          Math.abs(style.iconTop - style.labelTop) > 1 || style.lineHeight !== first.lineHeight) {
        throw new Error("sidebar action alignment: " + JSON.stringify(actionStyles));
      }
    }

    // Exercise Direction through the actual drawer and Save button, not a bridge
    // shortcut. The host asserts the exact authoritative bytes after this script.
    click("#btn-direction");
    await wait("direction drawer", () => !find("#direction-bar").classList.contains("hidden"));
    if (!find("#direction-file-label").textContent.includes("PROJECT_DIRECTION.md")) throw new Error("direction label");
    let direction = find("#direction-input").value;
    direction = direction.replace("Sample", "Sample polished").replace("### Milestone 3 (UPCOMING): Obsolete\n", "");
    find("#direction-input").value = direction;
    click("#btn-direction-save");
    await wait("direction saved", () => find("#direction-bar").classList.contains("hidden") && find("#status-text").textContent.includes("Direction saved to PROJECT_DIRECTION.md"));
    click("#btn-direction");
    await wait("saved roadmap", () => find("#direction-input").value.includes("Sample polished") && !find("#direction-input").value.includes("Obsolete") && find("#milestones-list").textContent.includes("Sample polished"));
    const doneRow = find(".milestone-row.done");
    if (!doneRow || doneRow.dataset.collapsed !== "true") throw new Error("DONE milestone is not marked collapsed");
    const doneCriteria = doneRow.querySelector(".milestone-criteria");
    if (!doneCriteria || !doneCriteria.classList.contains("hidden") || getComputedStyle(doneCriteria).display !== "none") {
      throw new Error("DONE milestone criteria remain expanded");
    }
    const collapsedHeight = doneRow.getBoundingClientRect().height;
    doneRow.querySelector(".milestone-toggle").click();
    if (doneCriteria.classList.contains("hidden") || getComputedStyle(doneCriteria).display === "none" || doneRow.getBoundingClientRect().height <= collapsedHeight) throw new Error("completed milestone does not expand");
    doneRow.querySelector(".milestone-toggle").click();
    if (!doneCriteria.classList.contains("hidden")) throw new Error("completed milestone does not collapse");
    click("#btn-direction-close");

    // A reload must be cancelled by the native navigation policy, leaving this
    // same live document and its state intact rather than a white WKWebView.
    const liveMarker = "direction-smoke-live";
    window[liveMarker] = true;
    location.reload();
    await new Promise(resolve => setTimeout(resolve, 300));
    if (!window[liveMarker] || !find("#app") || !find("#direction-input")) throw new Error("white screen or navigation");
    click("#tab-files");
    await wait("files after reload", () => find("#files-list").textContent.includes("sample.rs"));
    click("#tab-review");
    await wait("review after reload", () => find("#review-feed").textContent.includes("sample.rs"));
    click("#tab-chat");

    click('[data-ws-path$="/beta"]');
    await wait("legacy workspace", () => find("#workspace-name").textContent === "beta");
    click("#btn-direction");
    await wait("legacy fallback", () => find("#direction-input").value.includes("Legacy roadmap") && find("#direction-source-status").textContent.includes("read-only"));
    find("#direction-input").value = find("#direction-input").value.replace("Legacy roadmap", "Legacy polished");
    click("#btn-direction-save");
    await wait("legacy promoted", () => find("#status-text").textContent.includes("PROJECT_DIRECTION.md") && find("#direction-file-label").textContent.includes("PROJECT_DIRECTION.md"));
    click("#btn-direction-close");
    const oldThreads = document.querySelectorAll(".thread-row").length;
    find("#prompt-input").value = "Finish while new thread waits";
    click("#btn-send");
    await wait("turn before new thread", () => !find("#btn-cancel").classList.contains("hidden"));
    shortcut("n");
    await wait("new thread queued", () => find("#status-text").textContent.includes("New thread will open"));
    await wait("queued new thread completes", () => document.querySelectorAll(".thread-row").length === oldThreads + 1 && find("#transcript").innerText === "");
    click("#btn-new-session");
    await wait("new thread after completion", () => document.querySelectorAll(".thread-row").length === oldThreads + 2);
    click('[data-ws-path$="/gamma"]');
    await wait("gamma workspace", () => find("#workspace-name").textContent === "gamma" && find("#config-pill").textContent === "smoke-builder");
    click("#btn-settings");
    find("#settings-director").value = "Director";
    click("#btn-settings-save");
    click("#btn-build");
    await wait("bootstrap decision", () => find("#decision-host .decision-card")?.innerText.includes("Which platform"));
    click("#dc-continue");
    await wait("complete roadmap proposal", () => find(".proposal .decision-card")?.innerText.includes("Approve project direction"));
    await wait("roadmap proposal completes", () => find("#btn-cancel").classList.contains("hidden"));
    if(!find(".proposal .roadmap-preview")?.textContent.includes("\n## Verify Command\ncargo test"))throw new Error("Roadmap preview hid exact verification");
    click('.proposal [data-action="accept"]');
    await wait("approved bootstrap written", () => find("#status-text").textContent.includes("Approved roadmap saved"));
    click("#btn-direction");
    await wait("bootstrap visible", () => find("#direction-input").value.includes("## Goal") && find("#direction-input").value.includes("## Verify Command") && find("#direction-input").value.includes("## Milestones"));
    if(find("#direction-input").scrollTop>2)throw new Error("Direction opened below the goal");
    await capture("workspace");
    post({kind:"smoke_resize"});
    await wait("narrow workspace",()=>window.innerWidth<=800);
    if(find("#btn-direction").getBoundingClientRect().right>window.innerWidth||find("#btn-send").getBoundingClientRect().right>window.innerWidth)throw new Error("narrow workspace controls overflow");
    post({kind:"smoke_resize",wide:true});
    await wait("restore wide workspace",()=>window.innerWidth>800);
    click("#btn-direction-close");
    click("#btn-maintain");
    await wait("maintain after bootstrap", () => !find("#btn-cancel").classList.contains("hidden"));
    await wait("maintain completes", () => find("#btn-cancel").classList.contains("hidden"));
    shortcut("0");
    await wait("Desk pinned", () => find("#btn-desk.active") && find("#workspace-name").textContent === "Desk" && find("#config-pill").textContent === "smoke-director");
    for (const id of ["tab-review","tab-files","btn-direction","btn-build","btn-maintain","btn-auto"]) {
      if (getComputedStyle(find("#" + id)).display !== "none") throw new Error("Desk repo chrome visible: " + id);
    }
    if (getComputedStyle(find("#btn-attach")).display === "none" || getComputedStyle(find("#btn-terminal")).display === "none") throw new Error("Desk lost attachments or Terminal");
    find("#prompt-input").value = "Recommend beta direction";
    click("#btn-send");
    await wait("Desk direction proposal", () => find(".desk-proposal .desk-action-title")?.textContent.includes("Update project direction"));
    await wait("Desk proposal completes", () => find("#btn-cancel").classList.contains("hidden"));
    if (find("#transcript").textContent.includes("Observed Desk workspace status")) throw new Error("Desk leaked context into user transcript");
    click('.desk-proposal [data-action="desk-approve"]');
    await wait("Desk direction approved", () => find(".desk-proposal .dc-resolved")?.textContent.includes("Direction saved")&&find("#btn-cancel").classList.contains("hidden")&&!find("#btn-send").disabled);
    find("#prompt-input").value = "Dispatch beta Maintain";
    click("#btn-send");
    await wait("Desk dispatch proposal", () => document.querySelectorAll(".desk-proposal").length === 2 && find('.desk-proposal [data-action="desk-approve"]'));
    await wait("Desk dispatch proposal completes", () => find("#btn-cancel").classList.contains("hidden"));
    click('.desk-proposal [data-action="desk-approve"]');
    await wait("background dispatch while in Desk", () => find("#workspace-name").textContent === "Desk" && find('[data-ws-path$="/beta"] .activity-dot'));
    await wait("dispatch receipt", () => [...document.querySelectorAll(".desk-proposal .dc-resolved")].some(el => el.textContent.includes("Dispatched Maintain"))&&find("#btn-cancel").classList.contains("hidden")&&!find("#btn-send").disabled);
    await wait("dispatched worker completes", () => !find('[data-ws-path$="/beta"] .activity-dot'));
    click('[data-ws-path$="/beta"]');
    await wait("dispatched worker visible", () => find("#workspace-name").textContent === "beta" && find("#transcript").textContent.includes("Maintain"));
    shortcut("0");
    await wait("Desk persisted transcript", () => find("#workspace-name").textContent === "Desk" && document.querySelectorAll(".desk-proposal .dc-resolved").length === 2);
    click("#btn-settings");
    await wait("Desk policy", () => !find("#desk-policy-section").classList.contains("hidden"));
    find("#desk-review-enabled").checked = true;
    find("#desk-review-interval").value = "60";
    click("#btn-settings-save");
    await wait("proactive first review", () => document.querySelectorAll(".desk-proposal").length===3 && find("#btn-cancel").classList.contains("hidden"));
    if (find('[data-ws-path$="/gamma"] .activity-dot')) throw new Error("unapproved proactive dispatch");
    if (!find('.desk-proposal [data-action="desk-approve"]')) throw new Error("unapproved review card missing");
    click("#btn-settings");
    const betaGrant = [...document.querySelectorAll(".desk-grant")].find(row=>row._scope.workspace.endsWith("/beta"));
    betaGrant.querySelector('[data-grant="maintain"]').checked=true;
    click("#btn-settings-save");
    click('[data-ws-path$="/beta"]');
    await wait("Beta direction edit",()=>find("#workspace-name").textContent==="beta");
    click("#btn-direction");
    await wait("Beta direction opened",()=>find("#direction-input").value.includes("Clean up beta safely."));
    find("#direction-input").value += "\nA changed priority for proactive review.";
    click("#btn-direction-save");
    await wait("Beta direction actually saved",()=>find("#status-text").textContent.includes("Direction saved"));
    click("#btn-direction-close");
    await wait("proactive standing dispatch",()=>find("#workspace-name").textContent==="beta" && find('[data-ws-path$="/beta"] .activity-dot'));
    await wait("proactive standing dispatch completed",()=>!find('[data-ws-path$="/beta"] .activity-dot'));
    shortcut("0");
    await wait("proactive standing receipt",()=>find("#workspace-name").textContent==="Desk" && [...document.querySelectorAll(".desk-proposal .dc-resolved")].some(row=>row.textContent.includes("standing permission")));
    const totalDeskThreads=document.querySelectorAll(".thread-row").length;
    shortcut("n");
    await wait("new Desk thread",()=>document.querySelectorAll(".thread-row").length===totalDeskThreads+1&&find("#transcript").textContent==="");
    if(find("#desk-empty").classList.contains("hidden"))throw new Error("Desk first impression missing");
    find("#prompt-input").value="Learn from beta history";
    click("#btn-send");
    await wait("durable Desk history in a fresh thread",()=>find("#transcript").textContent.includes("Beta history is grounded")&&find("#btn-cancel").classList.contains("hidden"));
    find("#prompt-input").value="Maintain beta reconnect problems";
    click("#btn-send");
    await wait("direct authorized review",()=>find("#transcript").textContent.includes("You can keep chatting here"));
    if(find('#transcript .desk-proposal [data-action="desk-approve"]'))throw new Error("direct read-only instruction required redundant approval");
    await wait("direct worker done",()=>!find('[data-ws-path$="/beta"] .activity-dot'));
    window.piApp.attachImages([deskScreenshot]);
    await wait("Desk screenshot attachment",()=>find(".att-chip img"));
    find("#prompt-input").value="What do you think of this layout?";
    click("#btn-send");
    await wait("casual screenshot critique in Desk",()=>find("#transcript").textContent.includes("Give the primary action more room")&&find("#btn-cancel").classList.contains("hidden"));
    await capture("desk");
    post({kind:"smoke_resize"});
    await wait("narrow packaged window",()=>window.innerWidth<=800);
    const sendRect=find("#btn-send").getBoundingClientRect();
    if(sendRect.right>window.innerWidth||sendRect.left<0||document.body.scrollWidth>window.innerWidth)throw new Error("narrow composition overflows");
    await capture("narrow");
    // Keep the chosen expanded width for the persistence fixture; collapse only after all
    // other smoke interactions have finished.
    click("#btn-sidebar-collapse");
    await wait("sidebar collapsed for persistence", () => find("#app").classList.contains("sidebar-collapsed") && Math.abs(sidebarWidth() - 44) < 2);
    report("");
  } catch (error) {
    report(String(error) + " " + error.stack);
  }
})();
