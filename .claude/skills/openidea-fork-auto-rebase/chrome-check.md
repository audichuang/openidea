# 第 3c 步：視窗 chrome 實機檢查

這是 `SKILL.md` 第 3c 步的做法。要不要做、什麼時候開始寫在那裡；變數（`MAIN`、`RUN`、NT、HEAD）與「交人」照那份檔的定義。

## 換了 SHA

量測綁定這一輪的 NT。之後 HEAD 變了，只有下面這行結束碼 0 才沿用，其他一律重做（git diff 失敗、印出任何路徑都算）：

```sh
d=$(git diff --name-only --no-renames <量過的 NT> HEAD) && printf '%s\n' "$d" | awk 'NF && (/\/fixtures\// || !/^((crates\/[^\/]+|src-tauri)\/tests\/.*\.rs|src\/.*\.test\.tsx?|e2e\/.*|.*\.md|docs\/.*|LICENSE|NOTICE|\.claude\/.*|scripts\/fork\/.*)$/) {print; bad=1} END {exit bad}'
```

- 它放過的只有測試原始檔（`crates/*/tests/` 與 `src-tauri/tests/` 底下的 `.rs`、`src/` 的 `*.test.ts(x)`、`e2e/`，`fixtures/` 底下的不算）和 `fork-release.yml` 的 `paths-ignore` 清單（不進 app；改那份清單時這裡一起改）。
- `src/` 裡 Rust 的 inline test（`tests.rs`、`mod tests`）不濾，其他任何改動都重做：a～f 走過的檔遠多於視窗那幾個。
- 沿用時，在 PR 對新 HEAD 留一則 chrome-verified，寫明沿用自哪個 NT 與那份 diff 的檔案清單。

## 準備

先讀 fork-verify（`.agents/skills/fork-verify/SKILL.md` 的 Launch、Native AppKit、Cleanup，以及 `features/window-tabs.md`）。和它不同的地方以這裡為準：

- `S=$HOME/.cache/fork-automation/chrome-$RUN`，不用 `/tmp/oi-verify`，也不放 `MAIN` 底下：3c 和 `rust-remote` 同時跑，`rust-remote` 會把 `MAIN` 裡沒被 `.gitignore` 擋掉的檔（包括 `.rebase-review/`）rsync 到 ubuntu，截圖上有使用者的桌面。
- 這個 session 沒有 `mcp__tauri__*`。webview 一律用 `node .agents/skills/fork-verify/scripts/bridge-js.mjs <port> <windowLabel> '<script>'`。
  - 會開對話框的呼叫不要 await。點對話框按鈕寫成 `setTimeout(() => btn.click(), 0)`，不然 bridge-js 回 `null`。
- bridge 狀態用 `node scripts/dev-status.ts` 讀：`pnpm -s` 會多印一行，不是純 JSON。
- 兩個 pid 都要記：
  - `DEV`：`pnpm dev:app` 的 pid，收尾用。用 shell 的 `&` 啟動、`echo DEV=$!` 取得（Bash 工具的背景模式拿不到 pid；`&` 啟動的程序在這次呼叫結束後仍會繼續跑）。
  - `APP`：`pgrep -f "^$MAIN/target/debug/openidea"`，osascript 和 cliclick 用。

真實輸入的寫法（osascript 不能把按鍵送給指定 pid，只能先讓它到最前面）：

```sh
front() { osascript -e "tell application \"System Events\" to set frontmost of (first process whose unix id is $APP) to true" -e 'delay 0.5' -e 'tell application "System Events" to get unix id of (first process whose frontmost is true)'; }  # 印出的 pid 必須等於 APP
osascript -e 'tell application "System Events" to keystroke "f" using {control down, command down}'   # ⌃⌘F
osascript -e "tell application \"System Events\" to tell (first process whose unix id is $APP) to get {name, position, size, value of attribute \"AXFullScreen\"} of window 1"
```

每次 osascript、cliclick 或 screencapture 之前先跑 `front`，讀回的 pid 不是 `APP` 就不送。

## 步驟

1. **心跳與啟動**：
   - PR 留言「視窗 chrome 實機檢查開始（本機編譯約 10 分鐘）」。
   - `pgrep -fl target/debug/openidea` 有別的 worktree 的 dev app 在跑，代表別人可能正在用真實輸入，不要搶，也不要停它：每 5 分鐘再查一次，最多等 60 分鐘，每 20 分鐘在 PR 留一則心跳（寫 pid 與路徑）。60 分鐘後還在才交人。
   - `mkdir -p "$S"; cd "$MAIN"; PATH="$HOME/.cargo/bin:$PATH" pnpm dev:app > "$S/dev.log" 2>&1 & echo DEV=$!`（debug 設定照全域 `~/.cargo/config.toml`，不另外覆寫）。
   - 在背景等，最多 30 分鐘：`end=$((SECONDS+1800)); until node scripts/dev-status.ts 2>/dev/null | grep -q '"port"'; do perl -pe 's/\e\[[0-9;]*m//g' "$S/dev.log" | grep -q '^error' && break; [ $SECONDS -gt $end ] && break; sleep 10; done`（cargo 的輸出帶色碼，先去掉再比對）。
   - 編不過或逾時，代表 rebase 結果有問題，交人並附 `$S/dev.log` 尾段。
2. **preflight**：
   - osascript 讀得到 frontmost 程序；`cliclick p:.` 成功。
   - `screencapture -x` 的像素等於螢幕點大小乘 backing scale。點大小用 `osascript -e 'tell application "Finder" to get bounds of window of desktop'` 讀（Mac mini：1920×1080 點，3840×2160 像素）。
   - 螢幕沒鎖定：`swift -e 'import CoreGraphics; let d = CGSessionCopyCurrentDictionary() as? [String: Any]; print(d?["CGSSessionScreenIsLocked"] ?? 0, d?["kCGSSessionOnConsoleKey"] ?? 0)'` 要印 `0 1`（鎖定時第一個是 1；不在 console 上時第二個是 0）。
   - 用 `sips -Z 800` 縮小後 Read 看一眼，不是全黑（顯示器休眠）。
   - 任何一項不過就交人，寫明是哪一項：輔助使用或螢幕錄製權限只有使用者能給。
3. **螢幕是使用者的桌面**：Mac mini 同時開著使用者的其他 app，包括密碼管理器、系統對話框和常駐的通知。
   - 截圖只存在 `$S/`，Read 看完就算，不上傳、不貼進 PR、Bark 或任何對外的地方。第 7 點收尾時只留下 app 視窗頂端那一條的裁切圖（縮到寬 800 像素）當證據，也只放本機。
   - 別的 app 的對話框和通知不要動。
   - 只看要用到的區域：要點的位置，以及視窗頂端到 tab row 底部那一條。裁切用 `sips -c <高> <寬> --cropOffset <y> <x> in.png --out strip.png`，單位是像素（點×2）。offset 不可以是 0，0 會被當成置中裁切，所以至少寫 1。點擊位置挑沒被蓋住的地方。
   - 那一條只要有沒被蓋住的一段看得到，就能判斷有沒有原生 tab bar：它會橫跨整個視窗寬。
   - 要點的位置或整條都被蓋住：等 30 秒重拍一次，還是蓋住就交人，寫明被什麼蓋住，但不寫內容。
4. **fixture**：`$S/tabs/{alpha,beta,gamma}` 三個 `git init` 目錄，各有一個 commit（`git -c user.name=ar -c user.email=ar@localhost commit --allow-empty -m init`）。
   - 先在 dev app 的 `main` 用 bridge-js 執行 `import("/src/bindings.ts").then(m => m.commands.settingsSet("global", "appearance.locale", JSON.stringify("en"))).then(r => r.status)`，確認回傳 `ok` 且 `document.documentElement.lang` 已是 `en` 再用下列英文標籤（Mac mini 預設中文）。
   - alpha：在 `main` 視窗呼叫 `import("/src/features/app/windows.ts").then(m => { m.openProjectInWindow("<alpha>", true); })`，不要 await：它要等信任才會結束，await 會讓 bridge-js 逾時。信任對話框出現在 `main`，在那裡點 `Trust Project`。
   - beta：在 alpha 的視窗（`project-N`，從 `dev:status` 取）呼叫 `import("/src/features/app/windows.ts").then(m => { m.openProjectWithPolicy("<beta>"); })`，不要 await。Open Project 對話框和信任對話框都出現在呼叫的那個視窗，依序點 `New Tab` 和 `Trust Project`。
   - 沒出現 Open Project 對話框：dev 資料夾的 `general.openProjectIn` 不是 ask。用 fork-verify 的 `settingsSet` 設成 `"ask"` 再開。
5. **檢查**：每一項記下量測值，任何一項不符就是 FAIL。tab row 每個視窗各畫一份，而且都把自己標成 selected，不能拿 DOM 的 `[selected]` 判斷切換。
   - a. 視窗模式。
     - `[role=tablist][aria-label="Project windows"]` 有 2 個 tab。
     - 它的 top ≥ 頁面工具列 `header[class*=_bar_]` 的 bottom（`getBoundingClientRect`）。
     - 截圖上看不到 AppKit 原生 tab bar。
     - 記下 window 1 的 `{position, size}`。
   - b. `front` 後送 ⌃⌘F。
     - `AXFullScreen` 是 true，frame 等於螢幕的點大小。
     - tab row 仍在工具列下方，截圖上沒有原生 tab bar。
       這一項在切 tab、新 tab、進出全螢幕之後都要成立（上游用 `hide_tab_bar` 在每次群組變動後把它藏起來；會不會短暫閃出還沒量過）。
   - c. 在全螢幕裡，cliclick 點另一個 tab 的中心（螢幕座標＝視窗原點＋元素 rect 中心）。
     - osascript 讀到的 window 1 名稱換成被點的專案。
     - 再點工具列裡的分支按鈕（`header[class*=_bar_]` 裡的分支名），從 DOM 讀到 `aria-expanded="true"`。
     - 指標避開螢幕頂端（碰到會叫出選單列），用 y=20 點。點不到或點到被蓋住就是 FAIL（y=20 是舊 fork 實作下量的值，上游 titlebar 下還沒重量）。
     - 接著送 `key code 53` 關掉選單。
   - d. cliclick 點編輯區裡沒被蓋住的一點，從 DOM 確認 `document.hasFocus()` 是 true，再送 `key code 53`（Escape）。`AXFullScreen` 仍是 true。
   - e. 用 beta 那個寫法，從目前顯示的視窗把 gamma 以 New Tab 加入。從點 `Trust Project` 起每秒讀一次 window 1，5 秒內名稱是 gamma、frame 等於螢幕大小，tab row 有 3 個 tab。第一筆就是螢幕大小也算過：要抓的退化是停在 1440×900。
   - f. 送 ⌃⌘F 退出。window 1 回到 a 記下的 frame，不是可見區域（Mac mini 是 0,30 1920×960）。
6. **結果**：
   - 全部 PASS：確認 `git rev-parse HEAD` 等於 NT（不等就重做這一步），PR 留言第一行寫 `<!-- auto-rebase:chrome-verified <NT> -->`，下面寫 a～f 每項的量測值，再列沒測的項目：
     - 選單列在全螢幕顯示（要改全域 `defaults`，排程不改）
     - 瀏海螢幕
     - 寬視窗存檔加入全螢幕群組
     - tab 拖曳排序、Move Tab to New Window（要加測就放在 f 之後，不然 f 的狀態會亂掉）
     - 關 tab、關整組與未存檔提示
     - 重啟後還原群組

     然後接第 4 步（交人前來做的，回去留 needs-human，寫「視窗 chrome 已實測」）。

   - 任何 FAIL：交人，附 a～f 的量測值和失敗的那一項。保留路徑不自己修。
7. **收尾**：PASS、FAIL、中途交人都要做，每個出口都跑。
   - 還在全螢幕就先 `front` 再 ⌃⌘F 退出。
   - 停掉 `DEV` 的整棵程序樹（pnpm、tauri、Vite、cargo、app），不用 `pkill` 程序名：`tree() { for c in $(pgrep -P "$1"); do tree "$c"; done; echo "$1"; }; kill $(tree DEV)`（DEV 換成 pid）。
   - `node scripts/dev-status.ts` 確認沒有 bridge、`pgrep -f "^$MAIN/target/debug/openidea"` 沒有輸出；還有殘留就對那些 pid 再 `kill`。
   - 先留證據：`E=$HOME/.cache/fork-automation/chrome-evidence/$RUN; mkdir -p "$E"`，把 a、b、e、f 那幾條視窗頂端裁切圖用 `sips -Z 800` 縮小後放進去，另寫 `$E/summary.md`（NT、a～f 每項的量測值與 PASS／FAIL、沒測的項目）。整張螢幕截圖不留：上面有使用者的其他 app。這個資料夾只在本機，不上傳，回顧時才查得到實測做了什麼。
   - `rm -rf "$S"`，其餘截圖一起刪。
   - 刪 `~/Library/Application Support/<dev:status 回報的 identifier>/` 和 `~/Library/Caches/<同一個 identifier>/`。
   - 先量 `$MAIN/target` 再刪。
   - 清理前後的容量寫進第 7 步的細節。
   - 不跑 `cargo clean`，不手動刪 kache store（它自己的 GC 控制大小）。
