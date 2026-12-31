// Run against the same HTML/CSS/JS bundled into the native WebView. No saved user data or provider.
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const { chromium } = require(process.env.PLAYWRIGHT_MODULE || "playwright");
const dir = path.resolve(__dirname, "../crates/gui/src/ui");
const read = name => fs.readFileSync(path.join(dir, name), "utf8");
const shell = read("index.html")
  .replace("/*__STYLES__*/", () => read("styles.css"))
  .replace("/*__SCRIPT__*/", () => read("app.js"))
  .replace("<head>", '<head><script>window.events=[];window.webkit={messageHandlers:{pi:{postMessage(m){events.push(JSON.parse(m))}}}};</script>');
const fixtures = {
  workspace_path: "/fixture", workspace_name: "A deliberately long workspace name",
  active_session: "old", threads: [], recent_workspaces: Array.from({length: 22}, (_, i) => ({
    path: "/fixture/" + i, name: "Workspace " + i + " with a long descriptive name"
  })),
  review_updated: true, changes: Array.from({length: 12}, (_, i) => ({
    path: "src/a/very/long/folder/name/" + i + ".rs", status: "M", staged: false,
    diff: "@@ -1 +1 @@\n-old\n+new\n" + "    a very long diff line ".repeat(40)
  }))
};
(async () => {
  const browser = await chromium.launch({channel: process.env.CHROME_CHANNEL || "chrome"});
  try {
    for (const viewport of [{width: 1180,height: 780},{width: 820,height:560},{width:1500,height:900}]) {
      const page = await browser.newPage({viewport, reducedMotion: "reduce"});
      const errors = [];
      page.on("pageerror", error => errors.push(error.message));
      await page.setContent(shell);
      await page.evaluate(fixture => {
        window.piApp.loadDraftText([[JSON.stringify([fixture.workspace_path, fixture.active_session]), "Recovered from disk"]]);
        window.piApp.applyState(fixture);
      }, fixtures);
      assert.equal(await page.locator("#prompt-input").inputValue(), "Recovered from disk");
      const list = await page.locator("#workspace-list").evaluate(element => ({
        height: element.clientHeight, scrollHeight: element.scrollHeight,
        ownScroll: getComputedStyle(element).overflowY, count: element.children.length
      }));
      assert.equal(list.count, 22);
      assert.ok(list.height > 132);
      assert.equal(list.height, list.scrollHeight);
      assert.equal(list.ownScroll, "visible");
      const splitter = await page.locator("#sidebar-divider").boundingBox();
      assert.ok(splitter.width >= 12);
      await page.mouse.move(splitter.x + splitter.width/2, splitter.y+150);
      await page.mouse.down();
      await page.mouse.move(splitter.x+83, splitter.y+150, {steps:5});
      await page.mouse.up();
      assert.ok((await page.locator("#sidebar").boundingBox()).width > 300);
      assert.ok(await page.evaluate(() => events.some(e => e.kind === "save_sidebar_layout" && e.width > 300)));
      await page.locator("#sidebar-divider").focus();
      await page.keyboard.press("Home");
      assert.equal((await page.locator("#sidebar").boundingBox()).width, 180);
      const input = page.locator("#prompt-input");
      await input.fill("Draft one");
      const short = (await input.boundingBox()).height;
      await input.fill("Draft one\n".repeat(12));
      assert.ok((await input.boundingBox()).height > short);
      await page.evaluate(fixture => window.piApp.applyState({...fixture, active_session:"new"}), fixtures);
      assert.equal(await input.inputValue(), "");
      await page.evaluate(fixture => window.piApp.applyState(fixture), fixtures);
      assert.equal(await input.inputValue(), "Draft one\n".repeat(12));
      await page.waitForFunction(() => events.some(e => e.kind === "save_composer_drafts" && e.entries.some(([,text]) => text.startsWith("Draft one"))));
      await input.focus();
      const encoded = Array.from({length: 36}, (_, i) => ({kind:"assistant",sig:"msg-"+i, html:"<p>Message "+i+"</p>"}));
      await page.evaluate(rows => window.piApp.patchTranscript(rows), encoded);
      await page.locator("#transcript-scroll").evaluate(el => { el.scrollTop=35; el.dispatchEvent(new Event("scroll")); });
      await page.evaluate(() => {
        window.firstStableRow = document.querySelector("#transcript").children[0];
        window.piApp.patchTranscriptDelta(36,37,[{kind:"assistant",sig:"new",html:"<p>New streamed text</p>"}]);
      });
      assert.equal(await page.locator("#transcript > .row").count(), 37);
      assert.equal(await page.evaluate(() => document.querySelector("#transcript").children[0] === window.firstStableRow), true);
      await page.evaluate(() => window.piApp.patchTranscriptDelta(36,37,[{kind:"assistant",sig:"new",html:"<p>Now streamed text</p>"}]));
      assert.equal(await page.locator("#transcript > .row").last().textContent(), "Now streamed text");
      await page.evaluate(() => window.piApp.patchTranscriptDelta(36,36,[]));
      assert.equal(await page.locator("#transcript > .row").count(), 36);
      await page.evaluate(() => window.piApp.patchTranscriptDelta(36,37,[{kind:"assistant",sig:"new",html:"<p>New streamed text</p>"}]));
      assert.equal(await page.locator("#transcript-scroll").evaluate(el => el.scrollTop), 35);
      assert.equal(await page.evaluate(() => document.activeElement.id), "prompt-input");
      await page.locator("#btn-jump-latest").click();
      assert.ok(await page.locator("#transcript-scroll").evaluate(el => el.scrollHeight-el.clientHeight-el.scrollTop<=2));
      await input.evaluate(box => box.dispatchEvent(new KeyboardEvent("keydown", {key:"Enter", isComposing:true, bubbles:true})));
      assert.ok(!await page.evaluate(() => events.some(e => e.kind === "send")));
      await page.locator("#tab-chat").press("ArrowRight");
      assert.equal(await page.locator("#tab-review").getAttribute("aria-selected"), "true");
      await page.locator('[data-jump-review="11"]').click();
      assert.equal(await page.evaluate(() => document.activeElement.dataset.toggleCard), "11");
      await page.keyboard.press("Enter");
      assert.equal(await page.locator('[data-toggle-card="11"]').getAttribute("aria-expanded"), "false");
      await page.locator("#tab-review").press("ArrowRight");
      assert.equal(await page.locator("#tab-files").getAttribute("aria-selected"), "true");
      assert.equal(await page.evaluate(() => document.documentElement.scrollWidth), viewport.width);
      await page.locator("#btn-settings").focus();
      await page.keyboard.press("Enter");
      assert.equal(await page.evaluate(() => document.querySelector("#app").inert), true);
      assert.equal(await page.evaluate(() => document.activeElement.id), "settings-base-url");
      await page.locator("#btn-settings-save").focus();
      await page.keyboard.press("Tab");
      assert.equal(await page.evaluate(() => document.activeElement.id), "btn-settings-close");
      await page.keyboard.press("Escape");
      assert.equal(await page.evaluate(() => document.activeElement.id), "btn-settings");
      assert.deepEqual(errors, []);
      console.log(`PASS ${viewport.width}×${viewport.height}: navigation, resize, drafts, IME, diff navigation and modal focus`);
      if (process.env.SCREENSHOTS) {
        await page.locator("#tab-review").click();
        await page.screenshot({path: String(process.env.SCREENSHOTS)+"/review-"+viewport.width+".png"});
        await page.locator("#tab-chat").click();
        await page.screenshot({path: String(process.env.SCREENSHOTS)+"/chat-"+viewport.width+".png"});
        await page.locator("#btn-settings").click();
        await page.screenshot({path: String(process.env.SCREENSHOTS)+"/settings-"+viewport.width+".png"});
      }
      await page.close();
    }
  } finally { await browser.close(); }
})().catch(error => { console.error(error); process.exit(1); });
