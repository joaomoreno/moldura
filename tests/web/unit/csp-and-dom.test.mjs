import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { describe, it } from "node:test";
import { fileURLToPath } from "node:url";

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const WEB_DIR = path.resolve(__dirname, "../../../web");

const indexHtml = fs.readFileSync(path.join(WEB_DIR, "index.html"), "utf8");
const stylesCss = fs.readFileSync(path.join(WEB_DIR, "styles.css"), "utf8");
const jsFiles = fs
  .readdirSync(WEB_DIR)
  .filter((f) => f.endsWith(".js"))
  .map((f) => ({ name: f, content: fs.readFileSync(path.join(WEB_DIR, f), "utf8") }));

describe("web/ CSP and offline self-containment", () => {
  it("index.html has no inline scripts, inline style attributes, on* handlers, or external URLs", () => {
    // Allow only <script type="module" src="./app.js"></script> (empty body).
    const scriptTags = [...indexHtml.matchAll(/<script\b([^>]*)>([\s\S]*?)<\/script>/gi)];
    assert.ok(scriptTags.length >= 1);
    for (const [, attrs, body] of scriptTags) {
      assert.match(attrs, /\bsrc=["']\.\/[^"']+["']/i, `script must use local src: ${attrs}`);
      assert.equal(body.trim(), "", "inline <script> body violates CSP");
    }

    assert.equal(/\sstyle\s*=/i.test(indexHtml), false, "inline style= attribute violates CSP");
    assert.equal(/\son[a-z]+\s*=/i.test(indexHtml), false, "inline on*= handler violates CSP");
    assert.equal(/https?:\/\//i.test(indexHtml), false, "external URL found in index.html");
  });

  it("styles.css has no external URLs", () => {
    assert.equal(/https?:\/\//i.test(stylesCss), false, "external URL found in styles.css");
  });

  it("every document.getElementById(...) in web/*.js exists in web/index.html", () => {
    const htmlIds = new Set([...indexHtml.matchAll(/\bid=["']([^"']+)["']/g)].map((m) => m[1]));
    const missing = [];

    for (const { name, content } of jsFiles) {
      for (const match of content.matchAll(/document\.getElementById\(\s*["']([^"']+)["']\s*\)/g)) {
        const id = match[1];
        if (!htmlIds.has(id)) {
          missing.push(`${name}: #${id}`);
        }
      }
    }

    assert.deepEqual(missing, [], `Missing DOM IDs in index.html: ${missing.join(", ")}`);
  });
});
