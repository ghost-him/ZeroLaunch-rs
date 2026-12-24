<p align="right">
  <a href="./README.md">简体中文</a> · <strong>繁體中文</strong> · <a href="./README.en.md">English</a>
</p>

<h1 align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="./assets/readme/hero-zh-TW-dark.svg">
    <img src="./assets/readme/hero-zh-TW.svg" width="100%" alt="ZeroLaunch-rs：敲得快、敲錯了，照樣啟動。">
  </picture>
</h1>

<p align="center">
  預設帶拼寫容錯與防擠佔排序的 Windows 鍵盤啟動器。<br>
  純本機執行，全部設定視覺化，裝上就能用。
</p>

<p align="center">
  <a href="https://github.com/ghost-him/ZeroLaunch-rs/releases/latest"><img src="https://img.shields.io/github/v/release/ghost-him/ZeroLaunch-rs?label=release&color=0E7C74" alt="最新版本"></a>
  <img src="https://img.shields.io/badge/platform-Windows-0078D6" alt="平台：Windows">
  <a href="./LICENSE.txt"><img src="https://img.shields.io/badge/license-GPL--3.0--only-blue" alt="授權條款：GPL-3.0-only"></a>
  <a href="https://github.com/ghost-him/ZeroLaunch-rs/stargazers"><img src="https://img.shields.io/github/stars/ghost-him/ZeroLaunch-rs?style=social" alt="GitHub Stars"></a>
  <a href="https://gitee.com/ghost-him/ZeroLaunch-rs/stargazers"><img src="https://gitee.com/ghost-him/ZeroLaunch-rs/badge/star.svg?theme=white" alt="Gitee Stars"></a>
</p>

<p align="center">
  <a href="#demo">演示</a> ·
  <a href="#why">核心差異</a> ·
  <a href="#install">安裝</a> ·
  <a href="#features">能做什麼</a> ·
  <a href="#extend">擴充</a> ·
  <a href="#docs">文件</a>
</p>

---

<a id="demo"></a>

## 實操演示

先正常輸入 `ch`、`stea`，再故意把 `chrome` 打成 `chormfe`、`vhcomre`——Google Chrome 依然排在第一位：

<p align="center">
  <img src="./assets/readme/demo.webp" width="760" alt="ZeroLaunch-rs 實操錄影：先正常搜尋 ch、stea，再故意將 chrome 輸錯為 chormfe、vhcomre，結果第一位仍為 Google Chrome。">
</p>

---

<a id="why"></a>

## 核心差異：標準匹配演算法

大多數啟動器預設只做前綴匹配或簡單子序列匹配：名稱打錯一個字母、兩個鍵敲反，結果就會消失或掉到末尾。

ZeroLaunch-rs 預設使用自研的**標準搜尋引擎**，同時算三項分：

- **最短編輯距離**：容忍漏打、多打和相鄰字元互換（如 `chorem` → `chrome`）。
- **字元 bigram BM25**：按字母組合的稀有度加權，避免常見組合喧賓奪主（預設詞頻飽和 `k1 = 1.2`、長度歸一化 `b = 0.3`，針對短程式名調校）。
- **KMP 首字元與子字串匹配**：照顧精確輸入和前綴匹配。

同時也內建了 **Launchy 風格**與 **Skim 風格**兩種可選引擎，可在設定裡隨時切換。

### 與常見啟動器的不同

| 維度 | ZeroLaunch-rs | 常見啟動器 |
| :--- | :--- | :--- |
| **拼寫容錯** | 預設三路評分（編輯距離 + BM25 + KMP），敲錯字母仍能靠前命中 | 依賴前綴、子字串或子序列匹配，敲錯容易漏召回 |
| **中文與縮寫** | 自動生成拼音、首字母、大小寫縮寫等關鍵字，可疊加容錯 | 需手動設定或僅支援基礎拼音 |
| **習慣排序** | 參考啟動次數、近期使用和查詢紀錄；**匹配越不準，習慣加分打折越狠**，避免高頻軟體擠掉精確結果 | 單純按頻率置頂，無關高頻應用容易佔前排 |
| **搜尋管道** | 資料來源、內容處理、搜尋引擎、評分增強、執行器均可單獨開關或替換 | 流程固定，難以局部替換 |
| **外掛隔離** | 第三方外掛執行在獨立子行程，崩潰不影響主程式 | 同行程外掛，一個外掛崩潰可能連帶退出主程式 |
| **上手門檻** | 全部設定都有圖形介面，開箱即用；純本機執行 | 依賴手寫設定檔或外掛腳本 |

<details>
<summary>查看搜尋管道流程</summary>

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="./assets/readme/pipeline-zh-TW-dark.svg">
    <img src="./assets/readme/pipeline-zh-TW.svg" width="100%" alt="比對管線：輸入 → 關鍵字最佳化 → 候選來源 → 評分排序 → 執行動作">
  </picture>
</p>

</details>

---

<a id="install"></a>

## 安裝與使用

### 1. winget（推薦）

```powershell
winget install ghost-him.ZeroLaunch-rs
```

### 2. 手動下載

前往 [GitHub Releases](https://github.com/ghost-him/ZeroLaunch-rs/releases/latest) 或 [Gitee Releases](https://gitee.com/ghost-him/ZeroLaunch-rs/releases)（均提供 `x64` 與 `arm64`）：

- **安裝版**：下載 `zerolaunch-rs_*_x64_en-US.msi`（ARM 裝置選 `arm64`）。
- **可攜版**：下載 `ZeroLaunch-portable-*-x64.zip`，解壓後直接執行。

### 3. 基本操作

按 <kbd>Alt</kbd>+<kbd>Space</kbd> 喚出搜尋框 → 輸入關鍵字 → 按 <kbd>Enter</kbd> 啟動（<kbd>Ctrl</kbd>+<kbd>Enter</kbd> 以管理員身分執行，<kbd>Shift</kbd>+<kbd>Enter</kbd> 喚醒已開啟的視窗）。

資料預設儲存在 `C:\Users\<使用者名稱>\.ZeroLaunch-rs\`（可攜版儲存在程式目錄），不會上傳任何使用資料，詳見 [PRIVACY.md](./PRIVACY.md)。

---

<a id="features"></a>

## 能做什麼

| 類別 | 內建能力 |
| :--- | :--- |
| **搜尋範圍** | 傳統與商店應用、桌面/開始功能表程式、Chromium 系瀏覽器書籤、自訂命令與網頁、內建指令（`设置` / `刷新` / `注册` / `游戏` / `退出`，或 `settings` / `refresh` / `reshortcut` / `gamemode` / `exit`） |
| **直接輸入** | `= 12*8` 計算機 · `> ping 1.1.1.1` 在 cmd 執行 · `fy / tr / 翻译 你好` 翻譯（需自配模型） · 路徑/網址末尾加空格直開 |
| **排序與統計** | 別名、穩定偏差、封鎖規則、搜尋命中統計（首位命中率、傳統演算法匹配率、匯出 JSON） |
| **自訂與輔助** | 淺色/深色/跟隨系統、配色與字型自訂、全部快速鍵錄製修改、日誌匯出、設定頁「問 AI」（唯讀本機說明與目前設定） |

---

<a id="extend"></a>

## 擴充與生態

- **外掛市集與第三方外掛**：在「設定 → 外掛市集」瀏覽並安裝社群外掛（如 Everything 檔案搜尋、AI 語意搜尋等）。外掛執行在獨立子行程，安裝時會校驗清單和協定大版本（目前 `2.0`）。
- **Rust SDK**：官方提供 [`crates/plugin-sdk-rust`](./crates/plugin-sdk-rust/README.md) 與 [`crates/plugin-api`](./crates/plugin-api/README.md)，支援自訂資料來源、搜尋引擎、評分器與面板外掛。
- **本機 CLI（`zl`）**：從 Releases 下載 `zerolaunch-cli_*.exe` 改名為 `zl.exe`，支援 `query`、`session`、`plugins`、`config`（無參數可檢查是否在線），前置 `-j` 輸出 JSON，方便腳本或 AI 工具呼叫。

---

<a id="docs"></a>

## 文件與社群

完整說明已遷移到 **[Wiki 使用手冊](https://github.com/ghost-him/ZeroLaunch-rs/wiki)**：

- [搜尋演算法](https://github.com/ghost-him/ZeroLaunch-rs/wiki/%E6%90%9C%E7%B4%A2%E7%AE%97%E6%B3%95) · [拼音與模糊匹配](https://github.com/ghost-him/ZeroLaunch-rs/wiki/%E6%8B%BC%E9%9F%B3%E4%B8%8E%E6%A8%A1%E7%B3%8A%E5%8C%B9%E9%85%8D) · [結果排序](https://github.com/ghost-him/ZeroLaunch-rs/wiki/%E7%BB%93%E6%9E%9C%E6%8E%92%E5%BA%8F)
- [搜尋視窗互動](https://github.com/ghost-him/ZeroLaunch-rs/wiki/%E6%90%9C%E7%B4%A2%E7%AA%97%E5%8F%A3%E4%BA%A4%E4%BA%92) · [快速鍵自訂](https://github.com/ghost-him/ZeroLaunch-rs/wiki/%E5%BF%AB%E6%8D%B7%E9%94%AE%E8%87%AA%E5%AE%9A%E4%B9%89) · [隱私與資料控制](https://github.com/ghost-him/ZeroLaunch-rs/wiki/%E9%9A%90%E7%A7%81%E4%B8%8E%E6%95%B0%E6%8D%AE%E6%8E%A7%E5%88%B6)
- [第三方外掛系統](https://github.com/ghost-him/ZeroLaunch-rs/wiki/%E7%AC%AC%E4%B8%89%E6%96%B9%E6%8F%92%E4%BB%B6%E7%B3%BB%E7%BB%9F) · [外掛開發 SDK](https://github.com/ghost-him/ZeroLaunch-rs/wiki/%E6%8F%92%E4%BB%B6%E5%BC%80%E5%8F%91SDK) · [CLI 命令列查詢](https://github.com/ghost-him/ZeroLaunch-rs/wiki/CLI%E5%91%BD%E4%BB%A4%E8%A1%8C%E6%9F%A5%E8%AF%A2)

回饋問題與交流：[Issues](https://github.com/ghost-him/ZeroLaunch-rs/issues) · [Discussions](https://github.com/ghost-him/ZeroLaunch-rs/discussions) · 參與開發：[CONTRIBUTING.md](./CONTRIBUTING.md)

## Star 歷史

<p align="center">
  <a href="https://star-history.dera.page/#ghost-him/zerolaunch-rs&Date"><img src="https://star-history.dera.page/svg?repos=ghost-him/zerolaunch-rs&type=Date" alt="Star 歷史曲線"></a>
</p>

## 贊助商

<table>
  <tr>
    <td width="56" align="center" valign="middle">
      <a href="https://signpath.io" target="_blank" rel="noopener noreferrer">
        <img src="./assets/readme/signpath-icon.png" width="38" height="38" alt="SignPath Logo">
      </a>
    </td>
    <td align="left" valign="middle">
      Windows 平台的免費程式碼簽章由 <a href="https://signpath.io" target="_blank" rel="noopener noreferrer"><b>SignPath.io</b></a> 提供，憑證由 <a href="https://signpath.org" target="_blank" rel="noopener noreferrer"><b>SignPath Foundation</b></a> 提供。
    </td>
  </tr>
</table>

## 授權條款

主程式採用 `GPL-3.0-only`（見 [`LICENSE.txt`](./LICENSE.txt)）。外掛 SDK（`zerolaunch-plugin-api`、`zerolaunch-plugin-host`、`zerolaunch-plugin-sdk-rust` 等）採用 `Apache-2.0`，第三方外掛不受主程式授權條款限制。
