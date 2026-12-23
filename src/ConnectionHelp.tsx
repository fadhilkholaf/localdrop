import { useEffect, useState } from "react";

/** Opens itself once when `suggested` becomes true; the user stays in control after that. */
export function ConnectionHelp({ suggested }: { suggested: boolean }) {
  const [open, setOpen] = useState(false);
  useEffect(() => {
    if (suggested) setOpen(true);
  }, [suggested]);

  return (
    <details open={open} onToggle={(e) => setOpen(e.currentTarget.open)}>
      <summary>Phone can't connect?</summary>
      <ol>
        <li>
          <strong>Same network.</strong> Put the phone on the Wi-Fi chosen here, and turn off mobile data and any VPN.
        </li>
        <li>
          <strong>Windows Firewall.</strong> If Windows asked about this app, it needs Allow. To check: Windows
          Security, Firewall &amp; network protection, Allow an app through firewall. Tick this app for the kind of
          network you're on, Private or Public.
        </li>
        <li>
          <strong>Guest or public Wi-Fi.</strong> Many hotel, office and guest networks stop devices from reaching each
          other. Nothing on the laptop can change that, so use another network.
        </li>
        <li>
          <strong>Use a hotspot.</strong> Turn on the phone's hotspot and connect the laptop to it, or turn on Mobile
          hotspot in Windows Settings and connect the phone. Then stop sharing, choose that network and start again.
        </li>
      </ol>
    </details>
  );
}
