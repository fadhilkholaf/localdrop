import { api, type SaveFolder } from "./api";

interface Props {
  folder: SaveFolder | null;
  run: (action: () => Promise<void>) => Promise<void>;
}

export function SaveFolderPanel({ folder, run }: Props) {
  return (
    <section className="card" aria-label="Files from your phone">
      <div className="heading">
        <h2>Files from your phone</h2>
        <span className="spacer" />
        {folder && (
          <button className="quiet" onClick={() => void run(api.clearSaveFolder)}>Turn off</button>
        )}
        <button onClick={() => void run(api.pickSaveFolder)}>{folder ? "Change folder" : "Choose folder"}</button>
      </div>
      <Status folder={folder} />
    </section>
  );
}

function Status({ folder }: { folder: SaveFolder | null }) {
  switch (folder?.status) {
    case "ready":
      return <p className="path">Saved in {folder.path}</p>;
    case "checking":
      return <p className="path muted">Checking {folder.path}…</p>;
    case "unavailable":
      return (
        <p className="path unavailable" role="alert">
          Can't use {folder.path}, so uploads are off. Reconnect the drive and switch back to this window, or choose
          another folder.
        </p>
      );
    default:
      return <p className="muted">Off. Choose a folder to let your phone send files here.</p>;
  }
}
