<p align="right">
  <a href="./README.md">简体中文</a> · <a href="./README.zh-TW.md">繁體中文</a> · <strong>English</strong>
</p>

<h1 align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="./assets/readme/hero-en-dark.svg">
    <img src="./assets/readme/hero-en.svg" width="100%" alt="ZeroLaunch-rs: type fast, mistype, still launches.">
  </picture>
</h1>

<p align="center">
  A Windows keyboard launcher with built-in typo tolerance and anti-crowding ranking.<br>
  Runs fully locally, every setting has a UI, ready out of the box.
</p>

<p align="center">
  <a href="https://github.com/ghost-him/ZeroLaunch-rs/releases/latest"><img src="https://img.shields.io/github/v/release/ghost-him/ZeroLaunch-rs?label=release&color=0E7C74" alt="Latest release"></a>
  <img src="https://img.shields.io/badge/platform-Windows-0078D6" alt="Platform: Windows">
  <a href="./LICENSE.txt"><img src="https://img.shields.io/badge/license-GPL--3.0--only-blue" alt="License: GPL-3.0-only"></a>
  <a href="https://github.com/ghost-him/ZeroLaunch-rs/stargazers"><img src="https://img.shields.io/github/stars/ghost-him/ZeroLaunch-rs?style=social" alt="GitHub Stars"></a>
  <a href="https://gitee.com/ghost-him/ZeroLaunch-rs/stargazers"><img src="https://gitee.com/ghost-him/ZeroLaunch-rs/badge/star.svg?theme=white" alt="Gitee Stars"></a>
</p>

<p align="center">
  <a href="#demo">Demo</a> ·
  <a href="#why">Why it's different</a> ·
  <a href="#install">Install</a> ·
  <a href="#features">What it does</a> ·
  <a href="#extend">Extend</a> ·
  <a href="#docs">Docs</a>
</p>

---

<a id="demo"></a>

## Demo

First type `ch` and `stea` normally, then deliberately mistype `chrome` as `chormfe` and `vhcomre` — Google Chrome is still ranked first:

<p align="center">
  <img src="./assets/readme/demo.webp" width="760" alt="ZeroLaunch-rs screen recording: first searching ch and stea normally, then mistyping chrome as chormfe and vhcomre; the top result is still Google Chrome. (the recorded UI is in Simplified Chinese)">
</p>

---

<a id="why"></a>

## Why it's different: the standard matching algorithm

Most launchers only do prefix matching or simple subsequence matching by default: mistype one letter or swap two keys, and the result disappears or drops to the bottom.

ZeroLaunch-rs uses a self-developed **standard search engine** by default, scoring each result three ways:

- **Shortest edit distance**: tolerates missing, extra, and swapped adjacent characters (e.g. `chorem` → `chrome`).
- **Character bigram BM25**: weights letter combinations by rarity so common combinations don't drown out the rest (default term-frequency saturation `k1 = 1.2`, length normalization `b = 0.3`, tuned for short app names).
- **KMP first-character and substring matching**: handles exact input and prefix matches.

It also ships **Launchy-style** and **Skim-style** engines as alternatives, switchable in settings at any time.

### How it differs from common launchers

| Dimension | ZeroLaunch-rs | Common launchers |
| :--- | :--- | :--- |
| **Typo tolerance** | Three-way scoring by default (edit distance + BM25 + KMP); mistyped letters still rank near the top | Rely on prefix, substring, or subsequence matching; typos miss results |
| **Chinese and abbreviations** | Auto-generates pinyin, initials, case abbreviations as keywords, compatible with typo tolerance | Manual setup or basic pinyin only |
| **Habit ranking** | Considers launch count, recent use, and query history; **the worse the match, the steeper the habit bonus discount**, so frequent apps don't crowd out exact matches | Pins by frequency alone; unrelated frequent apps easily take the top spots |
| **Search pipeline** | Data sources, content processing, search engines, score boosters, and executors can each be toggled or replaced | Fixed flow, hard to replace parts |
| **Plugin isolation** | Third-party plugins run in separate child processes; a crash doesn't affect the main program | In-process plugins; one plugin crash can take down the whole app |
| **Setup effort** | Every setting has a graphical UI, works out of the box; runs fully locally | Requires hand-written config files or plugin scripts |

<details>
<summary>View the search pipeline</summary>

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="./assets/readme/pipeline-en-dark.svg">
    <img src="./assets/readme/pipeline-en.svg" width="100%" alt="Matching pipeline: input → keyword optimization → candidate sources → scoring and ranking → action execution">
  </picture>
</p>

</details>

---

<a id="install"></a>

## Install and use

### 1. winget (recommended)

```powershell
winget install ghost-him.ZeroLaunch-rs
```

### 2. Manual download

Go to [GitHub Releases](https://github.com/ghost-him/ZeroLaunch-rs/releases/latest) or [Gitee Releases](https://gitee.com/ghost-him/ZeroLaunch-rs/releases) (both provide `x64` and `arm64`):

- **Installer**: download `zerolaunch-rs_*_x64_en-US.msi` (choose `arm64` on ARM devices).
- **Portable**: download `ZeroLaunch-portable-*-x64.zip`, unzip and run directly.

### 3. Basic usage

Press <kbd>Alt</kbd>+<kbd>Space</kbd> to bring up the search box → type a keyword → press <kbd>Enter</kbd> to launch (<kbd>Ctrl</kbd>+<kbd>Enter</kbd> runs as administrator, <kbd>Shift</kbd>+<kbd>Enter</kbd> wakes an already open window).

Data is stored by default in `C:\Users\<user-name>\.ZeroLaunch-rs\` (the portable build keeps it next to the executable). No usage data is uploaded; see [PRIVACY.md](./PRIVACY.md) for details.

---

<a id="features"></a>

## What it does

| Category | Built-in capabilities |
| :--- | :--- |
| **Search scope** | Classic and Store apps, desktop/Start menu programs, Chromium-based browser bookmarks, custom commands and web pages, built-in commands (`设置` / `刷新` / `注册` / `游戏` / `退出` — or `settings` / `refresh` / `reshortcut` / `gamemode` / `exit`) |
| **Direct input** | `= 12*8` calculator · `> ping 1.1.1.1` runs in cmd · `fy / tr / 翻译 你好` translation (requires a configured model) · a trailing space on a path/URL opens it directly |
| **Ranking and stats** | Aliases, stable bias, block rules, search hit statistics (top-result hit rate, classic algorithm match rate, JSON export) |
| **Customization and helpers** | Light/dark/follow system, color and font customization, record-and-edit all shortcuts, log export, settings page "Ask AI" (reads local docs and current config only) |

---

<a id="extend"></a>

## Extend and ecosystem

- **Plugin market and third-party plugins**: browse and install community plugins under "Settings → Plugin market" (e.g. Everything file search, AI semantic search). Plugins run in separate child processes; installation checks the manifest and protocol major version (currently `2.0`).
- **Rust SDK**: official [`crates/plugin-sdk-rust`](./crates/plugin-sdk-rust/README.md) and [`crates/plugin-api`](./crates/plugin-api/README.md) supporting custom data sources, search engines, scorers, and panel plugins.
- **Local CLI (`zl`)**: download `zerolaunch-cli_*.exe` from Releases and rename it to `zl.exe`. Supports `query`, `session`, `plugins`, `config` (run with no arguments to check whether it is online); prefix `-j` for JSON output, convenient for scripts or AI tools.

---

<a id="docs"></a>

## Docs and community

Full documentation has moved to the **[Wiki manual](https://github.com/ghost-him/ZeroLaunch-rs/wiki)**:

- [Search algorithm](https://github.com/ghost-him/ZeroLaunch-rs/wiki/%E6%90%9C%E7%B4%A2%E7%AE%97%E6%B3%95) · [Pinyin and fuzzy matching](https://github.com/ghost-him/ZeroLaunch-rs/wiki/%E6%8B%BC%E9%9F%B3%E4%B8%8E%E6%A8%A1%E7%B3%8A%E5%8C%B9%E9%85%8D) · [Result ranking](https://github.com/ghost-him/ZeroLaunch-rs/wiki/%E7%BB%93%E6%9E%9C%E6%8E%92%E5%BA%8F)
- [Search window interaction](https://github.com/ghost-him/ZeroLaunch-rs/wiki/%E6%90%9C%E7%B4%A2%E7%AA%97%E5%8F%A3%E4%BA%A4%E4%BA%92) · [Custom shortcuts](https://github.com/ghost-him/ZeroLaunch-rs/wiki/%E5%BF%AB%E6%8D%B7%E9%94%AE%E8%87%AA%E5%AE%9A%E4%B9%89) · [Privacy and data control](https://github.com/ghost-him/ZeroLaunch-rs/wiki/%E9%9A%90%E7%A7%81%E4%B8%8E%E6%95%B0%E6%8D%AE%E6%8E%A7%E5%88%B6)
- [Third-party plugin system](https://github.com/ghost-him/ZeroLaunch-rs/wiki/%E7%AC%AC%E4%B8%89%E6%96%B9%E6%8F%92%E4%BB%B6%E7%B3%BB%E7%BB%9F) · [Plugin development SDK](https://github.com/ghost-him/ZeroLaunch-rs/wiki/%E6%8F%92%E4%BB%B6%E5%BC%80%E5%8F%91SDK) · [CLI command-line query](https://github.com/ghost-him/ZeroLaunch-rs/wiki/CLI%E5%91%BD%E4%BB%A4%E8%A1%8C%E6%9F%A5%E8%AF%A2)

Report issues and chat: [Issues](https://github.com/ghost-him/ZeroLaunch-rs/issues) · [Discussions](https://github.com/ghost-him/ZeroLaunch-rs/discussions) · Contribute: [CONTRIBUTING.md](./CONTRIBUTING.md)

## Star history

<p align="center">
  <a href="https://star-history.dera.page/#ghost-him/zerolaunch-rs&Date"><img src="https://star-history.dera.page/svg?repos=ghost-him/zerolaunch-rs&type=Date" alt="Star history chart"></a>
</p>

## Sponsors

<table>
  <tr>
    <td width="56" align="center" valign="middle">
      <a href="https://signpath.io" target="_blank" rel="noopener noreferrer">
        <img src="./assets/readme/signpath-icon.png" width="38" height="38" alt="SignPath Logo">
      </a>
    </td>
    <td align="left" valign="middle">
      Free code signing for the Windows platform is provided by <a href="https://signpath.io" target="_blank" rel="noopener noreferrer"><b>SignPath.io</b></a>, with certificates from <a href="https://signpath.org" target="_blank" rel="noopener noreferrer"><b>SignPath Foundation</b></a>.
    </td>
  </tr>
</table>

## License

The main program is licensed under `GPL-3.0-only` (see [`LICENSE.txt`](./LICENSE.txt)). The plugin SDK (`zerolaunch-plugin-api`, `zerolaunch-plugin-host`, `zerolaunch-plugin-sdk-rust`, etc.) is licensed under `Apache-2.0`; third-party plugins are not restricted by the main program's license.
