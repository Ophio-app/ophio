// SPDX-License-Identifier: Apache-2.0
// Run against the headless simulated client. No real desktop or microphone is used.
import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { mkdir } from "node:fs/promises";
import { join } from "node:path";
import { chromium } from "playwright";

const base = process.argv[2] ?? "http://127.0.0.1:5804";
const screenshots = process.argv[3];
const browser = await chromium.launch({ headless: true });
const page = await browser.newPage({
  viewport: { width: 390, height: 844 },
  colorScheme: "dark",
  reducedMotion: "reduce",
});
const shot = async (name) => {
  if (!screenshots) return;
  await mkdir(screenshots, { recursive: true });
  await page.waitForFunction(
    () => document.documentElement.dataset.theme === "dark",
  );
  await page.evaluate(() => document.fonts.ready.then(() => undefined));
  await page.screenshot({
    path: join(screenshots, `${name}.png`),
    animations: "disabled",
  });
};
page.setDefaultTimeout(12000);
const errors = [];
page.on("pageerror", (e) => errors.push(String(e)));
page.on("console", (e) => {
  if (e.type() === "error") errors.push(e.text());
});
const button = (name) => page.getByRole("button", { name, exact: true });
try {
  await page.goto(base, { waitUntil: "networkidle" });
  const id = await page.evaluate(async () => {
    localStorage.clear();
    const { seedAnnotation } = await import("/src/dev/sim/annotate.ts");
    const { UiStore } = await import("/src/app/ui.ts");
    const id = await seedAnnotation(window.__sim.host, "empty");
    const ui = new UiStore("sim-studio");
    ui.selectProject(window.__sim.host.projects[0].project_id);
    ui.push({ screen: "annotate", annotationId: id });
    return id;
  });
  await page.waitForTimeout(450);
  await page.reload({ waitUntil: "networkidle" });
  await page.waitForTimeout(900);
  await page.evaluate(() => {
    window.__u4Input = 0;
    window.__u4Mic = 0;
    const host = window.__sim.host,
      original = host.handleInput.bind(host);
    host.handleInput = (...args) => {
      window.__u4Input++;
      return original(...args);
    };
    navigator.mediaDevices.getUserMedia = async () => {
      window.__u4Mic++;
      throw new Error("Unexpected microphone request");
    };
  });
  const draft = () =>
    page.evaluate(
      (id) => JSON.parse(localStorage.getItem("annotations.sim-studio"))[id],
      id,
    );
  await button("Add source").click();
  await button("Capture the computer").click();
  await page
    .locator("#an-capture-targets")
    .getByRole("button", { name: /DP-1/ })
    .click();
  await page.locator(".an-canvas image").waitFor();
  await button("Box").click();
  for (let n = 0; n < 3; n++) {
    await page.locator(".an-canvas").scrollIntoViewIfNeeded();
    const r = await page.locator(".an-canvas image").boundingBox();
    assert.ok(r);
    await page.mouse.move(
      r.x + r.width * (0.1 + n * 0.22),
      r.y + r.height * 0.25,
    );
    await page.mouse.down();
    await page.mouse.move(
      r.x + r.width * (0.24 + n * 0.22),
      r.y + r.height * 0.55,
      { steps: 8 },
    );
    await page.mouse.up();
  }
  const original = await draft();
  assert.deepEqual(
    original.marks.map((m) => m.label),
    ["A", "B", "C"],
  );
  assert.ok(original.sources[0].artifactId);
  assert.equal(original.sources[0].sha256.length, 64);
  // The view keys are for keyboards: hidden until focused.
  await button("Zoom in").focus();
  await page.keyboard.press("Enter");
  await button("Pan right").focus();
  await page.keyboard.press("Enter");
  await page.setViewportSize({ width: 800, height: 360 });
  await page.getByRole("button", { name: /^Fit picture/ }).click();
  const rotated = await draft();
  assert.deepEqual(rotated.sources, original.sources);
  assert.deepEqual(rotated.marks, original.marks);
  await page.setViewportSize({ width: 390, height: 844 });
  await page
    .getByLabel("What should change?", { exact: true })
    .fill("Give these more breathing room");
  // C, the mark just drawn, is already what the comment is about.
  await button("Target A").click();
  assert.equal(
    await page.evaluate(() => document.activeElement?.tagName),
    "TEXTAREA",
  );
  await button("Add comment").click();
  await page
    .getByLabel("What should change?", { exact: true })
    .fill("Increase contrast");
  // The targets carry over to the next comment until changed.
  await button("Target A").click();
  await button("Target C").click();
  await button("Target B").click();
  await button("Add comment").click();
  await button("Done typing").click();
  const linked = await draft();
  assert.deepEqual(
    linked.comments.map((c) => [...c.mark_ids].sort()),
    [
      [original.marks[0].mark_id, original.marks[2].mark_id].sort(),
      [original.marks[1].mark_id],
    ],
  );
  // The mark list is in the Draft sheet.
  await page.locator(".an-draft").click();
  const markDraft = page.getByRole("dialog");
  await markDraft
    .getByRole("button", { name: "Delete B", exact: true })
    .click();
  await markDraft
    .getByText("These comments will go as general comments:", { exact: true })
    .waitFor();
  await button("Delete mark B").click();
  const deleted = await draft();
  assert.equal(deleted.marks.find((m) => m.label === "B")?.deleted, true);
  assert.equal(deleted.comments[1].text, "Increase contrast");
  await page.locator(".an-draft").click();
  await page
    .getByRole("dialog")
    .getByText("Increase contrast", { exact: true })
    .waitFor();
  assert.equal(
    await page
      .getByRole("dialog")
      .getByText(/unresolved/i)
      .count(),
    0,
  );
  await page.keyboard.press("Escape");
  await button("Undo").click();
  assert.deepEqual((await draft()).marks, original.marks);
  assert.deepEqual((await draft()).comments, linked.comments);
  assert.deepEqual(
    await page.evaluate(() => [window.__u4Input, window.__u4Mic]),
    [0, 0],
  );
  console.log(
    "ok drawing, rotation, local pan/zoom, typed many-to-many links, no remote input or microphone, delete/undo",
  );

  await page
    .getByLabel("What should change?", { exact: true })
    .fill("Unsent text survives");
  await page.evaluate(() => window.__sim.offline());
  await page.reload({ waitUntil: "networkidle" });
  await page.waitForTimeout(700);
  assert.equal((await draft()).composer.text, "Unsent text survives");
  assert.deepEqual(
    (await draft()).sources,
    JSON.parse(JSON.stringify(original.sources)),
  );
  assert.deepEqual((await draft()).comments, linked.comments);
  console.log("ok IndexedDB source and draft recovery after reload");

  const derived = await page.evaluate(async (id) => {
    const { annotationStore, blobs, toBundle } = await import(
      "/src/state/annotations.ts"
    );
    const { deriveStill } = await import("/src/screens/annotate/sources.ts");
    const store = annotationStore("sim-studio"),
      source = store.get()[id].sources[0];
    store.update(id, (d) => ({
      ...d,
      marks: [],
      comments: [],
      composer: undefined,
    }));
    const redacted = await deriveStill(store, id, source, {
      kind: "redact",
      regions: [{ x: 0.2, y: 0.2, w: 0.2, h: 0.2 }],
    });
    const bitmap = await createImageBitmap(await blobs.get(redacted.blobKey));
    const canvas = document.createElement("canvas");
    canvas.width = bitmap.width;
    canvas.height = bitmap.height;
    const ctx = canvas.getContext("2d");
    ctx.drawImage(bitmap, 0, 0);
    const pixel = [
      ...ctx.getImageData(
        Math.floor(bitmap.width * 0.3),
        Math.floor(bitmap.height * 0.3),
        1,
        1,
      ).data,
    ];
    bitmap.close();
    store.record(id, (d) => ({
      ...d,
      sources: d.sources.map((s) =>
        s.key === redacted.key
          ? { ...s, artifactId: "verified-test-artifact" }
          : s,
      ),
    }));
    const bundle = await toBundle({}, store, id);
    const cropped = await deriveStill(store, id, redacted, {
      kind: "crop",
      x: 0.1,
      y: 0.1,
      w: 0.5,
      h: 0.5,
    });
    return {
      pixel,
      redacted,
      cropped,
      keys: bundle.sources.map((s) => s.key),
      originalKey: source.key,
    };
  }, id);
  assert.deepEqual(derived.pixel, [0, 0, 0, 255]);
  assert.deepEqual(derived.keys, [derived.redacted.key]);
  assert.equal(derived.redacted.derivedFrom, derived.originalKey);
  assert.equal(derived.cropped.derivedFrom, derived.redacted.key);
  assert.equal(derived.cropped.width, Math.ceil(derived.redacted.width / 2));
  console.log(
    "ok decoded PNG redaction is opaque, outgoing bundle excludes original, crop keeps derivation",
  );

  // Stage an existing simulator Chat. All attachment and send interactions below use the UI.
  const chatUrl = new URL(base);
  chatUrl.searchParams.set("cards", "1");
  await page.goto(chatUrl.href, { waitUntil: "networkidle" });
  const chatId = await page.evaluate(async () => {
    const { ids } = await import("/src/dev/sim/scenario.ts");
    const { UiStore } = await import("/src/app/ui.ts");
    const ui = new UiStore("sim-studio");
    ui.selectTask(ids.pTide, ids.tOneCard);
    ui.selectTab("talk");
    ui.persistNow();
    return ids.tOneCard;
  });
  await page.reload({ waitUntil: "networkidle" });
  const fixture = await page.evaluate(async () => {
    const { captureTarget } = await import("/src/dev/sim/annotate.ts");
    const { ids } = await import("/src/dev/sim/scenario.ts");
    const { UiStore } = await import("/src/app/ui.ts");
    window.__pictureSendOpenedReview = false;
    for (const method of ["push", "swap"]) {
      const original = UiStore.prototype[method];
      UiStore.prototype[method] = function (route, ...args) {
        if (route.screen === "review") window.__pictureSendOpenedReview = true;
        return original.call(this, route, ...args);
      };
    }
    const host = window.__sim.host;
    const { artifact } = await captureTarget(host, ids.tgDp1);
    return [...host.artifactBytes.get(artifact.artifact_id)];
  });
  const picture = Buffer.from(fixture);
  const attachPicture = async () => {
    await button("Attach").click();
    const pickerReady = page.waitForEvent("filechooser");
    await page
      .getByRole("button", { name: /^Images From this device/ })
      .click();
    const picker = await pickerReady;
    await picker.setFiles({
      name: "dashboard.png",
      mimeType: "image/png",
      buffer: picture,
    });
    await page.locator(".an-canvas image").waitFor();
  };
  await attachPicture();
  const directSend = page
    .locator(".an-screen")
    .getByRole("button", { name: "Send", exact: true });
  await directSend.waitFor();
  await shot("01-picture-ready-to-send");
  await directSend.click();
  await page
    .locator(".talk-user__attach")
    .getByText("1 image", { exact: true })
    .waitFor();
  assert.equal(await page.locator(".review-screen").count(), 0);
  assert.equal(
    await page.evaluate(() => window.__pictureSendOpenedReview),
    false,
  );
  const sent = await page.evaluate((taskId) => {
    const host = window.__sim.host;
    return host.journal.flatMap(({ event }) => {
      if (event.type !== "timeline_appended" || event.task_id !== taskId)
        return [];
      const item = event.item.item;
      if (item.kind !== "user_message" || !item.bundle) return [];
      return [{ ...item, seq: event.item.seq }];
    });
  }, chatId);
  assert.equal(sent.length, 1);
  assert.equal(sent[0].text, "");
  assert.equal(sent[0].bundle.sources.length, 1);
  const [source] = sent[0].bundle.sources;
  assert.equal(source.media_type, "image/png");
  assert.deepEqual(source.origin, {
    kind: "phone_import",
    original_name: "dashboard.png",
  });
  assert.equal(
    source.sha256,
    createHash("sha256").update(picture).digest("hex"),
  );
  assert.equal(
    await page.evaluate(async (id) => {
      const { sha256Hex } = await import("/src/host/transfer.ts");
      const bytes = window.__sim.host.artifactBytes.get(id);
      return bytes ? sha256Hex(new Blob([bytes])) : null;
    }, source.artifact_id),
    source.sha256,
  );
  await page.waitForFunction(
    ({ taskId, seq }) =>
      window.__sim.host.journal.some(
        ({ event }) =>
          event.type === "timeline_appended" &&
          event.task_id === taskId &&
          event.item.item.kind === "delivery" &&
          event.item.item.message_seq === seq &&
          event.item.item.state === "native_delivered",
      ),
    { taskId: chatId, seq: sent[0].seq },
  );
  await shot("02-picture-sent-to-chat");
  console.log(
    "ok Attach → Images → Send delivered the original image to Chat without opening Review",
  );

  // Make one general spoken comment using the simulator's speech channel. It never opens a real microphone.
  await page.waitForFunction(
    (taskId) =>
      window.__sim.host.tasks.find((t) => t.task_id === taskId)?.state ===
      "completed",
    chatId,
  );
  await attachPicture();
  await directSend.waitFor();
  await button("Speak").click();
  await button("Start recording").click();
  await page.getByText(/Transcribed on studio · whisper/).waitFor();
  await button("Stop recording").click();
  await button("Speak").waitFor();
  await page.locator(".an-draft").click();
  const sheet = page.getByRole("dialog", { name: "Draft" });
  const edit = sheet.getByRole("button", { name: /^Edit comment 1:/ });
  const remove = sheet.getByRole("button", { name: /^Delete comment 1:/ });
  await edit.waitFor();
  await remove.waitFor();
  await sheet.getByText("Spoken comment", { exact: true }).waitFor();
  assert.equal(await sheet.getByText(/unresolved/i).count(), 0);
  const imageAndSteps = sheet.getByRole("button", { name: /^Image and steps/ });
  assert.equal(await imageAndSteps.getAttribute("aria-expanded"), "false");
  const spoken = await page.evaluate(() => {
    const drafts = Object.values(
      JSON.parse(localStorage.getItem("annotations.sim-studio")),
    );
    const draft = drafts.find((d) =>
      d.comments.some((c) => c.origin.kind === "spoken"),
    );
    if (!draft) return null;
    return { id: draft.id, comments: draft.comments, marks: draft.marks };
  });
  assert.ok(spoken);
  assert.deepEqual(spoken.marks, []);
  assert.equal(spoken.comments.length, 1);
  assert.deepEqual(spoken.comments[0].mark_ids, []);
  assert.equal(spoken.comments[0].origin.segment_ids.length, 1);
  await shot("03-spoken-draft");
  await edit.click();
  const words = sheet.getByRole("textbox", { name: "Comment text" });
  assert.equal(
    await words.inputValue(),
    "Give the heading and cards more breathing room.",
  );
  await words.fill("Give the heading more breathing room.");
  await sheet.getByRole("button", { name: "Save", exact: true }).click();
  await sheet
    .getByText("Give the heading more breathing room.", { exact: true })
    .waitFor();
  await sheet.getByText("Your edited wording", { exact: true }).waitFor();
  await remove.click();
  await sheet
    .getByText("Give the heading more breathing room.", { exact: true })
    .waitFor({ state: "hidden" });
  assert.deepEqual(
    await page.evaluate((id) => {
      const { comments, deletedSpeechSegments } = JSON.parse(
        localStorage.getItem("annotations.sim-studio"),
      )[id];
      return { comments, deletedSpeechSegments };
    }, spoken.id),
    {
      comments: [],
      deletedSpeechSegments: spoken.comments[0].origin.segment_ids,
    },
  );
  console.log(
    "ok spoken Draft shows Edit and Delete, saves edited wording, and removes the spoken segment",
  );

  // Send while still recording: the last words arrive only after Finish.
  await sheet.getByRole("button", { name: "Close", exact: true }).click();
  await button("Speak").click();
  await button("Start recording").click();
  await page.getByText(/Transcribed on studio · whisper/).waitFor();
  await directSend.click();
  await button("Finishing recording").waitFor();
  await page.waitForFunction((taskId) => window.__sim.host.journal.some(({ event }) =>
    event.type === "timeline_appended" && event.task_id === taskId &&
    event.item.item.kind === "user_message" && event.item.item.bundle?.comments.some(
      (c) => c.text === "Give the heading and cards more breathing room."
    )
  ), chatId);
  assert.equal(await page.evaluate(() => window.__pictureSendOpenedReview), false);
  console.log("ok Send finishes an active recording and includes the final words in Chat");

  await page.evaluate(async () => {
    const { UiStore } = await import("/src/app/ui.ts");
    new UiStore("sim-studio").push({ screen: "connections" });
  });
  await page.waitForTimeout(450);
  await page.reload({ waitUntil: "networkidle" });
  await page.waitForTimeout(900);
  await button("Link a chat").click();
  await page.getByLabel("Chat link code").fill("bad");
  await button("Check code").click();
  await page
    .locator("dialog[open]")
    .getByText(/No chat is waiting for this code/)
    .waitFor();
  await page.getByLabel("Chat link code").fill("123-456");
  await button("Check code").click();
  await button("Approve Robin Park").click();
  await page
    .getByRole("heading", { name: "Robin Park", exact: true })
    .first()
    .waitFor();
  await button("Revoke Old tablet").click();
  await page
    .locator("dialog[open]")
    .getByRole("button", { name: "Revoke Old tablet", exact: true })
    .click();
  await page.waitForTimeout(300);
  assert.ok(
    await page.evaluate(
      () =>
        window.__sim.host.devices.find((d) => d.name === "Old tablet")
          .revoked_at,
    ),
  );
  await button("Revoke Pixel 9").click();
  await page
    .locator("dialog[open]")
    .getByRole("button", { name: "Revoke Pixel 9", exact: true })
    .click();
  await page
    .locator(".settings-screen")
    .getByText("This device’s access was revoked", { exact: true })
    .waitFor();
  console.log(
    "ok inline rejected chat code, accepted chat link, other phone and current phone revocation",
  );
  assert.deepEqual(errors, []);
} finally {
  await browser.close();
}
