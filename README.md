# LocalDrop

Share files between a laptop and a phone over local Wi-Fi. The phone only needs its browser.

## Commands

Needs Bun, Rust, Microsoft C++ Build Tools and WebView2.

| Command | What it does |
| --- | --- |
| `bun install` | Install dependencies |
| `bun run app` | Run the app in development |
| `bun run test` | Run the Rust tests |
| `bun run release` | Build the app and its Windows installer |
| `bun run release --no-bundle` | Build only `src-tauri/target/release/LocalDrop.exe` |

Quit the app, including from the tray, before running it in development or building it. Only one
copy runs at a time, so a second one just brings up the first and exits.

## Tray

On Windows, closing the window while sharing hides it and keeps sharing. Use the tray icon to open
it again, stop sharing or quit; Windows 11 may put it behind the ^ arrow near the clock. When not sharing, closing the window quits. On Linux, closing always
quits, because an app can't tell whether the desktop shows its tray icon.

## Settings

The app remembers the save folder, and the network if you chose one other than the suggested one.
They are in `settings.json` in the app's config folder (`%APPDATA%\com.localdrop.desktop` on
Windows). Links, tokens and the list of shared files are never saved. If the folder is missing,
uploads are off until you choose another, or it is back and you switch to the app's window.

## Installer

`bun run release` writes `src-tauri/target/release/bundle/nsis/LocalDrop_<version>_x64-setup.exe`.
The version comes from `package.json`. The first build downloads NSIS, so it needs internet. Use this
command rather than `tauri build`, which leaves your folder names, and so your user name, in the app.

- It installs for the current user and needs no administrator rights.
- It isn't signed, so Windows may show "Windows protected your PC" for a downloaded copy. Choose More
  info, then Run anyway. Smart App Control, if it is on, may block it completely.
- Windows Firewall treats the installed app as new, so it asks again the first time you share.
- If WebView2 is missing, the installer downloads it. Windows 11 already includes it.
- Uninstalling keeps your settings unless you tick the box to delete them. It never touches files
  received from the phone.

## Renaming the app

Change `productName`, `mainBinaryName` and `identifier` in `src-tauri/tauri.conf.json`. The window,
the tray, the desktop UI, the phone page and the installer all read the name from there. For a new
icon, replace `src-tauri/app-icon.svg` and run `bun run tauri icon src-tauri/app-icon.svg`.

Do this before giving the app to anyone: after a rename, the installer adds a second app instead of
upgrading the old one, and a new `identifier` starts with empty settings.

## Layout

- `src/`: desktop UI (React)
- `src-tauri/src/`: Tauri commands, tray and state
- `src-tauri/core/`: server, transfers, settings, file names and adapters, with no Tauri dependency
- `src-tauri/core/phone/`: the phone page, compiled into the app
- `scripts/`: release build and third-party notices

## Security notes

- Files travel over plain HTTP. Use trusted networks only.
- Each session has a new 256-bit token in its URL, required on every route. Stopping closes the port.
- Uploads are refused until you choose a save folder. They are written to a `.upload-….part` file
  there and renamed when complete. Existing files are never overwritten.
- The phone sees random file IDs, names and sizes, never laptop paths.

## License

MIT. See [LICENSE](LICENSE). The libraries in the app have their own licenses, listed in
[THIRD-PARTY-NOTICES.txt](THIRD-PARTY-NOTICES.txt). Every build updates that file, and the installer
puts both next to the app.
