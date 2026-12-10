#!/usr/bin/env node
// `npx @zarpa/cli`: runs the zarpa binary of this platform's package (one of the
// optionalDependencies; npm installs only the one matching os and cpu).
// No install script, no download at run time: the binary ships in the
// platform package and its checksum is in the npm lockfile.
"use strict";

const { spawnSync } = require("node:child_process");
const platforms = require("./platforms.json");

const key = `${process.platform}-${process.arch}`;
const pkg = platforms[key];
if (!pkg) {
  console.error(
    `zarpa: no prebuilt binary for ${key}. Supported: ${Object.keys(platforms).join(", ")}.\n` +
      "Download a release archive, or build it: cargo install --git https://github.com/zarpacloud/cli",
  );
  process.exit(1);
}

let bin;
try {
  bin = require.resolve(`${pkg}/bin/zarpa${process.platform === "win32" ? ".exe" : ""}`);
} catch {
  console.error(
    `zarpa: the package ${pkg} is not installed (installed with --omit=optional or --no-optional?).\n` +
      "Reinstall zarpa with optional dependencies enabled.",
  );
  process.exit(1);
}

// Arguments go to the binary as an array: no shell ever reads them.
const run = spawnSync(bin, process.argv.slice(2), { stdio: "inherit", windowsHide: true });
if (run.error) {
  console.error(`zarpa: cannot start ${bin}: ${run.error.message}`);
  process.exit(1);
}
if (run.signal) {
  process.kill(process.pid, run.signal);
}
process.exit(run.status ?? 1);
