import { api, type SharedFile } from "./api";
import { countFiles, formatSize } from "./format";

interface Props {
  files: SharedFile[];
  run: (action: () => Promise<void>) => Promise<void>;
}

export function FilesPanel({ files, run }: Props) {
  const pick = () => void run(api.pickFiles);

  if (files.length === 0) {
    return (
      <section className="dropzone" aria-label="Files">
        <h2>Drop files here</h2>
        <p>They stay where they are. Nothing is copied or uploaded.</p>
        <button className="primary" onClick={pick}>Choose files</button>
      </section>
    );
  }

  const total = files.reduce((sum, file) => sum + file.size, 0);
  return (
    <section className="card" aria-label="Files">
      <div className="heading">
        <h2>{countFiles(files.length)}</h2>
        <span className="muted">{formatSize(total)}</span>
        <span className="spacer" />
        <button className="quiet" onClick={() => void run(api.clearFiles)}>Remove all</button>
        <button onClick={pick}>Add files</button>
      </div>
      <ul className="rows scroll">
        {files.map((file) => (
          <li key={file.id} className="file">
            <span className="name" title={file.name}>{file.name}</span>
            <span className="muted">{formatSize(file.size)}</span>
            <button
              className="quiet"
              aria-label={`Remove ${file.name}`}
              onClick={() => void run(() => api.removeFile(file.id))}
            >
              Remove
            </button>
          </li>
        ))}
      </ul>
    </section>
  );
}
