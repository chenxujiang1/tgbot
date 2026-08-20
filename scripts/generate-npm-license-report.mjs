import { execFileSync } from "node:child_process";
import { readFileSync, writeFileSync } from "node:fs";
import { dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const repositoryRoot = resolve(dirname(fileURLToPath(import.meta.url)), "..");
const outputPath = resolve(repositoryRoot, "THIRD_PARTY_NPM_LICENSES.csv");
const checkOnly = process.argv.includes("--check");
const lock = JSON.parse(readFileSync(resolve(repositoryRoot, "package-lock.json"), "utf8"));
const npmCommand = process.platform === "win32" ? process.env.ComSpec : "npm";
const npmArguments = process.platform === "win32"
  ? ["/d", "/s", "/c", "npm.cmd ls --omit=dev --all --json"]
  : ["ls", "--omit=dev", "--all", "--json"];
const tree = JSON.parse(execFileSync(npmCommand, npmArguments, {
  cwd: repositoryRoot,
  encoding: "utf8",
  maxBuffer: 16 * 1024 * 1024,
}));

function packageNameFromLockPath(lockPath) {
  const parts = lockPath.split("/");
  const index = parts.lastIndexOf("node_modules");
  if (index < 0 || index + 1 >= parts.length) return null;
  return parts[index + 1].startsWith("@")
    ? `${parts[index + 1]}/${parts[index + 2]}`
    : parts[index + 1];
}

const metadata = new Map();
for (const [lockPath, value] of Object.entries(lock.packages)) {
  if (!lockPath) continue;
  const name = packageNameFromLockPath(lockPath);
  if (!name || !value.version) continue;
  metadata.set(`${name}@${value.version}`, {
    name,
    version: value.version,
    license: value.license ?? "",
    repository: typeof value.repository === "string" ? value.repository : value.repository?.url ?? "",
  });
}

const production = new Map();
function visitDependencies(dependencies = {}) {
  for (const [name, value] of Object.entries(dependencies)) {
    const key = `${name}@${value.version}`;
    const packageMetadata = metadata.get(key);
    if (!packageMetadata) throw new Error(`Missing lock metadata for production dependency ${key}`);
    production.set(key, packageMetadata);
    visitDependencies(value.dependencies);
  }
}
visitDependencies(tree.dependencies);

const allowedIdentifiers = new Set([
  "Apache-2.0",
  "BSD-2-Clause",
  "BSD-3-Clause",
  "ISC",
  "MIT",
  "MIT-0",
]);
const operators = new Set(["AND", "OR", "WITH"]);
for (const item of production.values()) {
  if (!item.license) throw new Error(`Missing license for production dependency ${item.name}@${item.version}`);
  const identifiers = item.license.match(/[A-Za-z0-9][A-Za-z0-9.+-]*/g) ?? [];
  const unknown = identifiers.filter(identifier => !operators.has(identifier) && !allowedIdentifiers.has(identifier));
  if (unknown.length) {
    throw new Error(`Unapproved license ${item.license} for ${item.name}@${item.version}`);
  }
}

function csv(value) {
  return `"${String(value).replaceAll('"', '""')}"`;
}
const rows = ["name,version,license,repository"];
for (const item of [...production.values()].sort((left, right) => left.name.localeCompare(right.name) || left.version.localeCompare(right.version))) {
  rows.push([item.name, item.version, item.license, item.repository].map(csv).join(","));
}
const output = `${rows.join("\n")}\n`;

if (checkOnly) {
  const current = readFileSync(outputPath, "utf8").replaceAll("\r\n", "\n");
  if (current !== output) throw new Error("THIRD_PARTY_NPM_LICENSES.csv is stale; regenerate it before release.");
  console.log(`npm production license report is current (${production.size} packages).`);
} else {
  writeFileSync(outputPath, output, "utf8");
  console.log(`Wrote ${outputPath} (${production.size} production packages).`);
}
