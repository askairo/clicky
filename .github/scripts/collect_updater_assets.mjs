import { mkdir, readdir, copyFile, writeFile } from "node:fs/promises";
import { execFileSync } from "node:child_process";
import path from "node:path";

const platform = process.argv[2];
if (!["macos", "windows"].includes(platform)) throw new Error("platform must be macos or windows");
const base = platform === "macos"
  ? "src-tauri/target/release/bundle"
  : "src-tauri/target/release/bundle/nsis";
const dirs = platform === "macos" ? [path.join(base, "dmg"), path.join(base, "macos")] : [base];
const names = [];
for (const dir of dirs) {
  for (const name of await readdir(dir)) {
    const relevant = platform === "macos"
      ? name.endsWith(".dmg") || name.endsWith(".app.tar.gz") || name.endsWith(".app.tar.gz.sig")
      : name.endsWith("-setup.exe") || name.endsWith(".nsis.zip") || name.endsWith(".nsis.zip.sig");
    if (relevant) names.push([dir, name]);
  }
}
const host = execFileSync("rustc", ["-vV"], { encoding: "utf8" }).match(/^host: (.+)$/m)?.[1];
if (!host) throw new Error("could not determine the compiled Rust target");
const target = host.startsWith("aarch64-apple-darwin") ? "darwin-aarch64"
  : host.startsWith("x86_64-apple-darwin") ? "darwin-x86_64"
    : host.startsWith("x86_64-pc-windows") ? "windows-x86_64" : null;
if ((platform === "macos" && !target?.startsWith("darwin-")) || (platform === "windows" && target !== "windows-x86_64")) {
  throw new Error(`unsupported ${platform} build target ${host}`);
}
const output = path.join("release-assets", platform);
await mkdir(output, { recursive: true });
for (const [dir, name] of names) await copyFile(path.join(dir, name), path.join(output, name));
await writeFile(path.join(output, "target.txt"), `${target}\n`);
console.log(`Collected ${names.length} ${platform} assets for ${target}.`);
