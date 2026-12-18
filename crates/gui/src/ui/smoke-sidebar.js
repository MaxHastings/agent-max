// Runs on the second isolated launch in scripts/smoke-macos.py.
// The host writes the expected geometry from the first process's persisted JSON.
(async () => {
  const find = selector => document.querySelector(selector);
  const report = error => window.webkit.messageHandlers.pi.postMessage(
    JSON.stringify({ kind: "smoke_result", error }));
  try {
    const expected = JSON.parse(window.sidebarPersistenceExpected);
    const sidebar = find("#sidebar");
    const end = Date.now() + 12000;
    while (sidebar.getBoundingClientRect().width !== 44 && Date.now() < end) {
      await new Promise(resolve => setTimeout(resolve, 50));
    }
    if (Math.abs(sidebar.getBoundingClientRect().width - 44) > 1) throw new Error("sidebar collapsed state was not restored");
    if (!find("#app").classList.contains("sidebar-collapsed")) throw new Error("sidebar collapsed class was not restored");
    if (!find("#sidebar-strip-toggle") || getComputedStyle(find("#sidebar-strip-toggle")).display === "none") throw new Error("restored sidebar has no expand control");
    if (getComputedStyle(find("#thread-list")).display !== "none") throw new Error("collapsed sidebar content is visible");
    if (expected.width !== 320) throw new Error("unexpected persisted width fixture: " + expected.width);
    window.webkit.messageHandlers.pi.postMessage(JSON.stringify({
      kind: "sidebar_persistence_result", width: expected.width, collapsed: true,
    }));
    report("");
  } catch (error) {
    report(String(error) + " " + error.stack);
  }
})();
