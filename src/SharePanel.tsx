import { useEffect, useRef, useState } from "react";
import { api, subscribe, type Adapter, type ShareLink } from "./api";
import { ConnectionHelp } from "./ConnectionHelp";

const ADAPTER_REFRESH_MS = 5000;
/** Long enough to scan the code; after this the user probably needs help. */
const HELP_DELAY_MS = 25_000;

const KIND_LABELS: Record<Adapter["kind"], string> = {
  wifi: "Wi-Fi",
  ethernet: "Ethernet",
  hotspot: "Mobile hotspot",
  other: "Other",
  virtual: "VPN or virtual",
};

interface Props {
  link: ShareLink | null;
  phoneConnected: boolean;
  files: number;
  acceptsUploads: boolean;
  closesToTray: boolean;
  run: (action: () => Promise<void>) => Promise<void>;
}

/** `null` until the first answer. Keeps up with Wi-Fi changes while the window is visible. */
function useAdapters(): Adapter[] | null {
  const [adapters, setAdapters] = useState<Adapter[] | null>(null);
  useEffect(() => {
    let active = true;
    // WebView2 doesn't report a window hidden to the tray through document.hidden.
    let inTray = false;
    const refresh = () => {
      if (document.hidden || inTray) return;
      api.listAdapters().then(
        (list) => active && setAdapters(list),
        () => active && setAdapters([]),
      );
    };
    refresh();
    const timer = setInterval(refresh, ADAPTER_REFRESH_MS);
    const visibility = subscribe("visible", (visible) => {
      inTray = !visible;
      refresh();
    });
    return () => {
      active = false;
      clearInterval(timer);
      visibility.stop();
    };
  }, []);
  return adapters;
}

export function SharePanel({ link, phoneConnected, files, acceptsUploads, closesToTray, run }: Props) {
  const adapters = useAdapters();
  const [busy, setBusy] = useState(false);

  const runBusy = async (action: () => Promise<void>) => {
    setBusy(true);
    await run(action);
    setBusy(false);
  };

  return (
    <section className="card share" aria-label="Sharing">
      {link ? (
        <Sharing
          // A new session gets fresh timers.
          key={link.url}
          link={link}
          phoneConnected={phoneConnected}
          permissions={describeAccess(files > 0, acceptsUploads)}
          closesToTray={closesToTray}
          networkLost={adapters !== null && !adapters.some((a) => a.address === link.address)}
          busy={busy}
          onStop={() => void runBusy(api.stopSharing)}
        />
      ) : (
        <Setup
          adapters={adapters}
          ready={files > 0 || acceptsUploads}
          busy={busy}
          onStart={(address, chosen) => void runBusy(() => api.startSharing(address, chosen))}
        />
      )}
    </section>
  );
}

function describeAccess(canDownload: boolean, canUpload: boolean): string {
  const actions = [canDownload && "download the files", canUpload && "send files to this laptop"].filter(Boolean);
  return `Anyone with this link can ${actions.join(" and ") || "open the page"} until you stop.`;
}

interface SetupProps {
  adapters: Adapter[] | null;
  ready: boolean;
  busy: boolean;
  onStart: (address: string, chosen: boolean) => void;
}

function Setup({ adapters, ready, busy, onStart }: SetupProps) {
  const [chosen, setChosen] = useState("");
  // The backend lists the best network first.
  const selected = adapters?.find((a) => a.address === chosen) ?? adapters?.[0];

  return (
    <>
      <h2>Network</h2>
      {adapters?.length === 0 ? (
        <p className="banner error" role="alert">
          No network found. Connect to Wi-Fi, or turn on a hotspot on the laptop or phone.
        </p>
      ) : (
        <>
          <label htmlFor="adapter" className="muted">Your phone must be on this network too.</label>
          <select id="adapter" value={selected?.address ?? ""} onChange={(e) => setChosen(e.target.value)} disabled={!selected}>
            {adapters?.map((a) => (
              <option key={a.address} value={a.address}>
                {a.name === KIND_LABELS[a.kind] ? a.name : `${a.name} (${KIND_LABELS[a.kind]})`}: {a.address}
              </option>
            ))}
          </select>
          {selected?.description && <p className="muted small">{selected.description}</p>}
          {selected?.kind === "virtual" && (
            <p className="small">Phones usually can't reach a VPN or virtual network.</p>
          )}
        </>
      )}
      <button
        className="primary large"
        disabled={!selected || !ready || busy}
        onClick={() => selected && onStart(selected.address, selected.address === chosen)}
      >
        {busy ? "Starting…" : "Start sharing"}
      </button>
      {!ready && <p className="muted small">Add a file, or choose a folder for files from your phone.</p>}
    </>
  );
}

interface SharingProps {
  link: ShareLink;
  phoneConnected: boolean;
  permissions: string;
  closesToTray: boolean;
  networkLost: boolean;
  busy: boolean;
  onStop: () => void;
}

function Sharing({ link, phoneConnected, permissions, closesToTray, networkLost, busy, onStop }: SharingProps) {
  const urlField = useRef<HTMLInputElement>(null);
  const [copied, setCopied] = useState(false);
  const [waitedLong, setWaitedLong] = useState(false);

  useEffect(() => {
    const timer = setTimeout(() => setWaitedLong(true), HELP_DELAY_MS);
    return () => clearTimeout(timer);
  }, []);

  useEffect(() => {
    if (!copied) return;
    const timer = setTimeout(() => setCopied(false), 2000);
    return () => clearTimeout(timer);
  }, [copied]);

  const copy = async () => {
    try {
      await navigator.clipboard.writeText(link.url);
      setCopied(true);
    } catch {
      // Leave it selected so Ctrl+C works.
      urlField.current?.select();
    }
  };

  return (
    <>
      <h2>Scan with your phone's camera</h2>
      <img
        className="qr"
        src={`data:image/svg+xml,${encodeURIComponent(link.qrSvg)}`}
        alt="QR code that opens the file list on your phone"
      />
      <div className="url">
        <input ref={urlField} readOnly value={link.url} aria-label="Link for your phone" onFocus={(e) => e.target.select()} />
        <button onClick={() => void copy()} aria-live="polite">{copied ? "Copied" : "Copy"}</button>
      </div>
      {networkLost ? (
        <p className="banner error" role="alert">
          The laptop left this network, so the link no longer works. Stop sharing, then start again.
        </p>
      ) : (
        <p role="status" className={phoneConnected ? "connection on" : "connection"}>
          {phoneConnected ? "A phone has opened the link" : "Waiting for a phone…"}
        </p>
      )}
      <button className="danger large" disabled={busy} onClick={onStop}>
        {busy ? "Stopping…" : "Stop sharing"}
      </button>
      <p className="muted small">{permissions}</p>
      {closesToTray && (
        <p className="muted small">
          Closing this window keeps sharing. To reopen it, stop or quit, use the icon near the clock. It may be behind
          the ^ arrow.
        </p>
      )}
      <ConnectionHelp suggested={waitedLong && !phoneConnected} />
    </>
  );
}
