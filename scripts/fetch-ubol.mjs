// Télécharge uBlock Origin Lite (version épinglée dans extensions.json), vérifie
// son empreinte SHA-256 et le décompresse dans src-tauri/extensions/ubol, d'où
// Tauri l'embarque dans l'installeur. Lancé automatiquement avant chaque build.
import { createHash } from "node:crypto";
import { execFileSync } from "node:child_process";
import { existsSync, mkdirSync, readFileSync, renameSync, rmSync, writeFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const root = join(dirname(fileURLToPath(import.meta.url)), "..");
const { ubol } = JSON.parse(readFileSync(join(root, "extensions.json"), "utf8"));
const dest = join(root, "src-tauri", "extensions", "ubol");
const stamp = join(dest, ".tweax-version");

if (existsSync(stamp) && readFileSync(stamp, "utf8").trim() === ubol.sha256) {
  console.log(`uBlock Origin Lite ${ubol.version} déjà présent.`);
  process.exit(0);
}

console.log(`Téléchargement d'uBlock Origin Lite ${ubol.version}…`);
const res = await fetch(ubol.url, { redirect: "follow" });
if (!res.ok) throw new Error(`téléchargement impossible : HTTP ${res.status}`);
const zip = Buffer.from(await res.arrayBuffer());
const sum = createHash("sha256").update(zip).digest("hex");
if (sum !== ubol.sha256) throw new Error(`empreinte inattendue : ${sum} (attendu ${ubol.sha256})`);

const tmp = dest + ".tmp";
rmSync(tmp, { recursive: true, force: true });
mkdirSync(tmp, { recursive: true });
const zipPath = join(tmp, "..", "ubol.zip");
writeFileSync(zipPath, zip);
// tar de Windows (bsdtar) sait lire les .zip ; ailleurs, unzip.
if (process.platform === "win32") {
  execFileSync(join(process.env.SystemRoot || "C:\\Windows", "System32", "tar.exe"), ["-xf", zipPath, "-C", tmp], { stdio: "inherit" });
} else {
  execFileSync("unzip", ["-q", zipPath, "-d", tmp], { stdio: "inherit" });
}
rmSync(zipPath, { force: true });
if (!existsSync(join(tmp, "manifest.json"))) throw new Error("archive sans manifest.json");
writeFileSync(join(tmp, ".tweax-version"), ubol.sha256 + "\n");
rmSync(dest, { recursive: true, force: true });
renameSync(tmp, dest);
console.log(`uBlock Origin Lite ${ubol.version} prêt.`);
