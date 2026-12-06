#!/usr/bin/env node
// 校验 Vite 入口 HTML（根目录 *.html，以及构建后的 dist/*.html）里没有内联 <style>/<script>。
//
// 为什么必须禁止：Tauri 生产构建会对 HTML 资产执行 tauri-utils html2::inject_nonce_token，
// 给每个内联 <style> 打上 `nonce`（并在响应头 style-src 里追加 'nonce-…'）。按 CSP 规范，
// 一个指令里只要出现 nonce/hash，'unsafe-inline' 就被忽略——naive-ui 是运行时 css-in-js，
// 注入的 <style> 不带 nonce，会被整片拦截，表现为设置页完全无样式（v1.5.10 的真实故障）。
// 内联 <script> 同理（script-src）。
//
// 失效点：入口 HTML 变更；触发者：CI（.github/workflows/ci.yml 的 Entry HTML CSP guard）。
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");

/** 收集待检查的 HTML：仓库根入口 + 已构建的 dist 产物（存在才检查）。 */
function targets() {
  const entries = fs
    .readdirSync(ROOT)
    .filter((name) => name.endsWith(".html"))
    .map((name) => path.join(ROOT, name));
  const distDir = path.join(ROOT, "dist");
  const built = fs.existsSync(distDir)
    ? fs
        .readdirSync(distDir)
        .filter((name) => name.endsWith(".html"))
        .map((name) => path.join(distDir, name))
    : [];
  return [...entries, ...built];
}

/** 行号：按命中位置之前的换行计数。 */
function lineOf(text, index) {
  return text.slice(0, index).split("\n").length;
}

const STYLE = /<style\b[^>]*>/gi;
const INLINE_SCRIPT = /<script\b(?![^>]*\bsrc\s*=)[^>]*>/gi;

const violations = [];
for (const file of targets()) {
  const raw = fs.readFileSync(file, "utf8");
  // 注释里的示例写法不算违规
  const text = raw.replace(/<!--[\s\S]*?-->/g, (comment) => comment.replace(/[^\n]/g, " "));
  for (const [re, kind] of [
    [STYLE, "内联 <style>"],
    [INLINE_SCRIPT, "内联 <script>"],
  ]) {
    for (const match of text.matchAll(re)) {
      violations.push(`${path.relative(ROOT, file)}:${lineOf(text, match.index)} ${kind}: ${match[0]}`);
    }
  }
}

if (violations.length > 0) {
  console.error("入口 HTML 含内联样式/脚本，会让 Tauri 注入 nonce 并使 CSP 的 'unsafe-inline' 失效：");
  for (const v of violations) console.error(`  - ${v}`);
  console.error("");
  console.error("改法：把样式/脚本移到独立文件（<link rel=\"stylesheet\"> 或 <script type=\"module\" src>）。");
  console.error("参考 src-ui/styles/bootSplash.css、setting_window.html（v1.5.10 设置页裸样式的成因）。");
  process.exit(1);
}

console.log(`入口 HTML 检查通过：${targets().map((f) => path.relative(ROOT, f)).join(", ")}`);
