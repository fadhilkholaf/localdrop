import { useCallback, useEffect, useState } from "react";
import { api, subscribe, type AppView } from "./api";
import { FilesPanel } from "./FilesPanel";
import { SaveFolderPanel } from "./SaveFolderPanel";
import { SharePanel } from "./SharePanel";
import { TransfersPanel } from "./TransfersPanel";

export function App() {
  const [view, setView] = useState<AppView | null>(null);
  const [dragging, setDragging] = useState(false);
  const [error, setError] = useState("");

  /** Runs a backend call and shows its error, if any. */
  const run = useCallback(async (action: () => Promise<void>) => {
    setError("");
    try {
      await action();
    } catch (reason) {
      setError(typeof reason === "string" ? reason : "Something went wrong. Try again.");
    }
  }, []);

  useEffect(() => {
    let outdated = false;
    const state = subscribe("state", (next) => {
      outdated = true;
      setView(next);
    });
    const subscriptions = [
      state,
      subscribe("progress", (progress) => setView((current) => current && { ...current, progress })),
      subscribe("dragging", setDragging),
      subscribe("rejected", (names) =>
        setError(`Not added: ${names.join(", ")}. Only files can be shared; zip a folder to share it.`),
      ),
    ];
    // Subscribe before the first read, so no change is missed in between.
    void state.ready.then(api.getState).then(
      // A state event that arrived while waiting is more recent than this reply.
      (first) => outdated || setView(first),
      () => setError("The app couldn't load. Restart it."),
    );
    return () => {
      outdated = true;
      subscriptions.forEach((s) => s.stop());
    };
  }, []);

  if (!view) return error ? <p className="banner error" role="alert">{error}</p> : null;

  return (
    <div className={dragging ? "app dragging" : "app"}>
      <header className="top">
        <h1>{view.appName}</h1>
        <p>Share files with a phone on the same network.</p>
      </header>

      {error && (
        <div className="banner error" role="alert">
          <span>{error}</span>
          <button className="quiet" onClick={() => setError("")}>Dismiss</button>
        </div>
      )}

      <main>
        <div className="column">
          <FilesPanel files={view.files} run={run} />
          <SaveFolderPanel folder={view.saveFolder} run={run} />
          <TransfersPanel transfers={view.progress.transfers} />
        </div>
        <SharePanel
          link={view.link}
          phoneConnected={view.progress.phoneConnected}
          files={view.files.length}
          acceptsUploads={view.saveFolder?.status === "ready"}
          closesToTray={view.closesToTray}
          run={run}
        />
      </main>

      <footer>
        Files are sent over HTTP, which is not encrypted. Share only on networks you trust.
      </footer>
    </div>
  );
}
