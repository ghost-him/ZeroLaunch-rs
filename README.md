<p align="right">
  <strong>简体中文</strong> · <a href="./README.zh-TW.md">繁體中文</a> · <a href="./README.en.md">English</a>
</p>

<h1 align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="./assets/readme/hero-dark.svg">
    <img src="./assets/readme/hero.svg" width="100%" alt="ZeroLaunch-rs：敲得快、敲错了，照样启动。">
  </picture>
</h1>

<p align="center">
  默认带拼写容错与防挤占排序的 Windows 键盘启动器。<br>
  纯本地运行，全部设置可视化，装上就能用。
</p>

<p align="center">
  <a href="https://github.com/ghost-him/ZeroLaunch-rs/releases/latest"><img src="https://img.shields.io/github/v/release/ghost-him/ZeroLaunch-rs?label=release&color=0E7C74" alt="最新版本"></a>
  <img src="https://img.shields.io/badge/platform-Windows-0078D6" alt="平台：Windows">
  <a href="./LICENSE.txt"><img src="https://img.shields.io/badge/license-GPL--3.0--only-blue" alt="许可证：GPL-3.0-only"></a>
  <a href="https://github.com/ghost-him/ZeroLaunch-rs/stargazers"><img src="https://img.shields.io/github/stars/ghost-him/ZeroLaunch-rs?style=social" alt="GitHub Stars"></a>
  <a href="https://gitee.com/ghost-him/ZeroLaunch-rs/stargazers"><img src="https://gitee.com/ghost-him/ZeroLaunch-rs/badge/star.svg?theme=white" alt="Gitee Stars"></a>
</p>

<p align="center">
  <a href="#demo">演示</a> ·
  <a href="#why">核心差异</a> ·
  <a href="#install">安装</a> ·
  <a href="#features">能做什么</a> ·
  <a href="#extend">扩展</a> ·
  <a href="#docs">文档</a>
</p>

---

<a id="demo"></a>

## 实操演示

先正常输入 `ch`、`stea`，再故意把 `chrome` 打成 `chormfe`、`vhcomre`——Google Chrome 依然排在第一位：

<p align="center">
  <img src="./assets/readme/demo.webp" width="760" alt="ZeroLaunch-rs 实操录屏：先正常搜索 ch、stea，再故意将 chrome 输错为 chormfe、vhcomre，结果第一位仍为 Google Chrome。">
</p>

---

<a id="why"></a>

## 核心差异：标准匹配算法

大多数启动器默认只做前缀匹配或简单子序列匹配：名字打错一个字母、两个键敲反，结果就会消失或掉到末尾。

ZeroLaunch-rs 默认使用自研的**标准搜索引擎**，同时算三项分：

- **最短编辑距离**：容忍漏打、多打和相邻字符交换（如 `chorem` → `chrome`）。
- **字符 bigram BM25**：按字母组合的稀有度加权，避免常见组合喧宾夺主（默认词频饱和 `k1 = 1.2`、长度归一化 `b = 0.3`，针对短程序名调校）。
- **KMP 首字符与子串匹配**：照顾精确输入和前缀匹配。

同时也内置了 **Launchy 风格**与 **Skim 风格**两种可选引擎，可在设置里随时切换。

### 与常见启动器的不同

| 维度 | ZeroLaunch-rs | 常见启动器 |
| :--- | :--- | :--- |
| **拼写容错** | 默认三路打分（编辑距离 + BM25 + KMP），敲错字母仍能靠前命中 | 依赖前缀、子串或子序列匹配，敲错容易漏召回 |
| **中文与缩写** | 自动生成拼音、首字母、大小写缩写等关键词，可叠加容错 | 需手动配置或仅支持基础拼音 |
| **习惯排序** | 参考启动次数、近期使用和查询记录；**匹配越不准，习惯加分打折越狠**，避免高频软件挤掉精确结果 | 单纯按频率置顶，无关高频应用容易占前排 |
| **搜索管道** | 数据源、内容处理、搜索引擎、评分增强、执行器均可单独开关或替换 | 流程固定，难以局部替换 |
| **插件隔离** | 第三方插件运行在独立子进程，崩溃不影响主程序 | 同进程插件，一个插件崩溃可能连带退出主程序 |
| **上手门槛** | 全部设置都有图形界面，开箱即用；纯本地运行 | 依赖手写配置文件或插件脚本 |

<details>
<summary>查看搜索管道流程</summary>

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="./assets/readme/pipeline-dark.svg">
    <img src="./assets/readme/pipeline.svg" width="100%" alt="匹配管线：输入 → 关键词优化 → 候选来源 → 打分排序 → 执行动作">
  </picture>
</p>

</details>

---

<a id="install"></a>

## 安装与使用

### 1. winget（推荐）

```powershell
winget install ghost-him.ZeroLaunch-rs
```

### 2. 手动下载

前往 [GitHub Releases](https://github.com/ghost-him/ZeroLaunch-rs/releases/latest) 或 [Gitee Releases](https://gitee.com/ghost-him/ZeroLaunch-rs/releases)（均提供 `x64` 与 `arm64`）：

- **安装版**：下载 `zerolaunch-rs_*_x64_en-US.msi`（ARM 设备选 `arm64`）。
- **便携版**：下载 `ZeroLaunch-portable-*-x64.zip`，解压后直接运行。

### 3. 基本操作

按 <kbd>Alt</kbd>+<kbd>Space</kbd> 唤出搜索框 → 输入关键词 → 按 <kbd>Enter</kbd> 启动（<kbd>Ctrl</kbd>+<kbd>Enter</kbd> 管理员运行，<kbd>Shift</kbd>+<kbd>Enter</kbd> 唤醒已打开窗口）。

数据默认保存在 `C:\Users\<用户名>\.ZeroLaunch-rs\`（便携版保存在程序目录），不上传任何使用数据，详见 [PRIVACY.md](./PRIVACY.md)。

---

<a id="features"></a>

## 能做什么

| 类别 | 内置能力 |
| :--- | :--- |
| **搜索范围** | 传统与商店应用、桌面/开始菜单程序、Chromium 系浏览器书签、自定义命令与网页、内置命令（`设置` / `刷新` / `注册` / `游戏` / `退出`） |
| **直接输入** | `= 12*8` 计算器 · `> ping 1.1.1.1` 在 cmd 运行 · `fy / tr / 翻译 你好` 翻译（需自配模型） · 路径/网址末尾加空格直开 |
| **排序与统计** | 别名、稳定偏差、屏蔽规则、搜索命中统计（首位命中率、传统算法匹配率、导出 JSON） |
| **定制与辅助** | 浅色/深色/跟随系统、配色与字体定制、全部快捷键录制修改、日志导出、设置页「问 AI」（只读本地说明与当前配置） |

---

<a id="extend"></a>

## 扩展与生态

- **插件市场与第三方插件**：在「设置 → 插件市场」浏览并安装社区插件（如 Everything 文件搜索、AI 语义搜索等）。插件运行在独立子进程，安装时会校验清单和协议大版本（当前 `2.0`）。
- **Rust SDK**：官方提供 [`crates/plugin-sdk-rust`](./crates/plugin-sdk-rust/README.md) 与 [`crates/plugin-api`](./crates/plugin-api/README.md)，支持自定义数据源、搜索引擎、评分器与面板插件。
- **本地 CLI（`zl`）**：从 Releases 下载 `zerolaunch-cli_*.exe` 改名为 `zl.exe`，支持 `query`、`session`、`plugins`、`config`（无参数可检查是否在线），前置 `-j` 输出 JSON，方便脚本或 AI 工具调用。

---

<a id="docs"></a>

## 文档与社区

完整说明已迁移到 **[Wiki 使用手册](https://github.com/ghost-him/ZeroLaunch-rs/wiki)**：

- [搜索算法](https://github.com/ghost-him/ZeroLaunch-rs/wiki/%E6%90%9C%E7%B4%A2%E7%AE%97%E6%B3%95) · [拼音与模糊匹配](https://github.com/ghost-him/ZeroLaunch-rs/wiki/%E6%8B%BC%E9%9F%B3%E4%B8%8E%E6%A8%A1%E7%B3%8A%E5%8C%B9%E9%85%8D) · [结果排序](https://github.com/ghost-him/ZeroLaunch-rs/wiki/%E7%BB%93%E6%9E%9C%E6%8E%92%E5%BA%8F)
- [搜索窗口交互](https://github.com/ghost-him/ZeroLaunch-rs/wiki/%E6%90%9C%E7%B4%A2%E7%AA%97%E5%8F%A3%E4%BA%A4%E4%BA%92) · [快捷键自定义](https://github.com/ghost-him/ZeroLaunch-rs/wiki/%E5%BF%AB%E6%8D%B7%E9%94%AE%E8%87%AA%E5%AE%9A%E4%B9%89) · [隐私与数据控制](https://github.com/ghost-him/ZeroLaunch-rs/wiki/%E9%9A%90%E7%A7%81%E4%B8%8E%E6%95%B0%E6%8D%AE%E6%8E%A7%E5%88%B6)
- [第三方插件系统](https://github.com/ghost-him/ZeroLaunch-rs/wiki/%E7%AC%AC%E4%B8%89%E6%96%B9%E6%8F%92%E4%BB%B6%E7%B3%BB%E7%BB%9F) · [插件开发 SDK](https://github.com/ghost-him/ZeroLaunch-rs/wiki/%E6%8F%92%E4%BB%B6%E5%BC%80%E5%8F%91SDK) · [CLI 命令行查询](https://github.com/ghost-him/ZeroLaunch-rs/wiki/CLI%E5%91%BD%E4%BB%A4%E8%A1%8C%E6%9F%A5%E8%AF%A2)

反馈问题与交流：[Issues](https://github.com/ghost-him/ZeroLaunch-rs/issues) · [Discussions](https://github.com/ghost-him/ZeroLaunch-rs/discussions) · 参与开发：[CONTRIBUTING.md](./CONTRIBUTING.md)

## Star 历史

<p align="center">
  <a href="https://star-history.dera.page/#ghost-him/zerolaunch-rs&Date"><img src="https://star-history.dera.page/svg?repos=ghost-him/zerolaunch-rs&type=Date" alt="Star 历史曲线"></a>
</p>

## 赞助商

<table>
  <tr>
    <td width="56" align="center" valign="middle">
      <a href="https://signpath.io" target="_blank" rel="noopener noreferrer">
        <img src="./assets/readme/signpath-icon.png" width="38" height="38" alt="SignPath Logo">
      </a>
    </td>
    <td align="left" valign="middle">
      Windows 平台的免费代码签名由 <a href="https://signpath.io" target="_blank" rel="noopener noreferrer"><b>SignPath.io</b></a> 提供，证书由 <a href="https://signpath.org" target="_blank" rel="noopener noreferrer"><b>SignPath Foundation</b></a> 提供。
    </td>
  </tr>
</table>

## 许可证

主程序采用 `GPL-3.0-only`（见 [`LICENSE.txt`](./LICENSE.txt)）。插件 SDK（`zerolaunch-plugin-api`、`zerolaunch-plugin-host`、`zerolaunch-plugin-sdk-rust` 等）采用 `Apache-2.0`，第三方插件不受主程序许可证限制。
