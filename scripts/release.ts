// Builds the app and its installer without this computer's folder names, which Rust otherwise
// stores in the app for its error messages.
import { homedir } from "node:os";
import { join, resolve } from "node:path";

const home = homedir();
const cargoHome = process.env.CARGO_HOME ?? join(home, ".cargo");
// If several match, the last one wins.
const replacements = [
  [home, "home"],
  [cargoHome, "cargo"],
  [resolve(import.meta.dir, ".."), "app"],
];
const flags = replacements.map(([from, to]) => `--remap-path-prefix=${from}=${to}`);
if (process.env.RUSTFLAGS) flags.unshift(...process.env.RUSTFLAGS.split(/\s+/).filter(Boolean));

const build = Bun.spawn(["bun", "run", "tauri", "build", ...process.argv.slice(2)], {
  env: { ...process.env, CARGO_ENCODED_RUSTFLAGS: flags.join("\x1f") },
  stdio: ["inherit", "inherit", "inherit"],
});
process.exit(await build.exited);
