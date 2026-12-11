// Translator helper. Never executes a contributed file: locales/<code>.json is only parsed.
//   node scripts/i18n-missing.mjs fr          lists what ui/locales/fr.json does not translate yet
//   node scripts/i18n-missing.mjs fr --new    creates ui/locales/fr.json with the English text to replace
import { readFileSync, writeFileSync, existsSync } from "node:fs";
import vm from "node:vm";

const [code, flag] = process.argv.slice(2);
if (!/^[a-z]{2}(-[A-Z]{2})?$/.test(code || "") || code === "en" || code === "de") {
  console.error("usage: node scripts/i18n-missing.mjs <code> [--new], e.g. fr or pt-BR");
  process.exit(2);
}
const read = (p) => readFileSync(new URL(p, import.meta.url), "utf8");
// en.js is part of this repository, not a contribution.
const ctx = vm.createContext({});
vm.runInContext(read("../ui/i18n.js") + "\n" + read("../ui/locales/en.js") + "\nthis.EN = LOCALES.en;", ctx, { timeout: 2000 });
const en = ctx.EN;
const file = new URL(`../ui/locales/${code}.json`, import.meta.url);

if (flag === "--new") {
  if (existsSync(file)) { console.error(`ui/locales/${code}.json already exists`); process.exit(1); }
  const patterns = Object.fromEntries(en.patterns.map(([re]) => [re.source, ""]));
  writeFileSync(file, JSON.stringify({ strings: { ...en.strings }, patterns }, null, 1) + "\n");
  console.log(`created ui/locales/${code}.json: replace the English text, fill in the pattern templates ($1, $2 …),`);
  console.log(`then add ["${code}", "<language name>"] to LANGUAGES in ui/i18n.js and "${code}" to LANGUAGES in crates/core/src/settings.rs`);
  process.exit(0);
}
if (!existsSync(file)) { console.error(`ui/locales/${code}.json does not exist yet; start with --new`); process.exit(1); }
const target = JSON.parse(readFileSync(file, "utf8"));
const missing = Object.keys(en.strings).filter((k) => !target.strings?.[k] || target.strings[k] === en.strings[k]);
for (const k of missing) console.log(JSON.stringify(k), "→", JSON.stringify(en.strings[k]));
const done = Object.values(target.patterns || {}).filter((out) => typeof out === "string" && out).length;
console.log(`\n${Object.keys(en.strings).length - missing.length}/${Object.keys(en.strings).length} strings, ${done}/${en.patterns.length} patterns`);
