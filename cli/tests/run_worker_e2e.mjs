import fs from "node:fs";
import path from "node:path";
import { spawnSync } from "node:child_process";
import { fileURLToPath, pathToFileURL } from "node:url";

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const cliRoot = path.resolve(__dirname, "..");

async function loadEsbuild() {
  const candidates = [
    path.resolve(cliRoot, "..", "frontend", "node_modules", "esbuild", "lib", "main.js"),
    path.join(cliRoot, "node_modules", "esbuild", "lib", "main.js")
  ];
  for (const candidate of candidates) {
    if (fs.existsSync(candidate)) {
      const mod = await import(pathToFileURL(candidate).href);
      return mod.default ?? mod;
    }
  }
  const mod = await import("esbuild");
  return mod.default ?? mod;
}

const esbuild = await loadEsbuild();
const outDir = path.join(cliRoot, "target", "worker-e2e-dist");
fs.rmSync(outDir, { recursive: true, force: true });
fs.mkdirSync(outDir, { recursive: true });

const wasmSrc = path.resolve(
  cliRoot,
  "..",
  "frontend",
  "src",
  "services",
  "gpsl0",
  "gpsl0_wasm.wasm"
);
fs.copyFileSync(wasmSrc, path.join(outDir, "gpsl0_wasm.wasm"));

const outFile = path.join(outDir, "worker_e2e.test.mjs");
await esbuild.build({
  entryPoints: [path.join(__dirname, "worker_e2e.test.ts")],
  outfile: outFile,
  bundle: true,
  platform: "node",
  format: "esm",
  target: "node20",
  logLevel: "silent"
});

const res = spawnSync(process.execPath, ["--test", outFile], {
  stdio: "inherit",
  cwd: cliRoot
});

process.exit(res.status ?? 1);
