## 3b. 自審（只有 MANUAL）

本檔其他地方的「第 N 點」「第 N 步」：第 1～6 點是下面這六點，第 N 步是 `SKILL.md` 的步驟。

**開始與放行分開**：快速檢查過了、第一次推上 `rebase/vNEW` 之後就開始第 1～4 點，和第 2 步的完整閘門、第 3 步的 Fork CI 同時跑，不等 CI。放行（第 6 點的 self-reviewed）才要求：第 2 步沒有 fork 造成的紅、第 3 步的發版閘門過，而且這兩者與這一輪審過的 NT 是同一個 SHA。

**一輪的單位**：一輪＝對同一個 NT，對帳、獨立審查、Codex 三者都跑完、每個 finding 都裁定完。每一輪開頭用 `git worktree add --detach ../ar-$RUN-review-<NT 前 9 碼> <NT>` 開唯讀快照，對帳報告寫 `$MAIN/.rebase-review/audit-<NT 前 9 碼>.md`。審查者與 Codex 都只拿這個快照的路徑（Codex 用 `--cwd`），不讀 `MAIN`：`MAIN` 會因修正而變，結論要對得上它審的那個 NT。輪結束後刪快照。

**輪中的修正**（輪數與重審的唯一定義；第 5 點、第 6 點說的「從第 1 點重審」「回第 1 點」都照這裡）：

- **審查 finding 的修正**：這一輪的 finding（含晚到的）等三者都裁定完，只修第 5 點判定要修的，一起推（第 3 步「推送節奏」）。推完對最新 NT 從第 1 點開下一輪：第 1 點的保留路徑與第 2 點的對帳照整個範圍跑（都是腳本），第 3、4 點的審查只看新增的 commit（`<上一輪 NT>..<這一輪 NT>`）；第一輪全審。
- **只為第 2、3 步的紅做的修正**（不是審查 finding）：任何時候都可以修，照第 3 步「推送節奏」推，推完對新 NT 重審（審查只看新增的 commit）。這次重審**不增加輪數**，沿用原本的輪次：原本是最後一輪，重審找到的 finding 也照最後一輪處理（不修，走第 5 點的分類出口）。fork 造成的同一個紅修兩輪不過照第 2 步交人。
- **最後一輪**（第 5 點「輪數上限」）不再修審查 finding；第 2、3 步的紅照各步處理，有修正就照上一條重審。最後一輪交回 fork 造成而沒解掉的資料遺失，歸因與保留項照第 5 點。只有兩個例外：
  - **上一輪自己的修正 commit 帶進來的回歸**：可以修一次，修完只把這個新 commit 給第 3、4 點各看一次，不另算一輪；看出新問題照第 5 點的分類出口。
  - **補回被這次 rebase 拿掉的 fork 防護**，見下一條。
- **補回被這次 rebase 拿掉的 fork 防護**（任何一輪都補，最後一輪也一樣）：
  - 條件：finding 指出的 bug 在 OT 被某個 fork 修正擋住，這次 rebase 為了照上游把那個修正拿掉（range-diff 的 `<`、修正 commit 刪了它的 hunk，或解衝突時取了上游版：第 1 步第 3 點那條），而且在 NT 上用測試或實機重現。這是回歸，FORK.md 記為上游 PR 候選。
  - 做法照第 1 步第 3 點「上游合進了 fork 某個功能的上游版」那條：搬 OT 的程式與測試，只改接線。補回 commit 帶進的回歸只照這一條算，不另用上面的「可以修一次」。
  - 每個補回 commit 推上去後，第 1 點保留路徑與第 2 點對帳照整個範圍重跑，第 3、4 點各看這個 commit 一次，不另算一輪。
  - 看出新問題時：
    - 出在補回和 OT 不同的地方（重寫、漏搬、接線錯）→ 照 OT 重補，每一項防護的補回最多三次（第一次補回算在內；同一批一起補的放同一個 commit）。
    - 和 Git 等外部工具實際行為的差異在 OT 上也重現得到 → 照第 5 點「既有問題」不擋，另照「已知問題」的動作在 `docs/fork/known-issues.md` 加一列。
    - 其他新問題 → 照第 5 點的分類出口。
  - 三次用完還有補回造成的問題才交人：修法明確的技術事不交給使用者。
  - 重補時刪掉前一次補回自己加的程式與測試、換成 OT 的，不算削弱閘門（第 1 點的例外）。

**要交人時**：發現要交人（例如第 1 點命中保留路徑）先記下，**不要馬上留 needs-human**。

- 等這個 NT 的第 2 步完整閘門與第 3 步 Fork CI 都有結果、第 3c 步該做的做完，再照第 4 步「不符合條件」那段留（含交回方法），寫明 3b 做到哪、卡在哪，再跳第 7 步。下面每一處「交人」都是這樣。使用者核可後走 approved 路徑不會重跑本機閘門與實機檢查，所以核可前就要收齊。
- 「發現要人決定的事」不擋其他技術修正：第 2、3 步的紅照各步處理，該推的照推（核可不取代發版閘門）。
- 所有交人出口（含第 2 步「修兩輪還不過」、第 7 步）在留言前**凍結**：先確認本機 HEAD 等於 `git rev-parse fork/rebase/vNEW`（沒推上去的修正，推上去並等它的結果，或丟掉），之後不再推。收齊的對象就是這個 sha（＝使用者要核可的）。
- 在留言裡列「閘門對照」（第 4 步「同一個 SHA」的格式），還在跑的審查與閘門等它們結束；真的做不完的項目寫明哪一項、為什麼。

**開始**：先在 PR 留言「自審開始」（心跳：3b 加一輪修正可能跑很久，precheck 六小時沒動靜會判鎖過期）。下面的 OB、OT、NB、NT 是佔位字，寫進指令時代換成完整 sha：

- OB＝UPSTREAM_BASE。
- OT＝FOLDED，必須等於 PR 說明第三行的 sha；沒有這行就是 OLD_DEVELOP（兩者 tree 相同）。
  - FOLDED 只在本機：`git cat-file -e <它>^{commit}` 失敗（換了 worktree、gc 後）就照第 1 步第 2 點重跑重組，同樣的輸入產生同樣的 sha；不同就以新的為 OT 並改寫 PR 說明第三行。
  - 誤用 OLD_DEVELOP 時，range-diff 把重組前的每個 commit 列成 `<`、主題 commit 列成 `>`，報告結束碼 1。這是取錯 OT，改用 FOLDED 重跑，不是 finding。
- NB＝`git rev-parse 'vNEW^{commit}'`。
- NT＝`git rev-parse HEAD`。每一輪（含修正後重審）開頭都重新取，清單與報告都用這一輪的 NT 重建。

1. **必交人路徑**：下面三份檔案清單的聯集，任何一個落在 FORK.md「Reserved for the user」的路徑就交人，留言寫明是哪個路徑、為什麼要人看。命中保留路徑只是不能自己放行，**找問題照做**：第 2～4 點照樣跑完，結果與 finding 寫進 needs-human 留言；個別工具真的跑不起來就寫明。例外：命中的全是保留清單第一項（視窗 chrome）時不交人，記下命中的檔，其餘各點照做，通過後接第 3c 步實機檢查。
   - **手動碰過的檔**：
     - `conflicts.txt` 裡 MANUAL 類的檔。
     - `git range-diff --no-color OB..OT NB..NT` 裡 `>`（新增的修正 commit）與 `<`（被丟掉的 commit）改到的所有檔（`git show --format= --name-status <sha>`，rename 的來源與目的路徑都算）。
     - `!` commit 裡 +/- 行有變的檔。算到檔案，不算整個 commit：取第 2 點對帳報告「`!` with different +/- lines」在每個 commit 底下列的檔（所以先跑第 2 點）。同一個 commit 裡 rebase 前後 +/- 行相同的檔不算。
   - **上游這次改到的視窗 chrome**：`git diff --name-status OB NB` 落在保留清單第一項（macOS 視窗 chrome）的檔，rename 的來源與目的路徑都算（上游把保留檔搬走也要人看，FORK.md 的清單跟著更新）。沒有衝突也要實機看（第 3c 步）。上游改其他保留路徑不算命中，finding 的影響另照第 5 點判。
   - **會削弱閘門的修正**：修正 commit 做了下面任何一種，除非符合後面的例外，否則交人。第 3 點的獨立審查者逐一核對每個修正 commit 有沒有這幾類，結果寫進 self-reviewed 留言。純資源設定（磁碟、逾時、runner）不在此列，由審查者看。
     - 改了 `.config/nextest.toml`、`fork-ci.yml` 裡的測試 filter、skip 或 nextest 的 `--retries` 次數。
     - 刪掉、`#[ignore]`、`.skip` 了測試。
     - 加了行內抑制（Rust `#[allow(clippy::…)]`／`#[allow(…)]`、`#[cfg_attr(…, allow(…))]`、`// eslint-disable`、`oxlint-disable`、`biome-ignore`、`@ts-ignore`／`@ts-expect-error`、`as any`）。
     - 在 lint 或其他檢查的 baseline／允許清單新增條目。
     - 放寬了既有斷言（改期望值遷就新輸出、`assert` 改成較寬的比較、拉長逾時讓失敗變通過）。

   削弱閘門的例外，每一個都由第 3 點的獨立審查者逐條核對後才成立：
   - **上游也紅的檢查**（測試、`format:check`、lint、deny 等）。上游自己的 `ci.yml` 在 NB（`headSha` 等於 NB）也有同一個失敗，能照下面搬修正或精確排除就不擋。逐項比失敗位置或訊息主體，只有 job 名或測試名相同不算；fork 多紅的照第 2 步修。
     - **先搬修正**：優先搬 NB 之後合進 `origin/main` 的修正；還開著的上游 PR 只在它自己的 CI 也通過該項時才搬。只原樣搬修這筆失敗的 hunk，無關的改動、範圍更寬的排除都不搬。測試失敗而 NB 沒有可比的 run（被取消、停在編譯）時，用下面的**對照分支**代替 NB 的 run。審查者對照 NB 的 run（或對照分支）、上游 commit 或 PR（含 CI）與修正 diff，逐個 hunk 核對相符（含允許清單、filter）。
     - **沒有符合條件的上游修正**，不另想修法：只排除同一筆失敗，不跳過整項檢查；無法限於這一筆（如編譯錯誤）就交人。排除須逐條符合：
       - 證據用上游 NB 的 run。只有測試能改用下面的**對照分支**：上游的 run 是綠的或沒有可比的（被取消、job 停在編譯）時，在對照分支上同一個測試也紅、失敗訊息相同才算。
       - fork 的同一項檢查連紅兩次（nextest 或 Playwright 當場重試後仍紅，其餘照第 3 步重跑一次後仍紅）。job 沒跑到該項或逾時被取消不算。
       - fork 的失敗全都對得上上游那個 job 的失敗清單，證據不能來自這次的修正。
       - 只套在紅的平台與 job。測試用完整測試名（nextest `test(=…)`、Playwright 的 spec 與標題）；非測試只准在該工具的設定裡按完整路徑排除出錯的上游檔案，檢查多條規則時限該檔該條規則，不加行內抑制。
       - 註解附 run 連結與拿掉條件，開 issue，或在還開著的 CI 排除追蹤 issue 留言，寫檢查項目、兩邊 run、失敗訊息與拿掉條件（上游修好後）。
     - **對照分支**：
       - 做法：`git worktree add --detach ../ar-$RUN-control <NB>`，在裡面 `git checkout OLD_DEVELOP -- .github/workflows/fork-ci.yml .github/actions .github/scripts` 後 commit（取 rebase 前、跑過綠燈的 CI 設定，不取這一輪改過的），推到 `ci-control/vNEW`（不用 `rebase/`、`ci-base/` 前綴：precheck 把 `rebase/*` 當鎖），`gh workflow run fork-ci.yml -R audichuang/openidea --ref ci-control/vNEW` 跑同一個 job。E2E 也可以在 workflow 的 Playwright `container:` 映像重現（FORK.md Merge gate）。用完刪分支與 worktree。
       - 它跑的是 fork 的 CI。上游有這個測試 PASS 的 run（NB 的被取消時，看之後最近一個編過、跑到這個測試的上游 `main` run）而對照分支紅，代表紅的是 fork CI 的環境，不是上游：比對兩邊的 runner 映像與工具版本（JDK、Gradle、curl…），修 `fork-ci.yml` 的環境（修正 commit），不加 filter。
       - 這條路還沒實際跑過：fork-ci.yml 在純上游 tree 上跑不起來（scope 或 setup 失敗）就只收 E2E 容器重現，開 issue 記下。
     - 審查者只拿 fork 與上游（或對照分支）的兩個 run id、排除的 diff，逐條核對，不給你整理的清單。兩邊失敗對不上就照第 2 步當 fork 造成的處理。PR 留言、release notes 與 Bark 寫「N 個上游也紅的項目已排除（#…）」。
   - **上游沒重建的外掛 fixture**：照第 1 步第 4 點判定並重建，不排除，也不需要上游 run 或對照分支。審查者重跑第 1 步第 5 點那兩條指令。
   - **這次 run 新加的測試收緊斷言**：測試是這次 run 新加的，後來又在同一次 run 用修正 commit 改了斷言。審查者核對 OT、NB 都沒有這個測試，再比對前後兩個 commit，確認新斷言更嚴（在舊實作上會失敗）。
   - **上游從沒跑到的新測試**：OB..NB 新增的測試，上游在 NB 那個平台的 job 停在編譯錯誤、沒跑到測試，第一次在 fork CI 跑到就紅。修正只改測試怎麼組路徑、其他平台的期望值逐位元組不變、紅的平台的期望值有程式依據時，算修測試。審查者與第 4 點的 Codex 只拿上游 run id 與修正 commit。
   - **補回時換成 OT 原樣**：刪的是這次 run 先前補回 commit 自己加的測試，換上 OT 的測試（「輪中的修正」補回那條）。審查者拿前後兩個補回 commit 核對。
   - **照上游拿掉 fork 舊版本時一起刪的測試**：第 5 點「上游功能的 finding／只是做法不同」要 fork 的舊版本與它的測試一起拿掉。被刪的測試只鎖住同一個 commit 刪掉的 fork 程式（多半是上游新行為的反面），NT 上線的程式沒有失去覆蓋時，不算刪測試。
     - 逐斷言看：上游版行為相同但沒有測試涵蓋的，搬成對上游版的測試才算沒失去覆蓋；鎖的是上游新行為反面的不搬。
     - 自審才發現漏搬、而發版閘門已經過了，照第 3 步「推送節奏」開 issue、發版後補，例外照樣成立。
     - 鎖住第 1 步第 3 點那條、在上游版上仍重現的防護的測試不適用，要跟著搬。
     - 審查者只拿那個 commit 逐項核對。
   - **和上游重複的測試**：上游在同一個檔加了和 fork 同名、內容逐位元組相同的測試（編不過），刪掉 fork 那份、保留上游那份，不算刪測試。審查者用兩邊的原文核對逐位元組相同。
   - **上游新測試斷言了 fork 早已改掉的行為**：OB..NB 新增的測試期望上游行為，而 fork 在 OT 上就是另一種行為。
     - 依據只能是 FORK.md 的 standing decision，或 fork 的資料遺失、資料外洩防護（它的 fork issue 或 PR 有重現紀錄，OT 上有 fork 測試鎖住）；都沒有的不適用，照上游。
     - 只把被 fork 改掉的那一項換成 fork 的行為、同樣嚴格（例如 Save 步驟的 `docSave` 換成 `docAutosave` 並斷言沒有 `docSave`），不改成較寬的比較。
     - 審查者拿那條依據（FORK.md 的行或 fork issue／PR）、OT 上同一行為的 `檔案:行` 與鎖住它的 fork 測試、修正 commit 核對。
   - **fork 自己的測試補上上游新增的參數**：上游 OB..NB 改了某個函式的簽名，也用同樣的方式改了自己的同類測試；fork 測試只照同樣的改法補上那個參數、期望值不變。審查者拿上游改自己測試的 commit 與修正 commit 的 diff，確認只多了那個參數。
   - **fork 自己的測試跟隨上游有意的輸出變更**：上游 OB..NB 的 commit 有意改了某段輸出（例如把一段文字搬到別的元素），fork 沒改被測的那幾行程式，fork 自己的測試還斷言舊輸出，在新基底固定失敗。
     - fork 測試改成斷言新輸出：原斷言裡的每個值都保留、同樣精確（拆成幾個斷言可以，改成較寬的比較或少斷言一個值不行），而且上游有自己的測試鎖住新行為。
     - 審查者拿上游那個 commit、鎖住新行為的上游測試 `檔案:行`、`git diff NB NT` 在被測那幾行沒有 fork hunk 的結果與修正 commit 核對。
   - **FORK.md 衝突時可丟的小 hunk 清單上的測試**：審查者只核對該檔在那裡已和上游相同，而且那個 hunk 在清單上。

2. **對帳腳本**：第 1 步第 6 點先跑，第一輪自審沿用同一 NT 的報告，之後每輪重跑。同一個 Bash 呼叫裡取出並執行：
   ```sh
   AUDIT=$MAIN/.rebase-review/rebase-audit.py
   git show fork/develop:scripts/fork/rebase-audit.py > "$AUDIT" && [ -s "$AUDIT" ] || { echo "rebase-audit.py 取不到"; exit 3; }
   python3 "$AUDIT" --old-base OB --old-tip OT --new-base NB --new-tip NT > "$MAIN/.rebase-review/audit-<NT 前 9 碼>.md"; echo "audit rc=$?"
   ```
   結束碼 0 或 1 才有報告，其他（2、traceback、取不到）都交人。報告的每一項（被丟掉的 commit、+/- 行有變的 commit、新增量找不到的 fork 新增行）都要能用 PR 解法表或額外 commit 解釋，逐項寫進 PR 留言「對帳」。解釋不了的就是 finding。
3. **獨立審查**：用 Agent 工具派一個全新 context 的審查者（general-purpose），給它：
   - 這一輪快照 worktree 的路徑、四個完整 sha、`FORK.md`、這一輪的 `audit-<NT 前 9 碼>.md`；第 2 輪起另給上一輪的 NT，只審 `<上一輪 NT>..<NT>`。
   - **不給 PR 的解法表或你的結論**，拿到聲稱的解法就會順著確認。

   請它找下面三類問題，每項附 `檔案:行` 與證據，沒有就明說沒有：
   - fork 功能在新結構裡掉了或接錯：搬到新檔的 hunk、動態 import、事件與設定的接線。
   - 上游新行為被 fork 蓋掉。
   - 只在執行期才會壞的地方。

   範圍只有四樣：
   - 衝突的解法（`conflicts.txt` 的 MANUAL 檔）。
   - fork 的 hunk 碰到 OB..NB 上游改過的呼叫點（沒改的 fork 呼叫、事件、設定、動態 import 是否失效）。
   - 被丟掉的 fork commit（range-diff 的 `<`）。
   - 上游版取代 fork 功能時 OT 有、NT 沒有的防護與鎖住它們的測試（第 1 步第 3 點那條）。

   上游新功能本身的品質不審（照上游，不是 fork 的閘門），只有資料遺失的訊號例外：看到就回報（第 5 點「上游功能的 finding」要先嘗試重現）。OT 裡本來就壞的也不審。沒跑起來或沒有結果就交人。

4. **Codex 兜底**：先留心跳留言。用 codex skill 跑 adversarial review，`--base` 是 NB（第 2 輪起是上一輪審過的 NT，只看新增的 commit）。focus 寫「看這次 rebase 手解的檔、被丟掉與新增的 commit、上游版取代 fork 功能時丟掉的 fork 防護，以及上游 OB..NB 的改動讓沒改的 fork 程式失效的地方（結構、事件、設定、動態 import）；上游新功能本身的問題（資料遺失的訊號除外）、能證明在 OT 上就壞的都不在範圍」，並列出第 1 點的手動檔清單。Codex 跑不起來或沒有結果就交人，不能跳過。
5. **裁定**：疑似上游自己的 bug 先照下面「上游功能的 finding」查證。
   - **既有問題**：只有能證明同一個失敗在 OT 上就存在（rebase 前就壞），才只列進第 7 步通知的細節，不擋，也不在這裡修。fork 程式沒改不等於沒事：上游換了它依賴的結構、事件或設定（例如搬走 fork 動態 import 的檔），這類算這次的 finding。
   - **已知問題**：成立、但不值得為它擋住發版的 finding。下面每一條都要成立，並各附一句證據寫進留言；任何一條說不出證據就不適用：
     - 不是回歸：OT 上使用者能用的行為沒有變差。典型是上游這一版的新功能在 fork 上不完整。rebase 前能用、現在壞掉或變差的一律不適用。
     - 不遺失或損壞資料、不當機、不卡住 UI。
     - 不放寬 trust、權限或其他安全檢查。
     - 不在 FORK.md「Reserved for the user」的路徑上。
     - 根治要動結構（新 IPC 指令、跨 crate 介面、bindings），不是幾行修正。幾行修得掉的照「其餘 finding」修。
     - 審查者與 Codex 都沒有把它評為 high 或 blocking。

     **證據**要是觀察得到的：測試或實測輸出、量測數字、OT 與 NT 上同一個操作的對照，或讀到的程式路徑（`檔案:行`）。
     - 「使用者不用這個功能」不能當任何一條的證據。唯一的具名情況是只在遠端開發（`openidea-server`）才會走到的路徑：使用者沒有在用遠端開發，這只能說明「不擋使用」，「不是回歸」等其他各條仍要各自的證據。
     - 說「不卡住 UI」而 finding 牽涉大量資料（上萬個 commit、大檔）時，要附量測或有上限的程式依據。
     - 缺證據就去量、去讀，量不到才照其餘 finding 處理，不是直接交人。

     **動作**：在已知問題總表 `docs/fork/known-issues.md` 的表格加一列，不另開 issue。
     - 列照表頭 `| 原 issue | 問題 | 程式位置 | 狀態 | 來源 |` 寫：原 issue 填 `—`，問題寫現象與影響，程式位置寫 `檔案:行`（上游功能的 finding 寫 NB 的），狀態寫修法、「上游 PR 候選」或「照上游」，來源寫這次的 PR。
     - 這輪的列先記在工作筆記，不動 rebase 分支（多一個 commit 會讓已審過、已跑過 CI 的 head 變掉）；develop 移動後開一個 docs PR 一次加進去，同一 `檔案:行` 或同一現象已在表內就不再加。
     - 現象與「已知問題總表」寫進 self-reviewed 留言、release notes 的「已知問題」和第 7 步的細節，docs PR 的編號補進第 7 步細節。
     - 不算剩下的 finding，不擋，也不用為它再審一輪。

   - **上游功能的 finding**（使用者 2026-12-15 決定）：任何一輪都用測試、腳本或實機在純 NB 嘗試重現，查是不是 fork 程式、衝突解法、拿掉或漏搬 fork 防護造成的。歸因不明時，只有資料遺失在 NT 重現才當作 fork 造成。安全問題（不論誰造成、是否早就存在）不進總表、release notes 或公開的 PR 留言，細節只寫進 `~/Project/openidea/.agent-work/security-advisories/rebase-vNEW-$RUN.md`（私下報告）；PR 留言（含對帳、self-reviewed、needs-human）只寫「安全類 N 項，見私下報告 `rebase-vNEW-$RUN.md`」，要交人時 needs-human 照留。上游的只在私下報告寫 advisory 草稿，要不要送由使用者決定，run 不送；fork 造成的照樣要修，commit message 不寫成因與利用方式。由上往下取第一個符合的：
     - fork 造成的 → 照「其餘 finding」修或交人，防護照「輪中的修正」補回。
     - 上游問題影響 FORK.md「Reserved for the user」（ClipCode 格式、更新鏈等）或弄壞 fork 功能 → 即使第 1 點沒命中檔案也交人（只影響視窗 chrome 照第 3c 步）。上游只是換了做法、fork 功能還在的不算弄壞，看下一條。
     - 上游換掉 OT 上的行為、只是做法不同 → 照上游，fork 的舊版本與它的測試一起拿掉（2026-11-29 的 standing decision）。兩個例外：上游版沒有、在上游版上又重現得到它擋的問題的防護，照第 1 步第 3 點搬；換掉的入口讓 fork 功能（ClipCode、Git Graph、視窗 Tab、更新器或 FORK.md 標為 the user's call 的客製化）消失的是回歸，照上一條交人。
     - 牽涉的程式在 OT 就有、只是新功能讓它比較容易碰到 → 照「既有問題」不擋，另照「已知問題」的動作在 `docs/fork/known-issues.md` 加一列（一般的既有問題只列第 7 步細節，不進總表）。
     - 其餘在純 NB 重現的上游 bug（含資料遺失），以及純 NB 重現不出的 finding（讀碼推論不算重現），即使評為 high、blocking → 只照「已知問題」的寫法在 `docs/fork/known-issues.md` 加一列（NB 的 `檔案:行`、重現結果或「未重現」），列進 self-reviewed 留言、release notes 與第 7 步細節，不修、不加開關、不交人。既有開關照第 3d 步。

   - **其餘 finding**：能用證據證明不成立的，寫進留言駁回；成立的就修（修正 commit），照第 3 步「推送節奏」推上去。這一輪三者都裁定完後，對最新 NT 從本步**第 1 點**開下一輪：修正 commit 也可能碰到保留路徑。
   - **輪數上限**：為審查 finding 修正後開的下一輪算新的一輪（只為第 2、3 步的紅而重審的不算）。第二輪是最後一輪，不為上游的 bug 開第三輪。最後一輪的 finding 不再修（例外見「輪中的修正」），照上面的分類出口處理：符合已知問題其餘各條、只差「根治要動結構」（幾行修得掉）的，也照已知問題在 `docs/fork/known-issues.md` 加一列，不為它交人。
   - **通過**：三者都沒有剩下的 finding（照上面判定不擋的才不算），對帳項目也都解釋了。
   - **交人**：最後一輪還有成立、又不符合既有問題、已知問題或上游功能條件的 finding，或你判斷不了、問過 advisor 也判斷不了：
     - 先照「範圍」交 Fable 裁定，它依證據判定不成立（駁回）或符合上面任一類的條件就照做。Fable 也判斷不了、還有沒解掉的 fork 問題，或剩下的是 ClipCode 格式、更新鏈、使用者客製的取捨，才交人。needs-human 留言列出 finding 與你的看法（安全問題照上面「上游功能的 finding」只寫項數）。
     - 交人前，最後一輪審查之後才加的修正 commit 也要審完：第 3 點的獨立審查者與第 4 點的 Codex 各看那幾個 commit 一次（不另算一輪，也不因此再修：新問題照本點分類，只把剩下的 finding 連同證據列進 needs-human；補回 fork 防護的 commit 照「輪中的修正」補回那條，可以重補）。使用者核可的是整個 NT，不該由他當最後一個審查者。
     - 第 1 點有視窗 chrome 命中時，交人前的第 3c 步照第 4 步「不符合條件」那段。
6. **放行**：通過 → 確認 `git rev-parse HEAD` 等於這一輪審過的 NT（不等就回第 1 點），而且第 2 步的完整閘門在這個 NT 上沒有 fork 造成的紅、第 3 步的發版閘門在這個 NT 上過了（必過的 job 還在跑就等到過了再留；紅了就照第 2、3 步修，照「輪中的修正」重審）。PR 留言第一行 `<!-- auto-rebase:self-reviewed <NT> -->`，下面寫三者的結果摘要，接第 3c 步（第 1 點有視窗 chrome 命中時）或第 4 步。這個標記只是稽核紀錄，precheck 不讀。run 在這之後、推 develop 之前死掉的話，鎖過期後會從頭重來。
