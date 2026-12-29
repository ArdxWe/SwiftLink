import { execFileSync } from "node:child_process";
import { fileURLToPath } from "node:url";
process.chdir(fileURLToPath(new URL(".", import.meta.url)));
const dry = process.argv.includes("--dry-run");
execFileSync("./node_modules/.bin/wrangler", ["deploy", ...(dry ? ["--dry-run"] : [])], {
  env: { ...process.env, WRANGLER_SEND_METRICS:"false", WRANGLER_HIDE_BANNER:"true" },
  stdio: "inherit",
});
