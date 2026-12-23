// Writes THIRD-PARTY-NOTICES.txt: the license of every library that ends up in the app.
// Fails if a library has no license text, so a new dependency can't be missed.
import { $ } from "bun";
import { existsSync, readdirSync, readFileSync, statSync } from "node:fs";
import { dirname, join, resolve } from "node:path";

type Library = { name: string; version: string; license: string; dir: string; url: string };
type CargoPackage = { id: string; name: string; version: string; license: string | null; manifest_path: string };
type CargoNode = { id: string; deps: { pkg: string; dep_kinds: { kind: string | null }[] }[] };

const root = resolve(import.meta.dir, "..");
const extra = (file: string) => join(root, "src-tauri/licenses", file);

const libraries = [...(await rustLibraries()), ...npmLibraries()];

/** Libraries whose package has no license file of its own. */
const elsewhere: Record<string, string> = {
  "alloc-stdlib": join(dirOf("alloc-no-stdlib"), "LICENSE"),
  selectors: join(dirOf("cssparser"), "LICENSE"),
  "webview2-com": extra("webview2-rs.txt"),
  "webview2-com-macros": extra("webview2-rs.txt"),
  "webview2-com-sys": extra("webview2-rs.txt"),
};

const users = new Map<string, string[]>();
function add(text: string, user: string) {
  text = text.replaceAll("\r", "").replace(/[ \t]+$/gm, "").replace(/^\n+/, "").trimEnd();
  const names = users.get(text) ?? [];
  if (!names.includes(user)) users.set(text, [...names, user]);
}

for (const library of libraries) {
  const files = licenseFiles(library);
  if (!files.length) throw new Error(`No license text for ${library.name} ${library.version}. Add it to scripts/notices.ts.`);
  for (const file of files) add(readFileSync(file, "utf8"), `${library.name} ${library.version} (${library.license}) ${library.url}`);
}
add(readFileSync(extra("rust.txt"), "utf8"), "Rust standard library (MIT OR Apache-2.0) https://github.com/rust-lang/rust");
if (process.platform === "win32") {
  add(
    readFileSync(extra("webview2-loader.txt"), "utf8"),
    "Microsoft WebView2 loader (BSD-3-Clause) https://www.nuget.org/packages/Microsoft.Web.WebView2",
  );
}

const line = "=".repeat(80);
const sections = [...users].map(([text, names]) => `${line}\n${names.sort().join("\n")}\n${line}\n\n${text}\n`).sort();
const intro = `This app includes the libraries below, each under its own license. Where a library offers a
choice of licenses that includes MIT, it is used under MIT. The source code of each library,
including those under MPL-2.0, is available unmodified at the address next to its name.
`;
await Bun.write(join(root, "THIRD-PARTY-NOTICES.txt"), [intro, ...sections].join("\n"));
console.log(`Notices: ${libraries.length} libraries, ${users.size} license texts`);

/** Everything the app links to on this platform, without build tools and test dependencies. */
async function rustLibraries(): Promise<Library[]> {
  const host = /^host: (.+)$/m.exec(await $`rustc -vV`.text())![1]!.trim();
  const manifest = join(root, "src-tauri/Cargo.toml");
  const data = await $`cargo metadata --manifest-path ${manifest} --format-version 1 --locked --filter-platform ${host}`
    .quiet()
    .json();
  const nodes = new Map((data.resolve.nodes as CargoNode[]).map((node) => [node.id, node]));
  const own = new Set<string>(data.workspace_members);
  const linked = new Set<string>();
  const queue = [...own];
  for (let id = queue.pop(); id; id = queue.pop()) {
    if (linked.has(id)) continue;
    linked.add(id);
    for (const dep of nodes.get(id)!.deps) if (dep.dep_kinds.some((d) => d.kind === null)) queue.push(dep.pkg);
  }
  return (data.packages as CargoPackage[])
    .filter((p) => linked.has(p.id) && !own.has(p.id))
    .map((p) => ({
      name: p.name,
      version: p.version,
      license: p.license ?? "see below",
      dir: dirname(p.manifest_path),
      url: `https://crates.io/crates/${p.name}/${p.version}`,
    }));
}

function npmLibraries(): Library[] {
  const read = (dir: string) => JSON.parse(readFileSync(join(dir, "package.json"), "utf8"));
  const found = new Map<string, Library>();
  const queue = Object.keys(read(root).dependencies);
  for (let name = queue.pop(); name; name = queue.pop()) {
    if (found.has(name)) continue;
    const dir = join(root, "node_modules", name);
    const { version, license, dependencies = {} } = read(dir);
    found.set(name, { name, version, license, dir, url: `https://www.npmjs.com/package/${name}/v/${version}` });
    queue.push(...Object.keys(dependencies));
  }
  return [...found.values()];
}

function licenseFiles({ name, license, dir }: Library): string[] {
  const files = readdirSync(dir)
    .filter((file) => /^(licen[sc]e|copying|copyright|notice|unlicense)/i.test(file))
    .map((file) => join(dir, file))
    .flatMap((path) => (statSync(path).isDirectory() ? readdirSync(path).map((file) => join(path, file)) : [path]));
  const other = elsewhere[name];
  if (!files.length) return other && existsSync(other) ? [other] : [];
  const mayChooseMit = /\bMIT\b/.test(license) && !/\bAND\b/.test(license);
  const unneeded = (file: string) => /apache|unlicense|zlib|bsl|boost|0bsd/i.test(file.slice(dir.length));
  return mayChooseMit && files.some((file) => /mit/i.test(file.slice(dir.length))) ? files.filter((f) => !unneeded(f)) : files;
}

function dirOf(name: string): string {
  const library = libraries.find((l) => l.name === name);
  return library?.dir ?? "";
}
