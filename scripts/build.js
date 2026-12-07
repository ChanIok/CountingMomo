#!/usr/bin/env node
"use strict";

// pnpm run build 为 debug 构建，pnpm run build --release 为 release 构建。

const { spawnSync } = require("node:child_process");
const fs = require("node:fs");
const path = require("node:path");

const root = path.resolve(__dirname, "..");

const args = process.argv.slice(2);
if (args.length > 1 || (args.length === 1 && args[0] !== "--release")) {
  console.error("Usage: pnpm run build [--release]");
  process.exit(1);
}

const release = args.includes("--release");
const mode = release ? "release" : "debug";
console.log(`Building CountingMomo (${mode})`);

const cargoArgs = ["build", "--bin", "CountingMomo"];
if (release) {
  cargoArgs.push("--release");
}

const result = spawnSync("cargo", cargoArgs, { cwd: root, stdio: "inherit" });
if (result.error) {
  console.error(`Failed to run cargo: ${result.error.message}`);
  process.exit(1);
}
if (result.status !== 0) {
  process.exit(result.status ?? 1);
}

const outResources = path.join(root, "target", mode, "resources");
fs.mkdirSync(outResources, { recursive: true });
for (const name of ["scan", "categories"]) {
  fs.cpSync(path.join(root, "resources", name), path.join(outResources, name), {
    recursive: true,
  });
}
