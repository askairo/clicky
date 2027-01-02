import { writeFile } from "node:fs/promises";

const endpoint = process.env.TAURI_UPDATER_ENDPOINT;
const publicKey = process.env.TAURI_UPDATER_PUBLIC_KEY;

if (!endpoint || !publicKey) {
  throw new Error("release environment must provide TAURI_UPDATER_ENDPOINT and TAURI_UPDATER_PUBLIC_KEY");
}
const parsedEndpoint = new URL(endpoint);
if (parsedEndpoint.protocol !== "https:") throw new Error("TAURI_UPDATER_ENDPOINT must use HTTPS");
if (publicKey.length < 40 || publicKey.includes("PLACEHOLDER")) throw new Error("TAURI_UPDATER_PUBLIC_KEY is missing or invalid");

await writeFile("src-tauri/tauri.release.conf.json", JSON.stringify({
  bundle: { createUpdaterArtifacts: true },
  plugins: { updater: { pubkey: publicKey, endpoints: [endpoint], requireSignedVersion: true } },
}, null, 2) + "\n", { mode: 0o600 });
console.log("Updater release inputs are present; signing key remains in the process environment.");
