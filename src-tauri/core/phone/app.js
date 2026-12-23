"use strict";

const REFRESH_MS = 4000;
/** Checks again soon after a failure, so a stopped share is noticed quickly. */
const RETRY_MS = 500;

const byId = (id) => document.getElementById(id);

function formatSize(bytes) {
  if (bytes === 1) return "1 byte";
  const units = ["bytes", "KB", "MB", "GB", "TB"];
  let unit = 0;
  while (bytes >= 1024 && unit < units.length - 1) {
    bytes /= 1024;
    unit += 1;
  }
  return `${unit === 0 ? bytes : bytes.toFixed(bytes < 10 ? 1 : 0)} ${units[unit]}`;
}

function element(tag, className, text = "") {
  const node = document.createElement(tag);
  node.className = className;
  // textContent, never innerHTML: file names are untrusted.
  node.textContent = text;
  return node;
}

// ---- Files shared by the laptop ----

let shown = "";
let failures = 0;
let timer;

function fileRow(file) {
  const link = element("a", "action", "Download");
  link.href = `files/${encodeURIComponent(file.id)}`;
  link.download = file.name;
  link.setAttribute("aria-label", `Download ${file.name}`);

  const item = document.createElement("li");
  item.append(element("div", "name", file.name), element("div", "size", formatSize(file.size)), link);
  return item;
}

function showProblem(message) {
  byId("problem").textContent = message;
  byId("problem").hidden = !message;
  document.body.classList.toggle("stopped", Boolean(message));
}

function showFiles(files) {
  const next = JSON.stringify(files);
  if (next === shown) return;
  shown = next;
  byId("files").replaceChildren(...files.map(fileRow));
  byId("download-note").hidden = files.length === 0;
  byId("summary").textContent =
    files.length === 0 ? "No files shared yet. They'll appear here." : `${files.length} ${files.length === 1 ? "file" : "files"}`;
}

function showUploads(accepted) {
  byId("pick").hidden = !accepted;
  byId("upload-note").textContent = accepted
    ? "Keep this page open and the screen on while sending."
    : "The laptop isn't accepting files. To allow it, choose a folder in the laptop app.";
}

async function refresh() {
  clearTimeout(timer);
  try {
    const response = await fetch("api/files", { cache: "no-store" });
    if (response.status === 404) {
      showProblem("This link has expired. Scan the new QR code on the laptop.");
      return;
    }
    if (!response.ok) throw new Error();
    const { files, acceptsUploads } = await response.json();
    failures = 0;
    showProblem("");
    showFiles(files);
    showUploads(acceptsUploads);
  } catch {
    failures += 1;
    // One missed refresh is common on Wi-Fi, so only report a repeated failure.
    if (failures >= 2) {
      showProblem("Can't reach the laptop. Sharing may have stopped, or the phone left the Wi-Fi.");
    }
  }
  if (!document.hidden) timer = setTimeout(refresh, failures === 1 ? RETRY_MS : REFRESH_MS);
}

document.addEventListener("visibilitychange", () => {
  if (document.hidden) clearTimeout(timer);
  else refresh();
});

// ---- Uploads to the laptop, one at a time ----

const queue = [];
let current = null;

/** Adds a row for `file` and returns the object that drives it. */
function createUpload(file) {
  const item = document.createElement("li");
  const status = element("div", "size");
  const bar = element("progress", "");
  bar.max = file.size || 1;
  bar.setAttribute("aria-label", `Sending ${file.name}`);
  const button = element("button", "action secondary");
  button.type = "button";
  item.append(element("div", "name", file.name), status, bar, button);
  byId("uploads").append(item);

  const upload = { file, request: null };
  const show = (state, text, action, onClick) => {
    item.className = state;
    status.textContent = text;
    bar.hidden = state !== "sending";
    button.hidden = !action;
    button.textContent = action;
    button.setAttribute("aria-label", `${action} ${file.name}`);
    button.onclick = onClick;
  };

  upload.wait = () => {
    show("waiting", `Waiting, ${formatSize(file.size)}`, "Cancel", () => {
      queue.splice(queue.indexOf(upload), 1);
      upload.fail("Cancelled");
    });
    queue.push(upload);
    sendNext();
  };
  upload.progress = (sent) => {
    bar.value = sent;
    const text = sent < file.size ? `${formatSize(sent)} of ${formatSize(file.size)}` : "Saving on the laptop…";
    show("sending", text, "Cancel", () => upload.request.abort());
  };
  upload.fail = (reason) => show("failed", reason, "Send again", upload.wait);
  upload.done = (savedName) =>
    show("done", savedName === file.name ? "Saved on the laptop" : `Saved on the laptop as ${savedName}`, "", null);
  return upload;
}

function sendNext() {
  if (current || queue.length === 0) return;
  current = queue.shift();
  const { file } = current;
  const upload = current;

  // XMLHttpRequest, because fetch can't report upload progress.
  const request = new XMLHttpRequest();
  upload.request = request;
  const finish = (show) => {
    show();
    current = null;
    sendNext();
  };
  request.upload.onprogress = (event) => upload.progress(event.loaded);
  request.onload = () =>
    finish(() => {
      if (request.status === 201) upload.done(JSON.parse(request.responseText).name);
      else if (request.status === 404) upload.fail("This link has expired.");
      else upload.fail(request.responseText || "The laptop couldn't save the file.");
    });
  request.onerror = () => finish(() => upload.fail("Not sent. The laptop shows the reason if it couldn't save the file."));
  request.onabort = () => finish(() => upload.fail("Cancelled"));
  request.open("POST", `uploads?name=${encodeURIComponent(file.name)}`);
  // A File is streamed from storage by the browser, not loaded into memory.
  request.send(file);
  upload.progress(0);
}

byId("pick").onclick = () => byId("picker").click();
byId("picker").onchange = (event) => {
  for (const file of event.target.files) createUpload(file).wait();
  // Allows choosing the same file again.
  event.target.value = "";
};
window.addEventListener("beforeunload", (event) => {
  if (current) event.preventDefault();
});

refresh();
