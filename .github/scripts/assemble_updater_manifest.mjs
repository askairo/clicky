import { readFile, readdir, unlink, writeFile } from "node:fs/promises";
import path from "node:path";

const root = process.argv[2] ?? "release-assets";
const tag = process.env.GITHUB_REF_NAME;
const endpoint = process.env.TAURI_UPDATER_ENDPOINT;
const expectedEndpoint = `${process.env.GITHUB_SERVER_URL}/${process.env.GITHUB_REPOSITORY}/releases/latest/download/latest.json`;
if (!tag?.match(/^v\d+\.\d+\.\d+(?:[-+].+)?$/)) throw new Error("release ref must be a semantic version tag");
if (!endpoint || endpoint !== expectedEndpoint) throw new Error("TAURI_UPDATER_ENDPOINT must match this repository's latest.json Release asset URL");

const version = JSON.parse(await readFile("package.json", "utf8")).version;
if (tag.replace(/^v/, "") !== version) throw new Error(`tag ${tag} does not match package version ${version}`);
const targets = {};
for (const [folder, kind] of [["macos", "macos"], ["windows", "windows"]]) {
  const dir = path.join(root, folder);
  const files = (await readdir(dir)).filter((name) => !name.startsWith("."));
  const target = (await readFile(path.join(dir, "target.txt"), "utf8")).trim();
  const archiveSuffix = kind === "macos" ? ".app.tar.gz" : ".nsis.zip";
  const archives = files.filter((name) => name.endsWith(archiveSuffix));
  if (archives.length !== 1) throw new Error(`${folder} expected one updater archive ${archiveSuffix}, found ${archives.length}`);
  const archive = archives[0];
  const signature = `${archive}.sig`;
  if (!files.includes(signature)) throw new Error(`${folder} updater signature is missing`);
  const signatureContents = (await readFile(path.join(dir, signature), "utf8")).trim();
  if (!signatureContents) throw new Error(`${folder} updater signature is empty`);
  const installerSuffix = kind === "macos" ? ".dmg" : "-setup.exe";
  const installers = files.filter((name) => name.endsWith(installerSuffix));
  if (installers.length !== 1) throw new Error(`${folder} expected one ${installerSuffix} installer, found ${installers.length}`);
  const [os, arch] = target.split("-");
  if (!((kind === "macos" && os === "darwin") || (kind === "windows" && os === "windows")) || !arch) {
    throw new Error(`unexpected updater target ${target}`);
  }
  targets[target] = {
    url: `${process.env.GITHUB_SERVER_URL}/${process.env.GITHUB_REPOSITORY}/releases/download/${tag}/${encodeURIComponent(archive)}`,
    signature: signatureContents,
  };
  await unlink(path.join(dir, "target.txt"));
}

const manifest = {
  version,
  pub_date: new Date().toISOString(),
  notes: `clicky ${version}`,
  platforms: targets,
};
await writeFile(path.join(root, "latest.json"), `${JSON.stringify(manifest, null, 2)}\n`);
console.log(`Validated ${Object.keys(targets).join(", ")} updater manifest for ${version}.`);
