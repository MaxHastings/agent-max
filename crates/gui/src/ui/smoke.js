// Runs only under scripts/smoke-macos.py, in the app's WKWebView.
(async () => {
  const find = selector => document.querySelector(selector);
  const click = selector => find(selector).click();
  const wait = async (description, ready) => {
    const end = Date.now() + (description === "native attachment" ? 180000 : 12000);
    while (!ready()) {
      if (Date.now() > end) throw new Error(description);
      await new Promise(resolve => setTimeout(resolve, 50));
    }
  };
  const report = error => window.webkit.messageHandlers.pi.postMessage(
    JSON.stringify({ kind: "smoke_result", error }));
  try {
    await wait("provider", () => find("#config-pill").textContent === "smoke-builder");
    click("#btn-settings");
    if (find("#settings-model").value !== "smoke-builder") throw new Error("settings");
    find("#settings-director").value = "smoke-director";
    click("#btn-settings-save");
    click("#btn-attach");
    await wait("native attachment", () => find(".att-chip img"));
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
    click("#tab-files");
    await wait("tree", () => find('[data-file-path="sample.rs"]'));
    click('[data-file-path="sample.rs"]');
    await wait("read file", () => find("#files-viewer-body").innerText.includes("fn sample"));
    click("#tab-chat");
    await wait("second worker completed", () => find('[data-ws-path$="/beta"] .workspace-notice'));
    const shortcut = key => document.dispatchEvent(new KeyboardEvent("keydown", { metaKey: true, key, bubbles: true }));
    if (!find("#branch").innerText || !find("#tokens").innerText.includes("321 / " + (65536).toLocaleString() + " tokens")) throw new Error("indicators");
    await wait("plain and Markdown links", () => document.querySelectorAll('.assistant-body [data-path="sample.rs"]').length === 2);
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
    shortcut("n");
    await wait("new thread", () => find("#prompt-input").value === "" && document.querySelectorAll(".thread-row").length === 2);
    shortcut("k");
    find("#quick-input").value = "review sample";
    find("#quick-input").dispatchEvent(new Event("input"));
    click("#quick-results button");
    await wait("thread draft", () => find("#prompt-input").value === "alpha draft");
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
    click("#btn-settings");
    if (find("#settings-director").value !== "smoke-director") throw new Error("director setting");
    click("#btn-settings-close");
    await wait("restored checkpoint", () => find("#recovery:not(.hidden)")?.innerText.includes("Recover sample"));
    click("#inspect-task");
    await wait("explicit transition", () => find("#advance-confirm")?.innerText.includes("Release"));
    click("#advance-confirm");
    await wait("approved transition", () => !find("#advance-confirm"));
    click("#dismiss-task");
    await wait("dismissed checkpoint", () => find("#recovery.hidden"));
    report("");
  } catch (error) {
    report(String(error) + " " + error.stack);
  }
})();
