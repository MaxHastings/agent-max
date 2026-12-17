// Runs only under scripts/smoke-macos.py, in the app's WKWebView.
(async () => {
  const find = selector => document.querySelector(selector);
  const click = selector => find(selector).click();
  const wait = async (description, ready) => {
    const end = Date.now() + 12000;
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
    click("#btn-settings-save");
    click("#btn-attach");
    await wait("native attachment", () => find(".att-chip img"));
    const data = new DataTransfer();
    const blob = await (await fetch(find(".att-chip img").src)).blob();
    data.items.add(new File([blob], "image.png", { type: "image/png" }));
    for (const type of ["paste", "drop"]) {
      const event = new Event(type, { bubbles: true, cancelable: true });
      Object.defineProperty(event, type === "paste" ? "clipboardData" : "dataTransfer", { value: data });
      find("#prompt-input").dispatchEvent(event);
    }
    await wait("paste and drop", () => document.querySelectorAll(".att-chip").length === 3);
    find("#prompt-input").value = "Review sample.rs";
    click("#btn-send");
    await wait("Decision Card", () => find(".decision-card")?.innerText.includes("Which file"));
    click("#tab-review");
    await wait("review diff", () => find("#review-feed").innerText.includes("sample.rs"));
    click("#tab-files");
    await wait("tree", () => find('[data-file-path="sample.rs"]'));
    click('[data-file-path="sample.rs"]');
    await wait("read file", () => find("#files-viewer-body").innerText.includes("fn sample"));
    click("#tab-chat");
    report("");
  } catch (error) {
    report(String(error) + " " + error.stack);
  }
})();
