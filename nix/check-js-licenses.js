// Checks the output of `pnpm licenses list --json --recursive` against an
// allow list, and exits nonzero when any package carries a license outside it.
//
// Usage: node check-js-licenses.js <policy.json> <licenses.json>
//
// The policy is `{ "allow": [spdx...], "exceptions": [{ "name", "allow" }] }`.
// An exception name ending in `*` matches every package with that prefix.
// A license is an SPDX expression, and it passes when some choice through its
// `OR` branches uses only allowed licenses.

import { readFileSync } from "node:fs";

const [policyPath, licensesPath] = process.argv.slice(2);
if (!policyPath || !licensesPath) {
  console.error("usage: check-js-licenses.js <policy.json> <licenses.json>");
  process.exit(2);
}

const policy = JSON.parse(readFileSync(policyPath, "utf8"));
const licenses = JSON.parse(readFileSync(licensesPath, "utf8"));

function tokenize(expression) {
  return expression
    .replace(/[()]/g, " $& ")
    .split(/\s+/)
    .filter((token) => token !== "");
}

// Parses an SPDX expression into a tree of `or`, `and` and `license` nodes.
// `WITH` binds tighter than `AND`, which binds tighter than `OR`.
function parse(expression) {
  const tokens = tokenize(expression);
  let position = 0;

  const peek = () => tokens[position];
  const next = () => tokens[position++];

  function parseOr() {
    const terms = [parseAnd()];
    while (peek() === "OR") {
      next();
      terms.push(parseAnd());
    }
    return terms.length === 1 ? terms[0] : { or: terms };
  }

  function parseAnd() {
    const terms = [parseWith()];
    while (peek() === "AND") {
      next();
      terms.push(parseWith());
    }
    return terms.length === 1 ? terms[0] : { and: terms };
  }

  function parseWith() {
    if (peek() === "(") {
      next();
      const inner = parseOr();
      if (next() !== ")") {
        throw new Error(`unbalanced parentheses in "${expression}"`);
      }
      return inner;
    }
    const id = next();
    if (id === undefined || ["AND", "OR", "WITH", ")"].includes(id)) {
      throw new Error(`expected a license in "${expression}"`);
    }
    if (peek() === "WITH") {
      next();
      const exception = next();
      if (exception === undefined) {
        throw new Error(`expected an exception in "${expression}"`);
      }
      return { license: `${id} WITH ${exception}` };
    }
    return { license: id };
  }

  const tree = parseOr();
  if (position !== tokens.length) {
    throw new Error(`unexpected "${peek()}" in "${expression}"`);
  }
  return tree;
}

function satisfied(tree, allowed) {
  if (tree.or) return tree.or.some((term) => satisfied(term, allowed));
  if (tree.and) return tree.and.every((term) => satisfied(term, allowed));
  return allowed.has(tree.license);
}

function nameMatches(pattern, name) {
  return pattern.endsWith("*")
    ? name.startsWith(pattern.slice(0, -1))
    : name === pattern;
}

const allow = new Set(policy.allow);
const usedExceptions = new Set();
const failures = [];
let checked = 0;

for (const [license, packages] of Object.entries(licenses)) {
  for (const pkg of packages) {
    checked += 1;
    const allowed = new Set(allow);
    for (const exception of policy.exceptions) {
      if (nameMatches(exception.name, pkg.name)) {
        exception.allow.forEach((id) => allowed.add(id));
        usedExceptions.add(exception.name);
      }
    }

    let ok;
    try {
      ok = satisfied(parse(license), allowed);
    } catch (error) {
      failures.push(`${pkg.name}@${pkg.versions.join(",")}: ${error.message}`);
      continue;
    }
    if (!ok) {
      failures.push(`${pkg.name}@${pkg.versions.join(",")}: ${license}`);
    }
  }
}

for (const exception of policy.exceptions) {
  if (!usedExceptions.has(exception.name)) {
    console.warn(`warning: exception for ${exception.name} matched nothing`);
  }
}

if (checked === 0) {
  console.error("error: no packages were listed, so nothing was checked");
  process.exit(1);
}

if (failures.length > 0) {
  console.error(
    `error: ${failures.length} package(s) carry a disallowed license`,
  );
  failures.forEach((failure) => console.error(`  ${failure}`));
  process.exit(1);
}

console.log(`${checked} packages checked, all licenses allowed`);
