import type { Transfer } from "./api";
import { formatSize, formatTimeLeft } from "./format";

function status({ direction, state, size, done, bytesPerSecond, error }: Transfer): string {
  const amount = `${formatSize(done)} of ${formatSize(size)}`;
  const upload = direction === "toLaptop";
  switch (state) {
    case "completed":
      return `${upload ? "Saved" : "Sent"}, ${formatSize(size)}`;
    case "cancelled":
      return `Cancelled at ${amount}`;
    case "failed":
      return error ?? "The laptop couldn't save the file.";
    case "interrupted":
      return `Interrupted at ${amount}. ${upload ? "Send it again from the phone." : "Resume or retry on the phone."}`;
    case "active":
      if (upload && done === size) return "Saving…";
      if (bytesPerSecond === 0) return `${amount}, waiting for the phone`;
      return `${amount}, ${formatSize(bytesPerSecond)}/s, ${formatTimeLeft((size - done) / bytesPerSecond)}`;
  }
}

export function TransfersPanel({ transfers }: { transfers: Transfer[] }) {
  if (transfers.length === 0) return null;
  return (
    <section className="card" aria-label="Transfers">
      <div className="heading">
        <h2>Transfers</h2>
      </div>
      <ul className="rows scroll">
        {transfers.toReversed().map((transfer) => {
          const upload = transfer.direction === "toLaptop";
          return (
            <li key={transfer.id} className={`transfer ${transfer.state}`}>
              <div className="heading">
                <span className="name" title={transfer.name}>{transfer.name}</span>
                <span className="spacer" />
                <span className="muted small">{upload ? "From phone" : "To phone"}</span>
              </div>
              {transfer.state === "active" && (
                <progress
                  value={transfer.done}
                  max={transfer.size || 1}
                  aria-label={`${upload ? "Receiving" : "Sending"} ${transfer.name}`}
                />
              )}
              <span className="status">{status(transfer)}</span>
            </li>
          );
        })}
      </ul>
    </section>
  );
}
