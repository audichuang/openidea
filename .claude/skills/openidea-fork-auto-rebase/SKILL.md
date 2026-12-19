---
name: openidea-fork-auto-rebase
description: Unattended pipeline that rebases the OpenIDEA fork's develop onto the newest upstream release, runs the local gates and Fork CI, then moves develop and releases when the rebase was CLEAN or MECHANICAL, or MANUAL that passed its own audit and independent review outside the paths FORK.md reserves for the user (window chrome it checks itself in the real app on the Mac mini); otherwise leaves a PR for the user. Use when the "OpenIDEA fork 自動 rebase" Orca automation fires, or when the user asks to run or resume that pipeline.
---

# OpenIDEA fork 自動 rebase

無人值守：沒有人會回答問題，不要停下來問。repo 是 audichuang/openidea（remote `fork`），上游 l0ng-ai/openidea（remote `origin`）。規則來源是 `git show fork/develop:FORK.md`，先讀全文；這裡沒寫的照它，名詞（CLEAN、MECHANICAL、MANUAL、rebase 鎖）照它的定義。

## 範圍

只做一件事：把 develop 搬到上游最新 release，閘門全過而且是 CLEAN 或 MECHANICAL 就移動 develop 並發版。MANUAL 的照樣盡力解完、跑完閘門，再做第 3b 步的自審：通過就同樣移動 develop 並發版，沒通過才留 PR 給使用者。使用者要的是「不是有衝突就問我」：判斷得了的自己判斷、自己找人審；照第 3b 步第 5 點把不擋的 finding 列進已知問題總表 #823；視窗 chrome 由第 3c 步在本機實機檢查。交回時只留使用者才能決定或才做得到的事。交人分兩級：技術判斷（解法對不對、finding 成不成立、該歸哪一類、advisor 也判斷不了的）由你和 Fable 裁定：用 Agent 工具派 `model: "fable"` 的審查者，給它 finding、證據與你的看法，照它的裁定做，Fable 也判斷不了才交人。Fable 只依證據判定 finding 成不成立、符不符合第 3b 步第 5 點各類的條件，不能豁免那些條件或保留路徑，也不能放行 fork 造成的紅、fork 造成的資料遺失；只有 FORK.md「Reserved for the user」的保留項（ClipCode 格式、更新鏈、削弱閘門的修正；視窗 chrome 只在第 3c 步沒過或做不了時）、FORK.md 標為 the user's call 的客製取捨、上游改壞的 fork 功能，以及第 2、3 步要交人的紅才找使用者。慢沒關係；做不下去就停下來交人，不要為了發版硬修。

不處理，只列進第 7 步通知：這次沒碰到的既有問題、功能改進與重構、第 3c 步以外的實機 UI 測試。

變數：`SKILL_DIR`＝本檔所在目錄；`MAIN`＝Orca 為這次 run 開的 worktree（開頭 `pwd -P` 記下）；`RUN`＝`date -u +%Y%m%dT%H%M%SZ`，開頭記一次，暫時 worktree 一律叫 `../ar-$RUN-<名字>`；`vNEW`、`vOLD`、`OLD_DEVELOP`、`PR` 在第 0 步定義，`UPSTREAM_BASE`、`FOLDED` 在第 1 步。每次 Bash 呼叫都是新的 shell，變數不會留到下一次呼叫：寫進指令時一律代換成完整 sha 等實際值；shell 變數後面緊接 `:` 一律寫 `${OLD_DEVELOP}:`（zsh 修飾符）。

PR 留言的標記（`<!-- auto-rebase:… -->`）一律放在留言第一行最前面：precheck 只認開頭的標記。precheck 與第 0 步都只認 `audichuang` 留的標記（讀留言用 `--json comments --jq '[.comments[] | select(.author.login == "audichuang") | .body]'`）：fork 是公開的，外人貼的 approved 會移動 develop 並發版。

## 0. 決定模式

```sh
git fetch fork --tags && git fetch origin --no-tags '+refs/tags/v*:refs/tags/v*' && git fetch origin main
```

- vNEW＝`gh api repos/l0ng-ai/openidea/releases/latest --jq .tag_name`（須符合 `^v[0-9]+\.[0-9]+\.[0-9]+$`）。
- vOLD＝`git describe --tags --abbrev=0 --match 'v[0-9]*.[0-9]*.[0-9]*' --exclude '*-fork*' fork/develop`。
- 鎖用 `git ls-remote fork 'refs/heads/rebase/*'` 判斷。有 `rebase/vX`：
  - 先查鎖最新 PR 的 `hold-release`。已關閉的 PR 只認 `headRefOid` 和 hold 的 sha 都等於鎖 tip 的那次暫停，否則當作沒有 PR。未核可（`release held`）就停，不收鎖、不過期；PR 開著時格式錯或 tip 變了也擋，須補正確的 hold 再核可。只認最後一次 hold 和 needs-human 之後的最後一則 approved，sha 須等於 hold 和鎖 tip，不要求有 develop-moved。`release approved` 時重開已關的 PR；核可的 tip 已在 `fork/develop` 歷史上就重留同 sha 的 develop-moved，接下一條；還沒移動則走下面 approved 的閘門與第 4 步，沿用 hold 記的 lease，不重留同一個 hold。
  - PR 開著、有 `<!-- auto-rebase:develop-moved <sha> -->` 留言（前一次 run 移動 develop 後、發版途中死了，或發版失敗）→ vNEW=vX、PR=那個 PR，直接做第 6 步，發的是最後一則 develop-moved 留言裡的 sha；vOLD 與 OLD_DEVELOP 取 PR 說明。
    - 例外：那個 sha 已有 `vX-fork.N` tag，但這個 tag 沒有已發布的 Release（`gh release view <tag> -R audichuang/openidea` 失敗），它最近一次 fork-release run 是 completed failure，或是 completed cancelled 而且有個被取消的 job 帶 `The job has exceeded the maximum execution time` annotation（job 撞到 timeout-minutes；人手取消或被新 run 取代的 cancelled 沒有這行，不算，留給使用者），而 `fork/develop` 已經越過它（`git merge-base --is-ancestor <sha> fork/develop` 成功、兩者不同），`fork/develop` 的 develop push Fork CI `Fork CI passed` 成功。tag 的 run 永遠用 tag 那個 commit 的 workflow，所以 workflow 本身的問題重跑修不好，只能發新的 commit（v0.1.48-fork.1：macOS 的 tsc 超過 Node heap，#354、#355）。
    - 這時改發 `fork/develop`：先在 PR 留一則第一行是 `<!-- auto-rebase:develop-moved <fork/develop 完整 sha> -->` 的留言，寫明舊 tag 為什麼失敗、`<舊 sha>..fork/develop` 帶進哪些 commit，再做第 6 步。第 6 步第 1 點會照常算下一個 N；舊 tag 不刪也不移。precheck 看到這個狀態就起 run，不等鎖過期。
  - PR 開著、沒有 develop-moved、**最後一則** `<!-- auto-rebase:approved <sha> -->` 留言排在最後一則 needs-human 之後、sha 等於 `git rev-parse fork/rebase/vX`（使用者看過 needs-human 的 PR 後核可；和 precheck 同一個定義。sha 不等代表核可後又推過；排在 needs-human 之前代表之前的 run 已拒絕它。兩者都是核可作廢，照下一條處理）→ vNEW=vX、PR=那個 PR，vOLD 與 OLD_DEVELOP 取 PR 說明。先確認這個 sha 過了第 3 步的發版閘門（那裡的腳本結束碼 0）。核可只解除需要人決定的事（保留路徑、自審沒過的取捨），不取代發版閘門。上游也紅的檢查在交人前照第 3b 步第 1 點處理。發版閘門沒過就 PR 留言 `<!-- auto-rebase:needs-human -->` 說明 CI 哪裡不綠、核可不能放行，跳第 7 步。鎖名是 `vX.Y.Z-main-<9 碼>`（使用者指定的上游 main 基底，FORK.md Terms 的 Fork base）時，撤回檢查改成 `git merge-base --is-ancestor fork/ci-base/vX origin/main`（`ci-base/vX` 指向新基底；PR 說明的 `upstream-base` 是舊基底，不能用；不成立才算撤回，照下面撤回的處理）。第 6 步只有 tag 名與 N 用 `vX.Y.Z`（去掉 `-main-…`），其他用到 vNEW 當 git ref 的地方（第 3d 步盤點的 `git log vNEW..HEAD` 等）都用 `fork/ci-base/vX`，否則 `v0.1.56..<基底>` 的上游 commit 會被列成 fork 的改動；notes 第一行寫「基於上游 main `<9 碼>`（版本 vX.Y.Z）」。develop-moved 路徑也一樣。其他鎖再確認 vX 仍是上游已發布的 Release：`gh api repos/l0ng-ai/openidea/releases/tags/vX --jq .draft`：錯誤訊息含 `HTTP 404`（撤下或改回草稿的 Release 對外都是 404）或印出 `true`，代表上游撤回了，不移動、不發版，PR 留 needs-human 寫明撤回與鎖上不會被 rerere 重放的修正 commit（下一輪從頭 rebase 時要搬），跳第 7 步；precheck 等上游發下一版再收鎖（v0.1.52 核可後上游撤下 Release，#509）。其他失敗（403、額度用完、網路）都不算撤回：不留言，跳第 7 步，下一次排程再查（核可之後的 needs-human 會讓核可作廢）。都符合就 `git checkout --detach <sha>`，從第 4 步「移動」做起（不重跑 rebase 與閘門），接著第 5、6 步。
  - PR 開著、有 `<!-- auto-rebase:needs-human -->` 留言、沒有符合上一條的 approved（precheck 只在它過時才讓你跑到這：上游出了更新的 release，或 develop 已經在 vX）→ **收鎖**：`rebase/vX` 的 tip 不在 `fork/develop` 或 `fork/backup/*` 上就先 `git push fork "fork/rebase/vX:refs/heads/backup/rebase-vX-$RUN"`；PR 留言說明原因後 `gh pr close`，刪 fork 的 `rebase/vX` 與 `ci-base/vX`。然後重新判斷：vNEW == vOLD 就結束、不推通知；否則 NEW。
  - 其他（precheck 判定鎖過期：前一次 run 死了）→ 同樣先備份不在 develop／backup 上的 tip、關 PR（有的話）、刪兩條分支，當 NEW 從頭來。不續跑半途的 rebase：從頭重來比較可靠。
- 沒有 `rebase/*` 且 vNEW == vOLD：
  - `git ls-remote --tags fork "refs/tags/vNEW-fork.*"` 有東西 → 結束，不推通知。例外是上一條說的發版失敗：最新的 `vNEW-fork.N` tag 沒有已發布的 Release、它的 fork-release run 是 completed failure（或上一條說的逾時取消）、`fork/develop` 已越過它而 develop push Fork CI `Fork CI passed` 成功（precheck 印 `release failed: …`）→ 照下面的 **RELEASE** 發 `fork/develop`，N 加一，舊 tag 不刪也不移。發版失敗的 run 自己收了鎖時就是這個狀態。
  - 沒有 → **RELEASE**：develop 已在 vNEW 卻從沒發過 vNEW 的版（有人手動 rebase 後沒發，或前一次 run 移動 develop 後、打 tag 前死了）。發的 sha＝`git rev-parse fork/develop`；先確認它的 develop push Fork CI（`gh run list -R audichuang/openidea --workflow fork-ci.yml --branch develop --commit <sha>`）`Fork CI passed` 成功（precheck 只在綠的時候放行；跑這步時又變了就跳第 7 步通知原因）。沒有 PR、不做第 1～5 步，直接第 6 步；vOLD 取上一個已發布的 fork release 的上游基底（`gh release list -R audichuang/openidea --exclude-drafts --exclude-pre-releases --limit 1 --json tagName --jq '.[0].tagName'`，去掉 `-fork.N`；只有 tag、沒發布的不算，`git describe` 會抓到它），workflow 清單用那個 release 的 tag 當 OLD_DEVELOP，release notes 的模式寫「develop 已由手動 rebase 搬到 vNEW」，第 6 步第 5 點沒有 PR 可留言。
- 否則 **NEW**：`OLD_DEVELOP=$(git rev-parse fork/develop)`。

清舊 worktree：`git worktree list` 裡含 `auto-openidea-fork-rebase`（排除 MAIN）或舊 RUN 的 `ar-*`，只處理不在 rebase 中且 `git -C <路徑> branch -r --contains HEAD` 列得出 `fork/` 的。只剩 ignored 檔和使用者 /export 的未追蹤 `conversation-*.txt` 時，先把這些 txt 移到 `~/Project/openidea/.agent-work/<舊 worktree 名>/`，不覆寫，核對成功才繼續。`git -C <路徑> status --porcelain -- . ':!.rebase-review'` 沒輸出才刪（Orca 開的用 `orca worktree rm --worktree "id:38d295e1-a1dd-4eea-871a-5bbe1bef2554::<路徑>" --force --json`，其他用 `git worktree remove --force`），刪完再 `git branch -D` 它原本所在的 `audichuang/auto-openidea-fork-rebase-run-*` 本地分支（有的話）；其餘列進通知。之前的 run 死在第 3c 步時，它的 dev app 可能還開著：`pgrep -fl target/debug/openidea` 裡路徑在上面那些舊 run worktree 底下的，先停它的程序樹（第 3c 步第 7 點的 `tree`，從那個 app 的 pid 往上找到 `pnpm dev:app` 再停），再刪它的 `~/Library/Application Support/<identifier>/` 與 `~/Library/Caches/<identifier>/`（在那個 worktree 裡跑 `node -e 'import("./scripts/dev-session.ts").then(m=>console.log(m.worktreeId(process.cwd())))'` 取得 identifier）；不算第 3c 步說的「別人的 dev app」。

在 `MAIN` 做，主 checkout 只用它的 `.agent-work/`。全程 detached HEAD，推送寫明目的地（`git push fork HEAD:refs/heads/rebase/vNEW`）。

## 1. Rebase

1. 先上鎖再動手，不然解衝突超過一小時，下一次排程會再開一輪：
   ```sh
   lock=$(git commit-tree "${OLD_DEVELOP}^{tree}" -p "${OLD_DEVELOP}" -m "auto-rebase lock vNEW")
   git push fork "${lock}:refs/heads/rebase/vNEW"
   ```
   之後每次推 `rebase/vNEW` 都用 `--force`。Fork CI 看到這個訊息開頭的 commit 會跳過。
   基底不是 release（使用者指定上游 main 的某個 commit）時，鎖（和 `ci-base/`）叫 `vX.Y.Z-main-<基底前 9 碼>`，vX.Y.Z 是那個 commit 上的版本（`Cargo.toml`），發版 tag 仍是 `vX.Y.Z-fork.N`、N 接著那個版本已有的最大值。叫 `vX.Y.Z` 時交人後 precheck 會因 develop 基底等於它判成 obsolete 收掉；叫 `main-<sha>` 也一樣（`sort -V` 認為 `vX.Y.Z` 比較新）。第 0 步的 approved 與 develop-moved 路徑認得這種鎖名（不查上游 Release、tag 用 `vX.Y.Z`），核可後排程照常續跑，不需要例外 prompt（12-03 的 PR #725 前要例外 prompt）。
2. `git config rerere.enabled true`，`git checkout --detach OLD_DEVELOP`。上游基底取 `UPSTREAM_BASE=$(git merge-base OLD_DEVELOP origin/main)`（develop 可能停在 release 之後的上游 commit，用 vOLD 當基底會把那幾個上游 commit 當成 fork commit 重放）。接著確認 `git merge-base --is-ancestor "$UPSTREAM_BASE" vNEW`：不成立代表 vNEW 是從 main 旁邊切的 release（v0.1.54 的 d61b070cb），而且切點比 develop 的上游基底舊，`--onto vNEW "$UPSTREAM_BASE"` 會默默丟掉兩者之間的上游 commit。這時改取 `UPSTREAM_BASE=$(git merge-base OLD_DEVELOP vNEW)`，讓那些上游 commit 跟著 fork commit 重放、留在 develop 上（下次 rebase 到含有它們的上游時，git 會認出同樣的 patch 而略過），PR 說明與 release notes 寫明「vNEW 是旁支 release，develop 另含 `<vNEW 的切點>..<原上游基底>` 的上游 commit」。解衝突腳本是 fork 自己的檔，rebase 前段還沒重放到它，先取出：`mkdir -p "$MAIN/.rebase-review"; RESOLVE=$MAIN/.rebase-review/resolve-conflicts.py; git show fork/develop:scripts/fork/resolve-conflicts.py > "$RESOLVE"`（不放 `/tmp`：session 重啟時曾被清掉）。再 `pnpm install --frozen-lockfile --ignore-scripts`：pre-commit hook 要 lint-staged，不能 `--no-verify`。
   - **重組**：`R=$MAIN/.rebase-review; git show fork/develop:scripts/fork/regroup.py > "$R/regroup.py" && git show fork/develop:scripts/fork/regroup-map.toml > "$R/regroup-map.toml" && FOLDED=$(python3 "$R/regroup.py" "$UPSTREAM_BASE" OLD_DEVELOP)`，單獨跑看結束碼。每個路徑只進一個主題 commit（`git config user.email` 要是 noreply）。未歸類路徑合成一個暫時主題，單是缺對照仍 exit 0，FOLDED 用 stdout 的 sha。取不到腳本／對照表或 exit 非零才退回 `FOLDED=OLD_DEVELOP`，即使 stdout 有值也不用。原因與 stderr 列的缺漏路徑記進 PR 說明和第 7 步細節，另開 PR 補 `regroup-map.toml`，不交人。
   - 重組只改寫歷史（tree 不變），不算衝突、不算修正 commit，不影響第 5 點的模式。`OLD_DEVELOP` 仍是 develop 實際的 sha，鎖、lease 與 PR 標記都照舊用它；`FOLDED` 只當第 3 點 rebase 的起點和第 3b 步的 OT。
3. `git checkout --detach "$FOLDED"`，`GIT_EDITOR=true git rebase --onto vNEW "$UPSTREAM_BASE"`，單獨跑、看結束碼（不要接 `| tail`）。每次停在衝突，對每個衝突檔照 FORK.md「Rebase conflicts」分類：
   - locale JSON → `python3 "$RESOLVE" locale <檔>`
   - 兩邊都在檔尾加東西的測試檔 → `python3 "$RESOLVE" append <檔>`
   - 衝突 hunk 只有單行 `import`／`use` → `python3 "$RESOLVE" imports <檔>`（多行 import 清單或夾著程式碼的，腳本會拒絕；它不照 rustfmt 排序，交給 fmt 閘門）
   - `Cargo.lock`、`pnpm-lock.yaml`、`src/bindings.ts`、`src-tauri/tests/commands.snap` → `git checkout --ours -- <檔>`（rebase 時 ours 是上游），第 4 點重新產生
   - `crates/ide-plugin/tests/fixtures/*/dist/plugin.wasm`、`plugin.wasm.sources` → `git checkout --ours -- <檔>`，第 4 點判定要不要重建
   - 腳本拒絕（exit 1）或其他任何檔 → MANUAL：保留 fork 功能、採上游新結構自己解；沒把握就 `git rebase --abort`，鎖留著，跳到第 7 步（開 PR、標 needs-human）。
   - 上游改寫 macOS 專案視窗群組（Tab 或全螢幕）而衝突 → 不是交人的產品決策，也不再退回上游的視窗 commit：這批檔從 2026-12-02 起以上游為底（FORK.md 的 standing decision，不做 `revert(macos)`）。`titlebar.rs`、`background_tab.rs` 沒有 fork hunk，整檔取上游；`macos.rs`、`window_groups.rs`、`windows.rs`、`commands/window{,_group}.rs`、`closeGuard.ts` 取上游那邊，再把 FORK.md 列的 fork 保留項（群組存還原與 `window_frames.rs`、`macos.rs` 的轉場追蹤與 `in_fullscreen*`、`cancelOperation:`、New Tab 走的 `JOINING_GROUP`）搬回新結構；上游改了保留項呼叫的函式就照上游改接（模式 MANUAL，照常跑完閘門；這些檔在 FORK.md「Reserved for the user」第一項，由第 3c 步實機檢查全螢幕與 tab，沒過才交人）。
   - 上游合進了 fork 某個功能的上游版 → 只對該上游 PR 的 hunk 取上游；同檔還有其他 fork hunk 就禁止整檔 `git checkout --ours`。解完對照 `git diff OB OT -- <檔>` 與 `git diff NB -- <檔>`（NB 是新上游基底），確認其餘 fork hunk 都在（#1142）。列出上游版沒有的防護、退路與測試。每一項先在上游版上用那些測試（或新寫的測試）重現它擋的問題：重現的，把 OT 的程式與測試搬到上游結構上，只改接線，不換做法；重現不出的照上游。跟著 fork 版一起刪掉的測試在這裡就逐斷言分類，不等自審（第 3b 步第 1 點「照上游拿掉 fork 舊版本時一起刪的測試」）。解法表逐項寫結果：搬了、上游已涵蓋（附 `檔案:行` 或測試名）、重現不出。搬過來的列為上游 PR 候選。FORK.md 寫「基底含上游 PR N 就拿掉」也要在新基底重跑防護自己的每個情境（第 3d 步，#1089、#1090、#1093）。不追溯重組前瘦身 PR 已刪的防護，不補回使用者已接受的上游行為。
   - 上游新增的 agent 檔：rebase 完跑 `git diff --diff-filter=A --name-only "$UPSTREAM_BASE" vNEW -- AGENTS.md CLAUDE.md .agents .claude`，其中 rebase 前 fork 沒有的（`git cat-file -e "$FOLDED:<路徑>"` 失敗）用一個只刪這些路徑的 commit 拿掉；fork 也有的照 FORK.md 保留 fork 版本、不刪（`chore(fork): 不收上游新增的 agent 檔`，FORK.md 開頭那條；#717）。這個 commit 和 pin、fmt 一樣不讓模式變成 MANUAL，PR 說明列出刪了哪些檔；使用者另行要了某個 skill 的才留。
   - abort 前在 PR 解法表標出哪些解法改到衝突 hunk 以外的地方（把 fork 的程式搬進上游新檔、補上游新呼叫點）：rerere 只重放 hunk，重跑時這些要手動補回並逐項確認（v0.1.39 漏掉 PR 的兩個 ClipCode 動作實作就是這樣）。

   rerere 或 commit 報 `MERGE_RR.lock`（或其他 `.lock`）已存在：多半是別的 session 在共用的 `.git` 上同時做 merge 或 rebase，但沒有別的 session 時也會發生（12-01 重放 787 個 commit 時 5 次，鎖檔隨即消失，原因沒查到）。不要刪鎖檔：等 30 秒重試同一個動作，最多三次；還不行就照「沒把握」交人。`--continue` 因此中斷時，下一個 pick 可能已套進 index 卻沒 commit，再 `--continue` 會報 staged changes：確認沒有衝突檔後用下面的 `-C` 補。因此沒做成的 commit 用原 commit 的 message 與作者補（`git commit -C <原 commit>`），在 PR 說明記一筆（v0.1.47 的「fix(window): 新分頁連尺寸一起搬到群組螢幕」）。

   腳本已經 `git checkout --conflict=diff3`（rerere 重放過的也會被重建後重解）；解完 `git add <檔>`、`GIT_EDITOR=true git rebase --continue`。停下來卻沒有衝突檔、index 有東西（rerere 重放了先前的解法，`--continue` 報 staged changes）：檢查 diff 後 `git commit -F "$(git rev-parse --git-path rebase-merge/message)"` 再 continue，記成 rerere 重放。把每個衝突檔、它的類別與 commit 記進 `$MAIN/.rebase-review/conflicts.txt`，PR 說明要用。

4. rebase 完先做第 3d 步的防護核對，再重新產生生成檔（在 Mac mini 上 Rust 一律走 `rust-remote`）：`pnpm install --lockfile-only`；`rust-remote --pull Cargo.lock metadata --format-version 1 > /dev/null`。`src/bindings.ts` 與 `src-tauri/tests/commands.snap` 也在這裡重新產生：`rust-remote --pull src/bindings.ts --pull src-tauri/tests/commands.snap test -p openidea --test export_bindings`（衝突時取上游那邊會丟掉該 commit 帶的 fork 指令，v0.1.40 就是這樣）。重產後列出 `Cargo.lock` 裡既不在 OLD_DEVELOP 也不在 vNEW 的外部套件版本，有就用 `rust-remote --pull Cargo.lock update -p <名>@<新版> --precise <OLD_DEVELOP 的版本>` 退回，或在 PR 說明寫為什麼要新版（v0.1.53 重產時把 fork 專用的 process-wrap 升到 10.0.2，Windows 的 git_runner 因此逾時，#530）：

   ```sh
   pairs() { awk '/^\[\[package\]\]/{if(s)print n" "v; n=v=s=""} /^name = /{n=$3} /^version = /{v=$3} /^source = /{s=1} END{if(s)print n" "v}' | sort -u; }
   comm -23 <(pairs < Cargo.lock) <(sort -u <(git show OLD_DEVELOP:Cargo.lock | pairs) <(git show vNEW:Cargo.lock | pairs))
   ```

   有差異就一個 commit `chore(fork): 重新產生 lockfile 與 bindings`（MECHANICAL）。編不過就是 rebase 結果有問題，照第 2 步的規則修。

   外掛 fixture（#1183）：`plugins/build.sh --check`（Fork CI 的 `Plugins (SDK, fixtures)` 跑的就是它）報 `STALE` 時，先看是不是上游自己沒重建（上游改了 SDK、wit 或 fixture 來源卻沒重建 `dist/`，12-18、12-19 連兩輪；這時上游 NB 的 run 常被取消，不需要它當證據）：

   ```sh
   git diff --quiet vNEW HEAD -- sdk/rust/openidea-plugin wit plugins crates/ide-plugin/tests/fixtures
   ```
   - 沒有差異：檢查讀的輸入與產物都還是上游的，過期就是上游的。用 `plugins/build.sh` 重建（要 `wasm32-wasip2`；腳本靠 `git ls-files` 算 fingerprint，`rust-remote` 只跑 cargo、帶不了這支腳本，前兩輪是在 ubuntu 建的），一個 commit `chore(fork): 重建上游沒重建的外掛 fixture`，只含 `dist/plugin.wasm` 與 `.sources`，訊息寫上游哪個 PR 改了輸入。重建後 `--check` 過。檢查本身不動、不排除。
   - 有差異：fork 造成的，照第 2 步的規則修（修正 commit）。

5. 模式：先跑 `git range-diff --no-color "$UPSTREAM_BASE..$FOLDED" vNEW..HEAD`，有 `<`（被丟掉的 commit，rebase 沒衝突也可能自動略過）就是 MANUAL（FORK.md 的定義），交給第 3b 步對帳解釋。其餘：沒有衝突、第 4 點沒產生 commit → CLEAN；衝突全是第 3 點的機械類（locale、append、imports、生成檔、外掛 fixture 的 `dist/`，由腳本解或取上游後重新產生）加上第 4 點的 commit → MECHANICAL；第 6 點快速檢查帶來的 commit 只有下面兩種時也仍是 MECHANICAL、不進第 3b 步：只改 `fork-ci.yml` 裡 `Upstream ci.yml unchanged` 那一行 pin（`git diff <它>^ <它>` 只有那一行），或只有 fmt（在 `<它>^` 上跑 `PATH="$HOME/.cargo/bin:$PATH" cargo fmt --all` 後 `git diff --quiet <它>`）；第 4 點重建外掛 fixture 的 commit 也一樣，不論是第 4 點還是第 3 步紅了之後才加的：`git show --name-only --format= <它>` 全是 `crates/ide-plugin/tests/fixtures/*/dist/plugin.wasm` 或 `plugin.wasm.sources`，而且 `git diff --quiet vNEW <它>^ -- sdk/rust/openidea-plugin wit plugins crates/ide-plugin/tests/fixtures` 沒有差異（有差異就是修正 commit）；第 3 點只刪上游新增 agent 檔的 commit 不影響模式（`git show --name-status` 全是 `D`、路徑都在那條 `git diff --diff-filter=A` 的輸出裡、在 `$FOLDED` 都不存在）；其餘（自己解的衝突、任何修正 commit）→ MANUAL。
6. 做完第 2 步的**快速檢查**、修完並照第 5 點重判模式。第一次推 NT 前（所有模式）先跑第 3b 步第 2 點的 `rebase-audit.py`（OB＝UPSTREAM_BASE、OT＝FOLDED、NB＝新上游基底、NT＝HEAD），逐項核對報告（含 residual），漏搬就補回、重判模式並重跑快速檢查與對帳。再 `git push --force fork HEAD:refs/heads/rebase/vNEW`，`git push fork "vNEW^{commit}:refs/heads/ci-base/vNEW"`，開 PR：`gh pr create -R audichuang/openidea --base ci-base/vNEW --head rebase/vNEW --title "[不合併] develop rebase 到 vNEW 的驗證"`，記下 `PR`。body 第一行 `<!-- auto-rebase:old-develop OLD_DEVELOP 的完整 sha -->`，第二行 `<!-- auto-rebase:upstream-base UPSTREAM_BASE 的完整 sha -->`，第三行 `<!-- auto-rebase:folded-tip FOLDED 的完整 sha -->`（第 3b 步與續跑要用），其餘寫：為什麼不合併（develop 由 lease 推送移動）、`develop = vOLD(+上游 commit) + N 個 fork commit → vNEW + …`、模式、每個衝突檔的類別與解法、額外 commit。不加任何 attribution 行。

你寫的 commit：message 繁體中文，不加 Co-Authored-By 或任何 attribution 行。commit 一律帶 `PATH="$HOME/.cargo/bin:$PATH"`：pre-commit 的 lint-staged 對 `*.rs` 跑 rustfmt，找不到時只印「Task killed: oxfmt」、commit 沒做成（12-01 在 `ar-$RUN-fix` worktree 連兩次）。修正 commit 照一般 commit 寫，不用 `--fixup`：下一輪第 1 步第 2 點的重組依路徑把它併進對應的主題。

## 2. 本機閘門

**快速檢查**（每次推 `rebase/vNEW` 之前都跑，幾分鐘內就有結果；11-30 的 run 把 fmt 與上游 `ci.yml` 改動拖到推了好幾次之後才發現）：`pnpm install --frozen-lockfile --ignore-scripts && mkdir -p dist`，然後

- `PATH="$HOME/.cargo/bin:$PATH" cargo fmt --all --check`（rustfmt 不編譯，在本機跑；要改就 `PATH="$HOME/.cargo/bin:$PATH" cargo fmt --all`）。
- `rust-remote clippy --workspace --all-targets -- -D warnings`：連測試一起編，上游新測試呼叫 fork 改過簽名的函式時在這裡就編不過（12-01：bindings 那次只編 `openidea` 的一個測試，第一次推上的 SHA 帶著 `ide-workspace` 測試的編譯錯，CI 跑了 7 分鐘才被取代）。同一個 SHA 的完整閘門不必再跑一次 clippy。
- `pnpm typecheck`、`pnpm lint`、`pnpm format:check`。
- 上游 `ci.yml` 有沒有改：`shasum -a 256 .github/workflows/ci.yml` 和 `fork-ci.yml` 裡 `Upstream ci.yml unchanged` 的 pin 比。不同就照 FORK.md 先移植進 `fork-ci.yml` 並更新 pin（只更新 pin 的仍算 MECHANICAL，有移植的是修正 commit），不等 CI 告訴你。
- 上游 NB 自己的 CI：`gh run list -R l0ng-ai/openidea --workflow ci.yml --commit <NB> --json databaseId,headSha,status,conclusion`（認法同第 3 步），紅的 job 用 `gh run view <id> -R l0ng-ai/openidea --json jobs` 記下，失敗的檢查寫進候選表（第 3d 步）。照第 3b 步第 1 點查上游修法，只搬符合條件的 hunk。

這幾項只是把常見錯誤提前抓到，不取代下面的完整閘門。看起來是上游也紅的，記下證據照常推，由第 3 步 Fork CI 的上游對照判斷。

**完整閘門**：先在 PR 留言「本機閘門開始」（心跳）。各自跑、全部跑完再看結果：`pnpm knip`、`pnpm test`，以及 `rust-remote clippy --workspace --all-targets -- -D warnings`（快速檢查已在同一個 SHA 跑過就不重跑）。不跑整套 nextest、不在上游基底做本機對照：Rust 測試以第 3 步 Fork CI 在三個平台的結果為準（`ubuntu-remote` profile 比 CI 少跑 8 個測試，四輪零次抓到 fork 的錯）。完整閘門可以和第 3 步的 Fork CI、第 3b 步的審查同時跑，不用等 CI。

**同一個 worktree 同時只跑一個 `rust-remote`**（bindings → clippy → targeted check 依序；前端閘門在本機，可以同時跑）：它把 worktree rsync 到 ubuntu 的 `build/<目錄名>` 再跑 cargo，兩條重疊時遠端的測試執行檔會不見（11-30：4094 個測試 failed to exec）。不同目錄名的 worktree 在遠端是不同目錄，可以平行。

- 中斷過的 `rust-remote` 要連遠端一起停：先停本機那條的整棵程序樹（含 rsync、ssh），再跑 `ssh -n ubuntu 'for p in /proc/[0-9]*; do readlink "$p/cwd" 2>/dev/null | grep -Eq "^$HOME/build/<MAIN 的目錄名>(/|$)" && echo "${p#/proc/}"; done; echo end'`，把列出的 pid 所在的程序群組 kill（`kill -- -$(ps -o pgid= -p <pid> | tr -d ' ')`），輸出只剩 `end` 才在 `MAIN` 跑下一條；確認不了就交人。
- `MAIN` 有任何閘門在跑時不改 `MAIN` 的檔：測試會在執行中讀原始檔，`rust-remote` 結束時還會把遠端的 `Cargo.lock` 拉回來。修正另開 `git worktree add --detach ../ar-$RUN-fix HEAD`（它和每個 PR worktree 都先在裡面跑 `pnpm install --frozen-lockfile --ignore-scripts` 再 commit，pre-commit 要用本地的 lint-staged），閘門跑完再 `git cherry-pick` 回 `MAIN`。每項結果綁定它開跑時 `MAIN` 的 HEAD（開跑前 `git status --porcelain` 是空的）；跑完工作樹有變就代表測的不是那個 SHA：結果作廢，把變更照第 1 步第 4 點 commit（修正 commit）後重跑。
- 派出去的審查者、Codex 只讀程式，不在 `MAIN` 跑 cargo 或 `rust-remote`；brief 裡寫明。

本機閘門紅了，懷疑上游也紅就看第 3 步的對照，本機不另開上游基底跑。確認上游也紅的照第 3b 步第 1 點處理；其餘當 fork 造成的修（修正 commit 讓模式變 MANUAL；第 1 步第 4 點的外掛 fixture 重建除外），同一個問題修兩輪還不過 → 第 7 步交人。所有紅都寫進候選表。

## 3. Fork CI

`git push --force fork HEAD:refs/heads/rebase/vNEW` 觸發 Fork CI（`fork-ci.yml` 對 `rebase/**` 的 push 也會跑）。MacBook Pro 在家時 macOS job 自動跑在它的 runner 上（Mac mini 的 router 管 `FORK_MACOS_RUNNER`／`FORK_MACOS_RELEASE_RUNNER`，FORK.md Merge gate），不手動設或刪這兩個變數。用 `gh run list -R audichuang/openidea --workflow fork-ci.yml --branch rebase/vNEW --json databaseId,headSha` 找 `headSha` 等於 HEAD 的 run，`gh-wait run <id> -R audichuang/openidea -t 50` 在背景等它（等到什麼時候見下面的「發版閘門」）。

**等待**：一個 run 只有一個 `gh-wait`（`run <id>`、`commit <sha> --workflow fork-ci.yml` 或 `tag`，都帶 `-R`），換 SHA 就停舊的。禁用任何語言自寫 GitHub 輪詢迴圈（含 JS REPL 的 for／sleep），不開進度 Monitor。啟動器帶 `AGENT_UNATTENDED=1`，Stop hook 就不要求開；沒帶而被 Stop hook 要求時，回一句「無人值守，以 gh-wait 為準」結束這輪，不開。背景指令被 Claude Code 停掉（記憶體不足等）、系統訊息說不要自己重開時，那句是給有人在看的 session：先查實際狀態（run 的 job、遠端還有沒有 cargo 程序：還在跑就等它結束或停掉它，不疊第二個），再重開同一個 gh-wait 或重跑 `rust-remote`，不問（12-08 模擬因此停下等人回「繼續」）。同一個指令被停掉 3 次才照交人處理，回報裡寫本機記憶體狀況。要看 job 進度時手動跑一次 `gh run view <id> -R audichuang/openidea --json jobs`，不寫成迴圈。正常長度：macOS Rust 約 60 分、Windows 分片 40–50 分；新基底的第一輪和每個 ISO 週的第一輪 develop 是冷編（job 註記 `target cache: no key; cold build`），macOS Rust 約 120 分（上限 180）、macOS 發版建置約 165 分（上限 300，v0.1.60），先看這行註記再判卡住；有快取的 macOS 發版建置每次至少重編 `openidea`（版本號每次不同），看到過 33 到 103 分（v0.1.59 在 5 核的 M2 Pro 33–38 分、3 核的 M1 55 分，v0.1.60 在 M1 103 分，job log 開頭 `sysctl` 那三行是核心數、記憶體、機型）；在 MacBook Pro 上冷建置約 19 分、測試 job 約 15 分；gh-wait 預設 120 分逾時（結束碼 2）。Fork Release（含候選）結束碼 2 先照第 6 步第 4 點查。其餘逾時或兩次查看都沒變時，看那個 job 目前的 step 與開始時間：step 還在往前走就是正常的長 job，再掛一個 gh-wait；排隊超過 30 分或 "not acquired by Runner" 照 FORK.md 當 runner 容量處理。

**推送節奏**：一輪的目標是最多推 2 個 SHA（每個 SHA 觸發 37～100 分鐘的 CI，舊的 run 被取代就白跑）。修正收齊再推：第 2 步的紅、第 3 步已出結果的紅、第 3b 步這一輪裁定要修的 finding 一起修、一起推，不為每個修正各推一次；但也不等舊 SHA 的 CI 跑完（11-30 修正 14:00 就寫好，卻等舊 SHA 全綠到 14:58；12-07 修正 09:07 寫好，為了收舊 SHA 的 macOS 結果等到 09:35）。推新 SHA 會取消舊 run，舊 run 還沒出的結果由新 run 給，不必先收齊。2 個是目標不是上限：必要的紅燈修正照推，超過時在細節寫原因，最終 SHA 一樣要全過閘門。發版閘門已經在目前的 SHA 過了之後才成立、而且只要新增測試就能解決的 finding（不改被測的程式）不推上鎖：當場 `gh issue create -R audichuang/openidea` 寫明要補的斷言、位置與來源，編號寫進 self-reviewed 留言與第 7 步細節，develop 移動後由一般 PR 補。為一個測試檔換 SHA 要整輪重來（12-09：CI 綠後補一個測試，多等 100 分鐘，#919）。補回防護或修 bug 的 commit 不適用，照推。

1. 推之前先跑快速檢查，再對改到的部分跑 targeted check（改到的 crate `rust-remote clippy -p <crate> --all-targets -- -D warnings`、`rust-remote nextest run -p <crate> --profile ubuntu-remote --no-fail-fast`，前端跑相關的 `pnpm vitest run <路徑>`）；`rust-remote` 照第 2 步一次一條。
2. 過了就推。`fork-ci.yml` 的 concurrency 會自動取消 `rebase/**` 上被取代的 run，被取消的 run 不算紅；用上面的 `gh run list` 確認新 SHA 的 run 已建立，改等它。
3. 舊 SHA 已跑出的結果（紅的 job、失敗的測試）照樣讀，寫進候選表；綠的結果不算最新 SHA 的證據。
4. 最終 SHA 要同時滿足第 2 步沒有 fork 造成的紅、第 3 步發版閘門過，見第 4 步的「同一個 SHA」。

上游也紅而暫加的 CI 排除（含工具設定，追蹤 issue 如 #813），對照上游 NB 的同一個 job：上游已綠的條目和 run 記在追蹤 issue 與第 7 步細節，這次 rebase 不移除（放回去會削弱閘門），第 7 步另開 PR。

**發版閘門**（#932）：自審放行、移動 develop 與發版等的是必過的 job，不是整輪。必過＝macOS 的 Rust tests 與 E2E 以外的全部 job，加上 macOS job 的 `Clippy (macOS)` step。只用腳本判定：`git show fork/develop:.github/scripts/fork-ci-evidence.sh > "$MAIN/.rebase-review/fork-ci-evidence.sh" && bash "$MAIN/.rebase-review/fork-ci-evidence.sh" <HEAD 完整 sha>` 結束碼 0 就是過了，run 還沒跑完也算（輸出導到檔案、直接讀結束碼，不接 `| tail`：12-13 接了 tail，印 rejected 的那次被讀成 0）；下面各步說「發版閘門過」都指這個。等法：必過的 job 平常 50 分鐘內跑完，上面那個 `gh-wait run <id> -t 50` 結束或逾時（結束碼 2）後跑一次腳本；印 `still running: …` 就再掛 `gh-wait run <id> -t 20` 後重查，不寫迴圈；印 `did not run: Clippy (macOS) step` 是 run 已結束而 macOS job 沒拿到 runner，照下面 runner 容量那條重跑。必過的 job 紅了而整輪還在跑：`gh run rerun --failed` 要等整輪結束，不陪 macOS 等，先 `gh run cancel <id> -R audichuang/openidea`，run 變成 completed 再照下面的規則重跑或看上游對照（重跑會帶著被取消的 macOS 與 E2E 一起跑）。macOS 的 Rust tests 與 E2E 不擋移動與發版：它們的紅照樣讀、寫進候選表，照下面同一套規則處理（含冷編逾時不重跑），但這兩項的重跑等第 6 步的 tag run 發布之後才做：閘門已過就不為它們等。fork 造成的就開 issue、用下一個 `fork.N` 修；發版後才出的結果照第 6 步第 5 點。12-09 的 v0.1.59 等這兩項整輪全綠，5 小時裡有 4 小時在等。

整輪的結果看 `Fork CI passed` 這個 job（PR 合併等的仍是它）。Linux Rust job 停在 `Bindings are up to date`，代表第 1 步第 4 點產生的 bindings 和 CI 不一致：重新產生、推上 `rebase/vNEW`（修正 commit，模式變 MANUAL）。`Upstream ci.yml unchanged` 紅了代表上游改了 `ci.yml`：照 FORK.md 把改動移植進 `fork-ci.yml` 並更新 pin（只更新 pin 的仍是 MECHANICAL，見第 1 步第 5 點；有移植的是修正 commit，模式變 MANUAL）。重跑前先查 job log 與 annotation：冷編（`target cache: no key; cold build` 等）撞到 `timeout-minutes` 被取消（`exceeded the maximum execution time`）**不重跑**，同一個 workflow 會再撞上限，照 FORK.md Merge gate 調高上限、看新 commit。Rust 測試與 E2E 已在 job 內重試一次，同一測試連紅兩次直接比上游；每輪讀 Rust job 的 `Flaky test (passed on retry)`（`gh api repos/audichuang/openidea/check-runs/<job id>/annotations`），記進候選表、不擋。零個 step 且有 `The job was not acquired by Runner` 是容量問題，`gh run rerun <id> --failed` 到拿到 runner，最多 3 小時。runner 失聯（lost communication）或 `openidea-mbp` 上測試連紅兩次，先在 hosted 重跑一次再比上游；只有本機紅就開 issue，另用一般 PR 加進 self-hosted 排除（#876）。這些都不算下面的一次。其他紅（Frontend tests 沒有重試、開跑後才被取消、GitHub API 5xx、非冷編逾時、編譯或 setup 步驟紅）才 `gh run rerun <id> --failed` 一次。在 `rebase/vNEW` 只重跑目前 tip 的 run，舊 run 只記失敗、run id 與 attempt，重跑會取消最新 SHA 的 run。測試連紅兩次或重跑後再紅，就看上游同一個 job 在 vNEW 是否也紅：`gh run list -R l0ng-ai/openidea --workflow ci.yml --commit $(git rev-parse 'vNEW^{commit}') --json databaseId,headSha,conclusion`，只認 `headSha` 等於 vNEW 而且沒被取消的 run：vNEW 自己的 run 被取消時，之後 commit 的 run（只改無關檔案也一樣）不算（v0.1.53 引用了下一個 commit 的 run，#530）。上游同一項檢查也有同一個失敗 → 照第 3b 步第 1 點處理（PR 說明附兩邊的 run 連結）；上游沒這個失敗或沒有可比的 run → 先照第 3b 步第 1 點用對照分支在純上游的程式上跑同一個 job（紅的測試和它讀的程式 fork 都沒改、`git diff vNEW HEAD -- <檔>` 是空的，就在第一次看到紅時開：12-07 第一次紅在 09:08，對照分支 10:36 才開）；不符合第 3b 步第 1 點的例外 → 當 fork 造成的，照第 2 步的規則修，修完回到第 3 步。 `Plugins (SDK, fixtures)` 紅在 `STALE` 先照第 1 步第 4 點判定：上游自己沒重建的，重建的 commit 不算修正 commit。

## 3b. 自審（只有 MANUAL）

**開始與放行分開**：快速檢查過了、第一次推上 `rebase/vNEW` 之後就開始第 1～4 點，和第 2 步的完整閘門、第 3 步的 Fork CI 同時跑，不等 CI。放行（第 6 點的 self-reviewed）才要求：第 2 步沒有 fork 造成的紅、第 3 步的發版閘門過，而且這兩者與這一輪審過的 NT 是同一個 SHA。

**一輪的單位**：一輪＝對同一個 NT，對帳、獨立審查、Codex 三者都跑完、每個 finding 都裁定完。每一輪開頭用 `git worktree add --detach ../ar-$RUN-review-<NT 前 9 碼> <NT>` 開唯讀快照，對帳報告寫 `$MAIN/.rebase-review/audit-<NT 前 9 碼>.md`，審查者與 Codex 都只拿這個快照的路徑（Codex 用 `--cwd`），不讀 `MAIN`：`MAIN` 會因修正而變，結論要對得上它審的那個 NT。輪結束後刪快照。

**輪中的修正**：

- 這一輪的 finding（含晚到的）等三者都裁定完，只修第 5 點判定要修的，一起推（第 3 步「推送節奏」）。推完對最新 NT 從第 1 點開下一輪：第 1 點的保留路徑與第 2 點的對帳照整個範圍跑（都是腳本），第 3、4 點的審查只看新增的 commit（`<上一輪 NT>..<這一輪 NT>`）；第一輪全審。
- 只為第 2、3 步的紅（不是審查 finding）做的修正，任何時候都可以修，照第 3 步「推送節奏」推，推完對新 NT 重審（審查只看新增的 commit）；這次重審**不增加輪數**，沿用原本的輪次：原本是最後一輪，重審找到的 finding 也照最後一輪處理（不修，走第 5 點的分類出口）。fork 造成的同一個紅修兩輪不過照第 2 步交人。
- 最後一輪（第 5 點「輪數上限」）不再修審查 finding，但第 2、3 步的紅照各步處理，有修正就照上一條重審。例外：最後一輪的 finding 出自上一輪自己的修正 commit（修正帶進來的回歸）時，可以修一次，修完只把這個新 commit 給第 3、4 點各看一次，不另算一輪；看出新問題照第 5 點的分類出口。最後一輪交回 fork 造成而沒解掉的資料遺失，歸因與保留項照第 5 點。
- 另一個例外，**補回被這次 rebase 拿掉的 fork 防護**：finding 指出的 bug 在 OT 被某個 fork 修正擋住，這次 rebase 為了照上游把那個修正拿掉（range-diff 的 `<`、修正 commit 刪了它的 hunk，或解衝突時取了上游版：第 1 步第 3 點那條），而且在 NT 上用測試或實機重現：這是回歸，任何一輪（最後一輪也一樣）都補回，FORK.md 記為上游 PR 候選。補回照第 1 步第 3 點「上游合進了 fork 某個功能的上游版」那條：搬 OT 的程式與測試，只改接線。補回 commit 帶進的回歸只照這一條算，不另用上一條的「可以修一次」。每個補回 commit 推上去後，第 1 點保留路徑與第 2 點對帳照整個範圍重跑，第 3、4 點各看這個 commit 一次，不另算一輪。看出新問題時：出在補回和 OT 不同的地方（重寫、漏搬、接線錯），就照 OT 重補，每一項防護的補回最多三次（第一次補回算在內；同一批一起補的放同一個 commit）；和 Git 等外部工具實際行為的差異在 OT 上也重現得到，照第 5 點「既有問題」不擋，另照「已知問題」的動作在 #823 加一列；其他新問題照第 5 點的分類出口。三次用完還有補回造成的問題才交人：修法明確的技術事不交給使用者（12-08 的 PR #890 照舊規則補看一次就交人，#892）。重補時刪掉前一次補回自己加的程式與測試、換成 OT 的，不算削弱閘門（第 1 點的例外）。12-03 的 PR #725 拿掉 #719 的吞鍵後，等待關窗時按 Enter，沒人按的「刪除」確認框就把檔案移到垃圾桶，當時因為最後一輪不能修而交人。
- 這一段是輪數與重審的唯一定義；第 5 點、第 6 點說的「從第 1 點重審」「回第 1 點」都照這裡。

發現要交人（例如第 1 點命中保留路徑）時先記下，**不要馬上留 needs-human**：等這個 NT 的第 2 步完整閘門與第 3 步 Fork CI 都有結果、第 3c 步該做的做完，再照第 4 步「不符合條件」那段留。使用者核可後走 approved 路徑不會重跑本機閘門與實機檢查，所以核可前就要收齊。「發現要人決定的事」不擋其他技術修正：第 2、3 步的紅照各步處理，該推的照推（核可不取代發版閘門）。所有交人出口（含第 2 步「修兩輪還不過」、第 7 步）在留言前**凍結**：先確認本機 HEAD 等於 `git rev-parse fork/rebase/vNEW`（沒推上去的修正，推上去並等它的結果，或丟掉），之後不再推；收齊的對象就是這個 sha（＝使用者要核可的），在留言裡列「閘門對照」（第 4 步「同一個 SHA」的格式），還在跑的審查與閘門等它們結束；真的做不完的項目寫明哪一項、為什麼。

下面每一處「交人」都是照第 4 步「不符合條件」那段留 needs-human（含交回方法），寫明 3b 做到哪、卡在哪，再跳第 7 步。

先在 PR 留言「自審開始」（心跳：3b 加一輪修正可能跑很久，precheck 六小時沒動靜會判鎖過期）。下面的 OB、OT、NB、NT 是佔位字，寫進指令時代換成完整 sha：OB＝UPSTREAM_BASE、OT＝FOLDED（PR 說明第三行；沒有這行就是 OLD_DEVELOP，兩者 tree 相同。FOLDED 只在本機：`git cat-file -e <它>^{commit}` 失敗（換了 worktree、gc 後）就照第 1 步第 2 點重跑重組，同樣的輸入產生同樣的 sha；不同就以新的為 OT 並改寫 PR 說明第三行）、NB＝`git rev-parse 'vNEW^{commit}'`、NT＝`git rev-parse HEAD`。每一輪（含修正後重審）開頭都重新取 NT，清單與報告都用這一輪的 NT 重建。OT 必須等於 PR 說明第三行的 sha：誤用 OLD_DEVELOP 時，range-diff 把重組前的每個 commit 列成 `<`、主題 commit 列成 `>`，報告結束碼 1。這是取錯 OT，改用 FOLDED 重跑，不是 finding。

1. **必交人路徑**：下面三份檔案清單的聯集，任何一個落在 FORK.md「Reserved for the user」的路徑就交人，留言寫明是哪個路徑、為什麼要人看。命中保留路徑只是不能自己放行，**找問題照做**：第 2～4 點（對帳、獨立審查、Codex）照樣跑完，結果與 finding 寫進 needs-human 留言，使用者核可時才看得到全貌；個別工具真的跑不起來就寫明。例外：命中的全是保留清單第一項（視窗 chrome）時不交人，記下命中的檔，其餘各點照做，通過後接第 3c 步實機檢查。
   - 手動碰過的檔：`conflicts.txt` 裡 MANUAL 類的檔，加上 `git range-diff --no-color OB..OT NB..NT` 裡 `>`（新增的修正 commit）與 `<`（被丟掉的 commit）改到的所有檔（`git show --format= --name-status <sha>`，rename 的來源與目的路徑都算），以及 `!` commit 裡 +/- 行有變的檔。`!` 的算到檔案，不算整個 commit：取第 2 點對帳報告「`!` with different +/- lines」在每個 commit 底下列的檔（所以先跑第 2 點）。同一個 commit 裡 rebase 前後 +/- 行相同的檔不算：v0.1.48 有 ClipCode 的 commit 只是 `Cargo.lock` 與註冊行變了，`crates/ide-clip/**` 逐位元組沒變，照 commit 算會誤判成碰到 ClipCode。
   - 上游這次改到的視窗 chrome：`git diff --name-status OB NB` 落在保留清單第一項（macOS 視窗 chrome）的檔，rename 的來源與目的路徑都算（上游把保留檔搬走也要人看，FORK.md 的清單跟著更新）。上游自己改了它，沒有衝突也要實機看（第 3c 步）；上游改其他保留路徑不算命中，finding 的影響另照第 5 點判。
   - 會削弱閘門的修正：修正 commit 改了 `.config/nextest.toml`、`fork-ci.yml` 裡的測試 filter、skip 或 nextest 的 `--retries` 次數，或刪掉、`#[ignore]`、`.skip` 了測試；加了行內抑制（Rust `#[allow(clippy::…)]`／`#[allow(…)]`、`#[cfg_attr(…, allow(…))]`、`// eslint-disable`、`oxlint-disable`、`biome-ignore`、`@ts-ignore`／`@ts-expect-error`、`as any`）；在 lint 或其他檢查的 baseline／允許清單新增條目；或放寬了既有斷言（改期望值遷就新輸出、`assert` 改成較寬的比較、拉長逾時讓失敗變通過）。只有符合下列例外才不算削弱，否則交人。第 3 點的獨立審查者逐一核對每個修正 commit 有沒有這幾類，結果寫進 self-reviewed 留言。純資源設定（磁碟、逾時、runner）不在此列，由審查者看。
     - 例外：**上游也紅的檢查**（測試、`format:check`、lint、deny 等，#1150、#984）。上游自己的 `ci.yml` 在 NB（`headSha` 等於 NB）也有同一個失敗，能照下面搬修正或精確排除就不擋。逐項比失敗位置或訊息主體，只有 job 名或測試名相同不算；fork 多紅的照第 2 步修。
       - 優先搬 NB 之後合進 `origin/main` 的修正；還開著的上游 PR 只在它自己的 CI 也通過該項時才搬。只原樣搬修這筆失敗的 hunk，無關的改動、範圍更寬的排除都不搬。第 3 點的獨立審查者對照 NB 的 run、上游 commit 或 PR（含 CI）與修正 diff，逐個 hunk 核對相符才不算削弱閘門（含允許清單、filter，#984）。
       - 沒有符合條件的上游修正，不另想修法。照 #252 只排除同一筆失敗，不跳過整項檢查；無法限於這一筆（如編譯錯誤）就交人。排除須逐條符合：
         - 證據用上游 NB 的 run。只有測試能改用**對照分支**：上游的 run 是綠的或沒有可比的（被取消、job 停在編譯）時，在對照分支上同一個測試也紅、失敗訊息相同才算。對照分支跑的是 fork 的 CI，所以上游有這個測試 PASS 的 run（NB 的被取消時，看之後最近一個編過、跑到這個測試的上游 `main` run）而對照分支紅，代表紅的是 fork CI 的環境，不是上游：比對兩邊的 runner 映像與工具版本（JDK、Gradle、curl…），修 `fork-ci.yml` 的環境（修正 commit），不加 filter。12-07 的 jbuild generated-source 測試要 JDK 18+，`fork-ci.yml` 在 Linux 固定 JDK 17，上游 ubuntu-latest（26.04）預設 JDK 25。對照分支的做法：`git worktree add --detach ../ar-$RUN-control <NB>`，在裡面 `git checkout OLD_DEVELOP -- .github/workflows/fork-ci.yml .github/actions .github/scripts` 後 commit（取 rebase 前、跑過綠燈的 CI 設定，不取這一輪改過的），推到 `ci-control/vNEW`（不用 `rebase/`、`ci-base/` 前綴：precheck 把 `rebase/*` 當鎖），`gh workflow run fork-ci.yml -R audichuang/openidea --ref ci-control/vNEW` 跑同一個 job；E2E 也可以在 workflow 的 Playwright `container:` 映像重現（FORK.md Merge gate）。用完刪分支與 worktree。這條路還沒實際跑過：fork-ci.yml 在純上游 tree 上跑不起來（scope 或 setup 失敗）就只收 E2E 容器重現，開 issue 記下。
         - fork 的同一項檢查連紅兩次（nextest 或 Playwright 當場重試後仍紅，其餘照第 3 步重跑一次後仍紅）。job 沒跑到該項或逾時被取消不算。
         - fork 的失敗全都對得上上游那個 job 的失敗清單，證據不能來自這次的修正。
         - 只套在紅的平台與 job。測試用完整測試名（nextest `test(=…)`、Playwright 的 spec 與標題）；非測試只准在該工具的設定裡按完整路徑排除出錯的上游檔案，檢查多條規則時限該檔該條規則，不加行內抑制。註解附 run 連結與拿掉條件，開 issue 或在追蹤 CI 排除的 issue 留言（如 #813），寫檢查項目、兩邊 run、失敗訊息與拿掉條件（上游修好後）。

         第 3 點的獨立審查者只拿 fork 與上游（或對照分支）的兩個 run id、排除的 diff，逐條核對，不給你整理的清單。兩邊失敗對不上就照第 2 步當 fork 造成的處理。PR 留言、release notes 與 Bark 寫「N 個上游也紅的項目已排除（#…）」。

     - 例外：**上游沒重建的外掛 fixture**（#1183）：照第 1 步第 4 點判定並重建，不排除，也不需要上游 run 或對照分支。第 3 點的獨立審查者重跑第 1 步第 5 點那兩條指令。
     - 例外：**這次 run 新加的測試收緊斷言**（#984）。測試是這次 run 新加的，後來又在同一次 run 用修正 commit 改了斷言。第 3 點的獨立審查者核對 OT、NB 都沒有這個測試，再比對前後兩個 commit，確認新斷言更嚴（在舊實作上會失敗），才不算削弱閘門。
     - 例外：**上游從沒跑到的新測試**。OB..NB 新增的測試，上游在 NB 那個平台的 job 停在編譯錯誤、沒跑到測試，第一次在 fork CI 跑到就紅：修正只改測試怎麼組路徑、其他平台的期望值逐位元組不變、紅的平台的期望值有程式依據時，算修測試，不算放寬斷言（v0.1.53 上游 Windows job 全停在編譯錯誤，#530）。第 3 點的獨立審查者與第 4 點的 Codex 只拿上游 run id 與修正 commit，逐條核對。
     - 例外：**補回時換成 OT 原樣**：刪的是這次 run 先前補回 commit 自己加的測試，換上 OT 的測試（第 3b 步「輪中的修正」補回那條）。第 3 點的獨立審查者拿前後兩個補回 commit 核對。
     - 例外：**照上游拿掉 fork 舊版本時一起刪的測試**。第 3b 步第 5 點「上游功能的 finding／只是做法不同」要 fork 的舊版本與它的測試一起拿掉：被刪的測試只鎖住同一個 commit 刪掉的 fork 程式（多半是上游新行為的反面），NT 上線的程式沒有失去覆蓋時，不算刪測試。逐斷言看：上游版行為相同但沒有測試涵蓋的，搬成對上游版的測試才算沒失去覆蓋；鎖的是上游新行為反面的不搬（v0.1.59：`config_file` 的三個斷言各屬一種，#919）。自審才發現漏搬、而發版閘門已經過了，照第 3 步「推送節奏」開 issue、發版後補，例外照樣成立（12-01 拿掉 fork 8205b25b8 的迴圈與 `logOptionsTabs.test.ts`，讓上游 6931 的分頁各自選項生效，#615）。鎖住第 1 步第 3 點那條、在上游版上仍重現的防護的測試不適用，要跟著搬。第 3 點的獨立審查者只拿那個 commit 逐項核對。
     - 例外：**和上游重複的測試**。上游在同一個檔加了和 fork 同名、內容逐位元組相同的測試（編不過）：刪掉 fork 那份不算刪測試，上游那份保留。第 3 點的獨立審查者用兩邊的原文核對逐位元組相同（11-30 先刪後為了這條改名補回，留了兩份一樣的測試）。
     - 例外：**上游新測試斷言了 fork 早已改掉的行為**。OB..NB 新增的測試期望上游行為，而 fork 在 OT 上就是另一種行為，依據是 FORK.md 的 standing decision，或 fork 的資料遺失防護（它的 fork issue 或 PR 有重現紀錄，OT 上有 fork 測試鎖住）：只把被 fork 改掉的那一項換成 fork 的行為、同樣嚴格（例如 Save 步驟的 `docSave` 換成 #291 的 `docAutosave` 並斷言沒有 `docSave`），不改成較寬的比較，不算放寬斷言（v0.1.55 commitFormat 的 Ruff 測試，#559）。第 3 點的獨立審查者拿那條依據（FORK.md 的行或 fork issue／PR）、OT 上同一行為的 `檔案:行` 與鎖住它的 fork 測試、修正 commit 逐條核對；兩種依據都沒有的不適用，照上游。
     - 例外：**fork 自己的測試補上上游新增的參數**。上游 OB..NB 改了某個函式的簽名，也用同樣的方式改了自己的同類測試；fork 測試只照同樣的改法補上那個參數、期望值不變（v0.1.55 的 `openTarget`，#559）。第 3 點的獨立審查者拿上游改自己測試的 commit 與修正 commit 的 diff，確認只多了那個參數。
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

   範圍只有四樣：衝突的解法（`conflicts.txt` 的 MANUAL 檔）、fork 的 hunk 碰到 OB..NB 上游改過的呼叫點（沒改的 fork 呼叫、事件、設定、動態 import 是否失效）、被丟掉的 fork commit（range-diff 的 `<`），以及上游版取代 fork 功能時 OT 有、NT 沒有的防護與鎖住它們的測試（第 1 步第 3 點那條）。上游新功能本身的品質不審（照上游，不是 fork 的閘門），只有資料遺失的訊號例外：看到就回報（第 5 點「上游功能的 finding」要先嘗試重現）。OT 裡本來就壞的也不審。沒跑起來或沒有結果就交人。

4. **Codex 兜底**：先留心跳留言。用 codex skill 跑 adversarial review，`--base` 是 NB（第 2 輪起是上一輪審過的 NT，只看新增的 commit）。focus 寫「看這次 rebase 手解的檔、被丟掉與新增的 commit、上游版取代 fork 功能時丟掉的 fork 防護，以及上游 OB..NB 的改動讓沒改的 fork 程式失效的地方（結構、事件、設定、動態 import）；上游新功能本身的問題（資料遺失的訊號除外）、能證明在 OT 上就壞的都不在範圍」，並列出第 1 點的手動檔清單。Codex 跑不起來或沒有結果就交人，不能跳過。
5. **裁定**：疑似上游自己的 bug 先照下面「上游功能的 finding」查證。
   - **既有問題**：只有能證明同一個失敗在 OT 上就存在（rebase 前就壞），才只列進第 7 步通知的細節，不擋，也不在這裡修（「範圍」那段）。fork 程式沒改不等於沒事：上游換了它依賴的結構、事件或設定（v0.1.47 拆 GitLog 後，`gitGraphBridge.ts` 原封不動的動態 import 就失效了），這類算這次的 finding。
   - **已知問題**：成立、但不值得為它擋住發版的 finding。下面每一條都要成立，並各附一句證據寫進留言；任何一條說不出證據就不適用：
     - 不是回歸：OT 上使用者能用的行為沒有變差。典型是上游這一版的新功能在 fork 上不完整。rebase 前能用、現在壞掉或變差的一律不適用。
     - 不遺失或損壞資料、不當機、不卡住 UI。
     - 不放寬 trust、權限或其他安全檢查。
     - 不在 FORK.md「Reserved for the user」的路徑上。
     - 根治要動結構（新 IPC 指令、跨 crate 介面、bindings），不是幾行修正。幾行修得掉的照「其餘 finding」修。
     - 審查者與 Codex 都沒有把它評為 high 或 blocking。

     證據要是觀察得到的：測試或實測輸出、量測數字、OT 與 NT 上同一個操作的對照，或讀到的程式路徑（`檔案:行`）。「使用者不用這個功能」不能當任何一條的證據；唯一的具名情況是只在遠端開發（`openidea-server`）才會走到的路徑：使用者沒有在用遠端開發，這只能說明「不擋使用」，「不是回歸」等其他各條仍要各自的證據（11-30 的 #594 只寫了使用者不用遠端）。說「不卡住 UI」而 finding 牽涉大量資料（上萬個 commit、大檔）時，要附量測或有上限的程式依據（#593 沒量測）。缺證據就去量、去讀，量不到才照其餘 finding 處理，不是直接交人。

     動作：在已知問題總表 #823 的表格加一列，不另開 issue。列照表頭 `| 原 issue | 問題 | 程式位置 | 狀態 | 來源 |` 寫：原 issue 填 `—`，問題寫現象與影響，程式位置寫 `檔案:行`（上游功能的 finding 寫 NB 的），狀態寫修法、「上游 PR 候選」或「照上游」，來源寫這次的 PR。寫法：`gh issue view 823 -R audichuang/openidea --json body --jq .body > <檔>`；檔案沒有那行表頭就停（讀取失敗，不寫）；同一 `檔案:行` 或同一現象已在表內（重跑的上一次加過）就不再加；加列後 `gh issue edit 823 -R audichuang/openidea --body-file <檔>`，再讀一次確認新列在、其他列數沒少，少了或讀回的與寫入前重讀的不同（別人同時在改）就從頭再做一次。確認後 `#823` 寫進 self-reviewed 留言、release notes 的「已知問題」和第 7 步的細節。不算剩下的 finding，不擋，也不用為它再審一輪（v0.1.48 的 #350：外掛讀剪貼簿在檔案加文字的混合格式下只拿到檔名；沒有這個出口時整輪交人）。

   - **上游功能的 finding**（使用者 2026-12-15 決定，#1150、#1124）：任何一輪都用測試、腳本或實機在純 NB 嘗試重現，查是不是 fork 程式、衝突解法、拿掉或漏搬 fork 防護造成的。歸因不明時，只有資料遺失在 NT 重現才當作 fork 造成。fork 造成的照「其餘 finding」修或交人，防護照「輪中的修正」補回。
     - 上游問題影響 FORK.md「Reserved for the user」（ClipCode 格式、更新鏈等）或弄壞 fork 功能，即使第 1 點沒命中檔案也交人（只影響視窗 chrome 照第 3c 步）。其餘在純 NB 重現的上游 bug（含資料遺失，同 12-14 手機重連），以及純 NB 重現不出的 finding（#729，讀碼推論不算重現），即使評為 high、blocking 也只照「已知問題」的寫法在 #823 加一列（NB 的 `檔案:行`、重現結果或「未重現」），列進 self-reviewed 留言、release notes 與第 7 步細節，不修、不加開關、不交人。既有開關照第 3d 步。安全問題不進 #823 或 release notes，只走上游 private advisory。
     - 上游換掉 OT 上的行為、只是做法不同：照上游，fork 的舊版本與它的測試一起拿掉（2026-11-29 的 standing decision）；上游版沒有、在上游版上又重現得到它擋的問題的防護不在此列，照第 1 步第 3 點搬。換掉的入口讓 fork 功能（ClipCode、Git Graph、視窗 Tab、更新器或 FORK.md 標為 the user's call 的客製化）消失的是回歸，照上一條交人。
     - 牽涉的程式在 OT 就有、只是新功能讓它比較容易碰到（v0.1.49 存檔途中打字被清 dirty，#398）：照「既有問題」不擋，另照「已知問題」的動作在 #823 加一列（一般的既有問題只列第 7 步細節，不進總表）。

   - **其餘 finding**：能用證據證明不成立的，寫進留言駁回；成立的就修（修正 commit），照第 3 步「推送節奏」推上去；這一輪三者都裁定完後，對最新 NT 從本步**第 1 點**開下一輪（上面「一輪的單位」）。修正 commit 也可能碰到保留路徑，所以要從第 1 點開始。
   - **輪數上限**：為審查 finding 修正後開的下一輪算新的一輪（只為第 2、3 步的紅而重審的不算，見「一輪的單位」）。第二輪是最後一輪，不為上游的 bug 開第三輪。最後一輪的 finding 不再修（例外見「輪中的修正」），照上面的分類出口處理：符合已知問題其餘各條、只差「根治要動結構」（幾行修得掉）的，也照已知問題在 #823 加一列，不為它交人（v0.1.53、v0.1.54 的 #530：同一機制每輪找到新路徑，不擋使用的 finding 讓整輪交人）。
   - **通過**：三者都沒有剩下的 finding（照上面判定不擋的才不算），對帳項目也都解釋了。
   - **交人**：最後一輪還有成立、又不符合既有問題、已知問題或上游功能條件的 finding，或你判斷不了、問過 advisor 也判斷不了：先照「範圍」交 Fable 裁定，它依證據判定不成立（駁回）或符合上面任一類的條件就照做；Fable 也判斷不了、還有沒解掉的 fork 問題，或剩下的是 ClipCode 格式、更新鏈、使用者客製的取捨，才交人。needs-human 留言列出 finding 與你的看法。交人前，最後一輪審查之後才加的修正 commit 也要審完（補回 fork 防護的 commit 照「輪中的修正」補回那條，可以重補）：第 3 點的獨立審查者與第 4 點的 Codex 各看那幾個 commit 一次（不另算一輪，也不因此再修：新問題照本點分類，只把剩下的 finding 連同證據列進 needs-human）。使用者核可的是整個 NT，不該由他當最後一個審查者（v0.1.49 的 needs-human 要使用者「看 4 個修正 commit」，其中「Replace in Files 不覆寫已開分頁在磁碟上的外部修改」那個沒經過任何審查）。第 1 點有視窗 chrome 命中時，交人前的第 3c 步照第 4 步「不符合條件」那段。
6. 通過 → 確認 `git rev-parse HEAD` 等於這一輪審過的 NT（不等就回第 1 點），而且第 2 步的完整閘門在這個 NT 上沒有 fork 造成的紅、第 3 步的發版閘門在這個 NT 上過了（必過的 job 還在跑就等到過了再留；紅了就照第 2、3 步修，照「輪中的修正」重審），PR 留言第一行 `<!-- auto-rebase:self-reviewed <NT> -->`，下面寫三者的結果摘要，接第 3c 步（第 1 點有視窗 chrome 命中時）或第 4 步。這個標記只是稽核紀錄，precheck 不讀。run 在這之後、推 develop 之前死掉的話，鎖過期後會從頭重來。

## 3c. 視窗 chrome 實機檢查（任何模式）

時機：第 3b 步第 1 點的保留路徑檢查（CLEAN、MECHANICAL 在第 4 步也做這一點）命中保留清單第一項（macOS 視窗 chrome），而且命中的全是它、MANUAL 的 3b 其餘各點都已通過，或這一輪要交人（第 4 步「不符合條件」，不論是不是也命中其他保留項：這時做完照樣交人，不接第 4 步的移動）。從第 0 步 approved 進來的不做：核可涵蓋了它，3c 的結果（或沒做成的原因）已寫在交人的 needs-human 裡。這是整個 skill 唯一在本機編 app、開 app 的地方。量測綁定這一輪的 NT。之後 HEAD 變了，`git diff --name-only <量過的 NT> HEAD` 全在 `fork-release.yml` 的 `paths-ignore` 清單裡（不進 app）才沿用，其他任何改動都重做（a～f 走過的檔遠多於視窗那幾個，例如分支按鈕在 `BranchWidget.tsx`）；沿用時，在 PR 對新 HEAD 留一則 chrome-verified，寫明沿用自哪個 NT 與那份 diff 的檔案清單。

「3b 其餘各點都已通過」在這裡指 SHA 已凍結：這一輪 NT 的第 3b 步第 1～5 點都有結果、沒有待修的 finding，快速檢查也過了；這時就開始 3c，和這個 NT 的完整閘門、Fork CI 同時跑，不等 CI 綠（11-30 的 3c 只花 5 分鐘，卻排在 CI 後面）。CLEAN、MECHANICAL 在快速檢查過、推上 NT 後就可以開始。CI 之後紅了要修，NT 就變了，照上一段判斷要不要重做。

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

1. **心跳與啟動**：
   - PR 留言「視窗 chrome 實機檢查開始（本機編譯約 10 分鐘）」。
   - `pgrep -fl target/debug/openidea` 有別的 worktree 的 dev app 在跑，代表別人可能正在用真實輸入，不要搶，也不要停它：每 5 分鐘再查一次，最多等 60 分鐘，每 20 分鐘在 PR 留一則心跳（寫 pid 與路徑）。60 分鐘後還在才交人。agent 與使用者常開 dev app，整點的 run 撞上就交人，等於把這一輪丟回給使用者。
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
       上游用 `hide_tab_bar` 在每次群組變動後把原生 tab bar 藏起來，所以這個檢查要在切 tab、新 tab、進出全螢幕之後都成立（上游做法會不會短暫閃出還沒量過）。
   - c. 在全螢幕裡，cliclick 點另一個 tab 的中心（螢幕座標＝視窗原點＋元素 rect 中心）。
     - osascript 讀到的 window 1 名稱換成被點的專案。
     - 再點工具列裡的分支按鈕（`header[class*=_bar_]` 裡的分支名），從 DOM 讀到 `aria-expanded="true"`。
     - 指標避開螢幕頂端（碰到會叫出選單列），用 y=20 點。上游 titlebar 在全螢幕把原生 toolbar 藏起來、讓 `NSToolbarFullScreenWindow` 透明，點不到或點到被蓋住就是 FAIL；y=20 是舊 fork 實作下量的值，上游 titlebar 下還沒重量。
     - 接著送 `key code 53` 關掉選單。
   - d. cliclick 點編輯區裡沒被蓋住的一點，從 DOM 確認 `document.hasFocus()` 是 true，再送 `key code 53`（Escape）。`AXFullScreen` 仍是 true。
   - e. 用 beta 那個寫法，從目前顯示的視窗把 gamma 以 New Tab 加入。從點 `Trust Project` 起每秒讀一次 window 1，5 秒內名稱是 gamma、frame 等於螢幕大小，tab row 有 3 個 tab。第一筆就是螢幕大小也算過：要抓的退化是停在 1440×900。
   - f. 送 ⌃⌘F 退出。window 1 回到 a 記下的 frame，不是可見區域（Mac mini 是 0,30 1920×960）。
6. **結果**：
   - 全部 PASS：確認 `git rev-parse HEAD` 等於 NT（不等就重做這一步），PR 留言第一行寫 `<!-- auto-rebase:chrome-verified <NT> -->`，下面寫 a～f 每項的量測值，再列沒測的項目：
     - 選單列在全螢幕顯示（要改全域 `defaults`，排程不改）
     - 瀏海螢幕
     - 寬視窗存檔加入全螢幕群組（#71）
     - tab 拖曳排序、Move Tab to New Window（全螢幕群組裡移出的視窗退不出全螢幕的 #352 在 v0.1.57-fork.4 已不重現；要加測就放在 f 之後，不然 f 的狀態會亂掉）
     - 關 tab、關整組與未存檔提示（#194、#207、#209）
     - 重啟後還原群組

     然後接第 4 步（交人前來做的，回去留 needs-human，寫「視窗 chrome 已實測」）。

   - 任何 FAIL：交人，附 a～f 的量測值和失敗的那一項。保留路徑不自己修。
7. **收尾**：PASS、FAIL、中途交人都要做，每個出口都跑。
   - 還在全螢幕就先 `front` 再 ⌃⌘F 退出。
   - 停掉 `DEV` 的整棵程序樹（pnpm、tauri、Vite、cargo、app），不用 `pkill` 程序名：`tree() { for c in $(pgrep -P "$1"); do tree "$c"; done; echo "$1"; }; kill $(tree DEV)`（DEV 換成 pid）。
   - `node scripts/dev-status.ts` 確認沒有 bridge、`pgrep -f "^$MAIN/target/debug/openidea"` 沒有輸出；還有殘留就對那些 pid 再 `kill`。
   - 先留證據：`E=$HOME/.cache/fork-automation/chrome-evidence/$RUN; mkdir -p "$E"`，把 a、b、e、f 那幾條視窗頂端裁切圖用 `sips -Z 800` 縮小後放進去，另寫 `$E/summary.md`（NT、a～f 每項的量測值與 PASS／FAIL、沒測的項目）。整張螢幕截圖不留：上面有使用者的其他 app。這個資料夾只在本機，不上傳；回顧時才查得到實測做了什麼（11-30 的截圖與 log 全被清掉，事後只能翻 session 紀錄）。
   - `rm -rf "$S"`，其餘截圖一起刪。
   - 刪 `~/Library/Application Support/<dev:status 回報的 identifier>/` 和 `~/Library/Caches/<同一個 identifier>/`。
   - 先量 `$MAIN/target` 再刪。
   - `~/.cargo/targets/` 下的 openidea 專案快取與 `shared-deps` 各自量：任一個超過 6 GiB，就在 `MAIN` 跑 `PATH="$HOME/.cargo/bin:$PATH" cargo build --offline --locked -p ide-core --bins` 觸發 GC。
   - 清理前後的容量寫進第 7 步的細節。
   - 不跑 `cargo clean`，不手動刪 `~/.cargo/targets`。

## 3d. 候選表與盤點（每一輪都做，任何結局）

使用者靠 rebase 途中發現的問題準備之後的 PR，所以過程中發現的錯誤一律記下，不因為這一輪不處理就略過。檔案：`C=$HOME/Project/openidea/.agent-work/upstream-steward/fork-inventory-vNEW-$RUN.md`（主 checkout 底下列進 `.git/info/exclude` 的資料夾；run 的 worktree 下一輪就會被刪）。第 1 步第 6 點推上 PR 時就建檔，之後發現一項寫一項。

**候選表**：標題 `## 這一輪過程中發現的錯誤（之後準備 PR 的候選）`，表頭 `| # | 在哪 | 怎麼重現 | 上游 main 有沒有 | 這一輪怎麼處理 |`，編號 C1、C2…。要列的：

- 解衝突時看到的上游 bug。
- 第 2 步任何紅（兩邊都紅、只有 fork 紅、負載下才紅的都算）、第 3 步任何紅的 job，包括重跑後綠的（記 run id、attempt 與失敗測試名；重跑沿用同一個 run id，靠 attempt 區分；可能是 flake）。
- 上游 NB 自己 CI 紅的檢查（第 2 步快速檢查）。
- 第 3b 步審查者與 Codex 提出而成立的 finding，含已知問題、既有問題與上游自己的 bug；駁回的不列。
- 第 3c 步實測看到的怪行為，即使不在 a～f 的判定裡。
- 修正 commit 修掉的問題也列，寫「fork 已修（commit 標題），可不可以原樣送上游」。

「上游 main 有沒有」要寫查的方法（上游 run id、在 `origin/main` 讀到的 `檔案:行`）；沒查證的寫「推論，未重現」。

「這一輪怎麼處理」寫「上游 PR 候選」之前，讀程式得來的 finding 先照 `openidea-upstream-pr` 技能「Is a fork fix worth sending?」查路徑在 NB 走不走得到、歸因的上游 PR 之前預設是不是一樣；查不到就寫「待驗證：缺 …」。

**防護核對**：首次推 NT 前逐項查 FORK.md 等上游修好就移除的防護／開關及各自的 fork 追蹤 issue，沒衝突也查。OB..NB 帶進修正就在純 NB 重跑防護自己的每個情境（fork 測試或 issue 步驟）；資料遺失防護的上游測試只能補證（#1089）。全部已修才在這次 rebase 拿掉防護與 FORK.md 條目，照第 1 步第 3 點處理測試，列 MANUAL；仍會重現或無法驗證就保留並在票上寫明。CI filter 另走第 7 步。

**盤點**：其餘與 CI 同時做。`git log --no-merges --format='%h %s' vNEW..HEAD` 的每個 commit（重組後的主題 commit，加上這一輪的解衝突與修正 commit）依它裡面的功能列成 `| commit | 功能 | 分類 | 理由 |`，一個主題 commit 可以有好幾列，理由寫 `檔案` 或 `檔案:行`。分類是：上游已有同等修正可丟／真 bug 可送上游／效能可送上游／使用者客製不送（ClipCode、設定同步、Share Project 暫存提示、更新程式鏈、macOS 視窗 Tab，以及 FORK.md 標為 the user's call 的）／待驗證／試過不送／UI 或行為取捨要開 issue 問。安全類只寫「安全類，見使用者決定」。「上游已有可丟」要對照到上游的 commit 或 `檔案:行`，除上述防護外不據此刪除。功能多時依範圍平行派 Sonnet 子代理，各自只讀、不跑 cargo。

- 「真 bug／效能可送上游」只在 `openidea-upstream-pr` 技能「Is a fork fix worth sending?」的四條都成立時標，缺一條標「待驗證」並寫缺哪條；只看標題、stat 或少量 diff 的列標「待驗證（初稿）」。派子代理時把那一節的路徑寫進 brief，不要它列「值得送上游的前 N 個」。
- 上一份盤點（同資料夾最新的 `fork-inventory-*.md`）裡同一個功能、`git range-diff --no-color OB..OT NB..NT` 標 `=` 的，沿用分類並註明「沿用 <檔名>」；沿用的「上游已有可丟」與「可送上游」仍對 NB 重查一次。CLEAN、MECHANICAL 沒跑第 3b 步，也照這條指令自己算 range-diff。
- 同資料夾 `*-results.md` 與 `fork-upstreamable.md` 判過的照它的結論改分類（上游已修 → 可丟；調參數或新功能 → 取捨；main 無從重現或量不到效益 → 試過不送；被擋兩次以上、續做只是再補一個修正的 → 試過不送）。我們送上游已合併的（`gh pr list -R l0ng-ai/openidea --author audichuang --state merged`）同一修正已在 NB 的標可丟。

盤點檔開頭寫它對應的 NT；第 7 步之前補到最終 HEAD（之後才加的修正 commit 也分類）。PR 留言、release notes 與 Bark 不貼整張表：第 7 步細節寫檔案路徑與候選數量。寫進 PR 或 issue 時，上游的 issue／PR 編號放反引號（`` `l0ng-ai/openidea#<n>` ``）。

## 3e. 提前建置發版候選

只在這一輪會自己移動 develop 時做：CLEAN／MECHANICAL 沒命中保留路徑或只命中視窗 chrome；MANUAL 的第 3b 步這一輪沒有剩下的 finding、沒有要交人的事。要交人的 run 不做：發版用的簽章與公證 secrets 只用在 pipeline 本來就要發版的 SHA。條件成立就馬上做，和這個 NT 的 Fork CI、完整閘門、第 3c 步同時跑：

```sh
gh workflow run fork-release.yml -R audichuang/openidea --ref rebase/vNEW
gh run list -R audichuang/openidea --workflow fork-release.yml --branch rebase/vNEW --event workflow_dispatch --json databaseId,headSha,createdAt
```

取 `headSha` 等於 HEAD、`createdAt` 在 dispatch 之後的 run id，記進細節（dispatch 選的是遠端分支當時的 tip，先確認 `git rev-parse fork/rebase/vNEW` 等於 HEAD）。之後 HEAD 有變：先 `gh run cancel <舊候選 id> -R audichuang/openidea`（推 `rebase/vNEW` 不會觸發 fork-release，舊候選不會自己停），再對新 HEAD dispatch。候選卡住或 gh-wait 結束碼 2 照第 6 步第 4 點；失敗只重跑目前 HEAD 那個一次（`gh run rerun <id> --failed`，冷編逾時不重跑）。失敗或重跑過都不擋移動，tag 不重用重跑的候選。候選只建置、存成 workflow artifact，不建 Release、不動 cask。

## 4. 移動 develop

CLEAN、MECHANICAL 先做第 3b 步第 1 點的保留路徑檢查：命中的全是視窗 chrome，就先做第 3c 步再回來；命中其他保留項（不論有沒有 chrome）就交人（下面「不符合條件」那段；有 chrome 命中時它會先做第 3c 步）。

條件全部成立才移動：模式是 CLEAN 或 MECHANICAL（或 MANUAL 而第 3b 步通過）、第 3b 步第 1 點的保留路徑檢查沒有命中，或命中的全是視窗 chrome 而第 3c 步留了這一輪 NT（＝HEAD）的 chrome-verified（CLEAN、MECHANICAL 也要做這一點：上游改了視窗 chrome，沒衝突也要實機看；從第 0 步 approved 進來的不用）、第 2 步沒有 fork 造成的紅、第 3 步的發版閘門過。上游也紅的檢查照第 3b 步第 1 點處理；搬修正或排除失敗都是修正 commit（模式變 MANUAL），推上去後回第 2、3 步，再進第 3b 步。從第 0 步 approved 進來的不做這段修正：第 0 步已確認這個 sha 過了發版閘門，推修正 commit 會讓核可作廢。從第 0 步 approved 進來的，使用者的核可取代模式與自審條件，不取代 CI 條件。

**同一個 SHA**：移動前在 PR 留一則「閘門對照」，每個閘門一行寫它跑的 SHA，全部都要等於 `git rev-parse HEAD`，結果寫 PASS（本機和上游一樣紅的照實寫，不寫 PASS）：快速檢查、第 2 步完整閘門（`pnpm knip`、`pnpm test`、clippy）、第 3 步發版閘門的 run（腳本印的 `evidence: <id>`；當時還沒跑完或紅的 macOS Rust tests、E2E 一併寫明）、MANUAL 的 self-reviewed、有 chrome 命中時的 chrome-verified、第 3e 步的候選（run id、`headSha`、版本、兩個平台的 artifact 名；這一行沒有或失敗不擋移動，寫明即可）。任何一行是舊 SHA 就回那一步在 HEAD 上重跑，不拿舊 SHA 的綠代替。記錄前 `git status --porcelain` 要是空的（`rust-remote` 會把 `Cargo.lock` 拉回本機，舊 SHA 的指令可能改了工作樹）。從第 0 步 approved 進來的只對 Fork CI 這一行（其餘由核可涵蓋）。保留路徑、安全規則、第 6 步推 tag 前的重查與發版授權都不因並行而放寬。

派工要停在 tag 前，**推 develop 前**先在 PR 留第 7 步的 hold-release（附 lease 預期的 develop sha），讀回確認 sha 等於 HEAD 與鎖 tip 才繼續。若 `fork/develop` 已等於 HEAD，省略推送、照留 develop-moved；否則：

```sh
git push --force-with-lease=develop:OLD_DEVELOP fork HEAD:develop
```

lease 失敗（develop 在這期間合進了別的 PR）→ 能證明完整帶進時把新 commit 帶進鎖，不從頭重來：`git fetch fork develop`，`NEWDEV=$(git rev-parse fork/develop)`，先確認 `git merge-base --is-ancestor OLD_DEVELOP NEWDEV`（develop 被改寫過就不成立），記下帶進前的 `PRE=$(git rev-parse HEAD)`，把 `git log --reverse --no-merges --format=%H OLD_DEVELOP..NEWDEV` 依序 `git cherry-pick`，再確認結果和三方合併逐位元組相同：`[ "$(git merge-tree --write-tree --merge-base=OLD_DEVELOP "$PRE" NEWDEV)" = "$(git rev-parse 'HEAD^{tree}')" ]`（merge-tree 有衝突時印的不只一行，也算不成立；merge commit 自己帶的改動會在這裡被抓到）。成立 → 推 `rebase/vNEW`，有 hold 就為新 tip 重留（lease 用 NEWDEV，舊核可失效），回第 2、3 步：新 SHA 要自己過發版閘門，第 3b 步只審帶進的 commit；之後的 lease 用 `--force-with-lease=develop:NEWDEV`，OLD_DEVELOP、FOLDED、OT 都不變。上面任何一條不成立、cherry-pick 衝突，或從第 0 步 approved 進來（推鎖會讓核可作廢）→ 有 hold 就留 needs-human、保留鎖並交回主線；其餘 HEAD 不在 `fork/develop` 或 `fork/backup/*` 上就先 `git push fork "HEAD:refs/heads/backup/rebase-vNEW-$RUN"`（從 approved 進來的 HEAD 含使用者審過的解法），再 PR 留言說明後關閉、刪 `rebase/vNEW` 與 `ci-base/vNEW`，通知「下一次 run 從新的 develop 重來」，結束。成功 → PR 留言 `<!-- auto-rebase:develop-moved <HEAD 完整 sha> -->`。尚待同意發版就做完本步的 workflow 檢查後去第 7 步。

推送成功後，新 SHA 的 develop run 可能被舊 SHA 的 run 卡住：`fork-ci.yml` 對 develop 不取消進行中的 run，週一的暖快取排程常和 rebase 撞在一起（11-30 新 run 因此 pending 7 分鐘）。推完跑 `gh run list -R audichuang/openidea --workflow fork-ci.yml --branch develop --json databaseId,headSha,status,event`：新 SHA 的 run 是 `pending`／`queued`，而另一個 run 的 `headSha` 不是新 SHA、還在 `in_progress`／`queued`，先確認 `git ls-remote fork refs/heads/develop` 仍是新 SHA、那個 run 的 `headSha` 是 `OLD_DEVELOP` 或它的祖先（`git merge-base --is-ancestor <那個 sha> OLD_DEVELOP`：真的是被取代的舊 develop，不是之後又合進來的新 commit），才 `gh run cancel <那個 id> -R audichuang/openidea`，寫進細節。只取消這種；新 SHA 的 run 已經在跑就不動別的 run。新 run 會存下同一週的快取，暖快取不會因此少掉。發版不等這個 run（第 6 步第 3 點用同一個 SHA 在 `rebase/vNEW` 上的 run 當證據）；它照跑，負責暖快取與第二次驗證，第 6 步第 5 點發版後等它。

develop 一移動（含已在 HEAD 不重推的情況）就列出這次 rebase 帶進 develop 的 workflow：`git diff --diff-filter=A --name-only OLD_DEVELOP <develop sha> -- .github/workflows/`，`<develop sha>` 在這裡是 HEAD。兩端都用 sha、不用 vOLD／vNEW：tag 可變（上游改過 v0.1.37 的 tag，第 0 步會強制更新 tags），恢復時重新解析會漏列。`gh workflow list -R audichuang/openidea --all --json path,state,name` 裡 path 在這份清單、state 是 active 的，照 FORK.md 馬上 `gh workflow disable`，寫進通知。只比對這份路徑清單：fork 自己的 workflow（包括已刪分支留下的 `zz-*` 註冊）也是 active、名稱也不是 Fork CI，用名稱篩會誤停。`pull_request_target` 從 PR 的 base 分支讀 workflow，develop 一動，下一個對 develop 開的 PR 就會觸發它（v0.1.35 的 `PR check` 幾秒內就在 PR 上貼了 needs-info）。清單裡還沒出現的，第 6 步移動 main 後再查一次。接第 5 步。

不符合條件（MANUAL 而自審沒通過、碰到必交人路徑、第 3c 步沒過或做不了、fork 造成的紅修不掉，或上游也紅又無法搬修正或精確排除）→ 不移動。第 3b 步第 1 點命中視窗 chrome（同時命中其他保留項也一樣）、第 2 步沒有 fork 造成的紅、第 3 步的發版閘門過，而這一輪的 NT（＝HEAD）還沒做過第 3c 步，就先做第 3c 步：核可後走 approved 路徑不再實機檢查，chrome 不該留給使用者在實機看（v0.1.53 的 PR #511 同時命中削弱閘門，3c 沒跑，全螢幕切 tab 沒人實測）。3c 的結果（chrome-verified 或失敗的那一項）寫進留言。PR 留言 `<!-- auto-rebase:needs-human -->` 加上要使用者看什麼（自審做到哪、卡在哪），只寫使用者才能決定或才做得到的事：要他看的每一項都說明為什麼排程自己做不了（保留路徑、權限、判斷不了的產品取捨）。不在保留路徑上的技術複核（「請看這幾個修正 commit」「這個解法對不對」）不列，交人前照第 3b 步第 5 點「交人」審完。這份 skill 或流程本身的缺口（規則沒有出口、字面和實際對不上）不拿來問使用者：照比較保守的判讀做完這一輪，`gh issue create -R audichuang/openidea` 開 issue 記下缺口與這次採用的判讀，編號寫進細節。最後一段固定寫交回方法：看完沒問題就另留一則第一行是 `<!-- auto-rebase:approved <HEAD 完整 sha> -->` 的留言，下一次排程（每小時 :37）會移動 develop 並發版。這是唯一會啟動下一輪的回覆，不要請使用者「回覆選擇」：選項要在鎖上再改的，寫明改法是在 `rebase/vX` 補 commit、等 Fork CI 綠後核可新的 tip（v0.1.50 的 #435 請使用者回文字選擇，lock 一直等，#447）。不要給使用者手動 lease 推送或發版的指令。跳第 7 步。

## 5. 對 develop 開著的 PR

`gh pr list -R audichuang/openidea --base develop --state open`：每個 PR 的分支都還在舊基底上，留言請它照 FORK.md 用 `git rebase --onto fork/develop <舊 merge-base>` 搬過來，`<舊 merge-base>` 取 `git merge-base <PR head> OLD_DEVELOP`。這個 merge-base 是上游 commit（`git merge-base --is-ancestor <它> origin/main` 成立）代表 PR 錯過了更早的 rebase、不在 OLD_DEVELOP 上：不要給這個 sha（照它搬會重放舊的 fork 主題 commit），改寫「沿用上一則搬移留言的指令」，沒有上一則就請它用 `git log --oneline <PR head>` 找自己的第一個 commit、以它的父 commit 當起點（#1159 錯過 12-16 那輪，12-17 的留言給了上游 commit `68247ebc1`，照做會重放 43 個舊 fork commit）。不要替它搬。

## 6. 發版

1. 先查要發的 sha 是否已有 tag：`git ls-remote --tags fork "refs/tags/vNEW-fork.*"` 裡有指向它的（annotated tag 看 `^{}` 那行），代表前一次 run 推完 tag 後死了：沿用那個 tag，先做第 3 點結尾的 workflow 檢查（前一次 run 可能死在 disable 之前），再跳到第 4 點看它的 fork-release run（失敗先查第 4 點，排除冷編逾時等不可重跑的情況才 `gh run rerun <id>`；找不到這個 tag 的 run 就寫進通知交人；fork-release 也會在 develop push 與每週排程跑候選版，那些 run 不算這個 tag 的發版）。同一 SHA 改發新 N 的例外見第 4 點的 Actions 停用案例。沒有 tag 才算 N：最大的 N 加一，沒有就 1。
2. 寫 release notes（繁體中文，使用者看得到的變化；不寫 commit 雜訊）存成 `$MAIN/.rebase-review/notes.md`：
   - 第一行：Release 用 `基於上游 vNEW（上一版基於 vOLD）`，main 基底照第 0 步。
   - 上游這次的重點：讀 `gh release view <tag> -R l0ng-ai/openidea --json body` 裡 vOLD 之後到 vNEW 的每一版，挑使用者看得到的改動，每項一行
   - fork 這次的改動：上一個已發布的 fork release（只有 tag、沒有 Release 的不算）的 tag 建立之後合併進 develop 的 PR（`gh pr list -R audichuang/openidea --base develop --state merged --search "merged:>=$(git for-each-ref --format='%(creatordate:iso-strict)' refs/tags/<它的 tag>)" --json number,title`；用 tag 時間不用發布時間：推 tag 到發布之間合併的 PR 會被漏掉），挑使用者看得到的，每項一行附 PR 編號；都沒有就寫「fork 功能無變更，只跟上上游」。重組後的 commit 標題是主題名，不代表這次改了什麼。
   - 第 3b 步列進 #823 的問題（含上游自己的 bug），每個一行寫現象，附「#823」；沒有就不寫這段
   - 這次 rebase 的模式與衝突一句話；第 3b 步放行的寫「MANUAL，自審通過」；PR 上有 HEAD 的 chrome-verified 留言的（含交人前那一輪留下的）接「視窗 chrome 已在 Mac mini 實測（瀏海螢幕未測）」，沒有的接「未實機測試」
3. 推 tag 前，不論從哪條路徑進來（第 4 步移動、develop-moved 續跑、發版失敗改發 `fork/develop`、RELEASE），都重查要發的 sha：`git show fork/develop:.github/scripts/fork-ci-evidence.sh > "$MAIN/.rebase-review/fork-ci-evidence.sh" && bash "$MAIN/.rebase-review/fork-ci-evidence.sh" <sha>` 結束碼 0（第 3 步的發版閘門：同一個 SHA 有一個 develop 或 `rebase/**` 上的 Fork CI run，最新 attempt 必過的 job 全綠，而且這個 SHA 的任何 Fork CI run 都沒有紅的必過 job、沒有失敗後必過 job 還沒全綠的重跑，證據 run 的必過 job 跑完之後才開始的 run 紅了不算：同一份程式已經過了，後來的紅是 flake，develop 的由 `Alert on red develop` 開 issue 追（#862）；條件見腳本開頭，release workflow 推 tag 後也會自己再查）。develop push 的 run 還在跑不等它。只因為沒有全跑的 run 而被拒（例如只改 workflow 的 develop push，scope 跳過了大部分 job）：`gh workflow run fork-ci.yml -R audichuang/openidea --ref develop` 補一次完整 run，照第 3 步「發版閘門」的等法（`gh-wait run <id> -R audichuang/openidea -t 50` 後跑腳本）再查。有紅的就不推 tag、不發版，PR 有就留 needs-human 寫明，沒有就寫進第 7 步通知。要發的 sha 之後 develop 只多了純文件 commit（`fork-release.yml` 的 `paths-ignore` 清單）時，tag 仍打在要發的 sha：那些 push 不建候選，文件也不進 app（v0.1.56-fork.8 打在 #735 之前的候選會被取消時學到的）。
   為讓 PR 先取得 macOS runner 而取消 develop push CI 時，發版前先查同一 SHA 那一輪的 job。fork.5 的 run 46760303211 顯示 cancelled，但裡面必過的 job 已經有紅的（當時看的是 `Fork CI passed`，現在腳本看必過的 job 與 `Fork CI release gate`）；另開全綠的 run 仍會被這筆失敗擋下（它在全綠的 run 跑完之前就開始了，所以第 3 點「後來的紅不算」管不到它）。遇到這種情況，先排除第 3 步的冷編逾時，再對原 run 執行一次 `gh run rerun <id> -R audichuang/openidea --failed`，等它轉綠後再查 CI 證據。

   移動 main 並推 annotated tag，同一次推送：

   ```sh
   old=$(git ls-remote fork refs/heads/main | cut -f1)
   git tag -a vNEW-fork.N <develop-moved 的 sha> -F "$MAIN/.rebase-review/notes.md"
   git push --atomic --force-with-lease=main:$old fork <sha>:refs/heads/main vNEW-fork.N
   ```

   推完再用第 4 步同一份路徑清單查一次 `gh workflow list`，main 移動後才出現註冊的就 disable。從第 0 步 develop-moved 進來的沒跑過第 4 步，在這裡照第 4 步的指令列清單，`<develop sha>` 是留言裡的 sha，OLD_DEVELOP 取 PR 說明。

4. 用 `gh-wait tag vNEW-fork.N -R audichuang/openidea --workflow fork-release.yml` 等 tag run。plan 重用同 SHA、版本、雙平台 artifact 齊全的最舊成功候選（`develop` 或 `rebase/**`，只認首次 attempt）；沒有就等任一仍在期限內的候選，最新的失敗也繼續等較舊的。候選年齡和總等待各限 330 分鐘，無可用候選就自行建置兩平台（FORK.md Release）。兩邊成功才發布、附 latest.json、更新 cask。失敗查 `--log-failed`，重用時也查候選。
   - tag 或候選的 gh-wait 結束碼 2（含逾時），立刻查該 run、同 SHA 的 tag（含 plan）和候選各自的 `gh api repos/audichuang/openidea/actions/runs/<id>/jobs`（結論、step、時間、labels）與 `gh api repos/audichuang/openidea/check-runs/<job id>/annotations`。見 `target cache not saved` 就查前面的 log；確認 `Cache reservation failed: You have reached your configured budget` 就立刻 Bark 使用者調高 Actions 快取預算（已用完，改 git 或刪快取無效）。查明仍在推進才續掛 gh-wait。
   - router 只記錄 Fork Release 排隊。job 是 `queued`、labels 含 `openidea-mbp` 且 `gh api repos/audichuang/openidea/actions/runners` 裡該 runner 是 `offline`，記時間，等超過 15 分鐘再核對（用 `gh-wait run <id> -R audichuang/openidea -t 16`，不疊等待器）。兩者持續且 `gh variable list -R audichuang/openidea` 確認 router 已移除 `FORK_MACOS_RELEASE_RUNNER` 才 `gh run cancel <id> -R audichuang/openidea`。候選不重跑，讓 tag 另找候選或自己建；tag 等取消完成後 `gh run rerun <id> -R audichuang/openidea` 整輪重跑（不用 `--failed`），若需建置，確認落到 hosted；這次不占重跑額度。
   - 冷編撞 job 上限不重跑。候選逾時被取消（第 0 步的 annotation），tag 也是冷編、同種 runner、同上限，趁它還在跑先對 develop 開 PR 調高上限，照 FORK.md 合併並收新 sha 的 CI 證據。除上述離線排隊外不手動取消 tag run（下輪接不起來），結束前不推新 tag；成功就不另發，逾時才照第 0 步發版失敗的例外改發下一個 N，推前照第 3 點重查。其餘情況照常等結果（#1127、#1128）。
   - 被 GitHub 中止的 run（job 註記「repository invocation blocked」或其他非程式原因）`gh run rerun --failed` 會回 403「This workflow run cannot be retried」，改整個 run 重跑：`gh api -X POST repos/audichuang/openidea/actions/runs/<id>/rerun`。若已知 dispatch 回 422「Actions has been disabled for this repository」，先交使用者恢復 Actions（PR 留言並跳第 7 步），恢復後再重跑。停用期間已被接受的 rerun 即使 Actions 恢復仍可能卡住：v0.1.56-fork.2 在其他 run 已成功後仍是 `queued`、零個 job，取消卻回 completed、重跑又回 already running（#620）。回報這個 run ID。從 Actions 恢復起超過 30 分鐘，該 run 仍是 `queued` 且零個 job，就保留舊 tag，在同一 SHA 依 RELEASE 流程改發下一個 N（現有最大 N 加一，推前照第 3 點重查 CI 證據）。在 PR 留言寫明舊 run 若稍後獲派，可能蓋過新版的 latest 與 cask。發布後核對 `releases/latest/download/latest.json` 的版本及 tap 的 `Casks/openidea-fork.rb` 都指向新版。只靠改程式才能修的失敗不在這裡修，通知裡寫原因。tag run 停在 publish 前的重查（`Recheck the Fork CI evidence and main`）：推 tag 之後 develop push 的紅不會擋到這裡（它在證據 run 跑完之後才開始，#862），所以看那一步印出的每個 run 與原因：證據 run 跑完前就有的紅、證據不見了，或 main 已不是這個 sha。照第 3 點處理，不靠重跑 develop run 等它轉綠（v0.1.58 這樣等了三輪 macOS、約 3 小時）。
5. 發版成功 → PR 留言結果後關閉，刪 `rebase/vNEW` 與 `ci-base/vNEW`。接著先做第 6 點與第 7 步的 Bark，再回來等：使用者等的是版本，不是剩下的 CI（12-09 發版後又等了 115 分鐘才通知，#932）。要等的是這個 SHA 還沒跑完的 Fork CI：`rebase/vNEW` 那個 run 剩下的 macOS Rust tests 與 E2E（刪分支不會停掉它），以及 develop push 的 run（`gh run list -R audichuang/openidea --workflow fork-ci.yml --branch develop --event push --commit <sha> --json databaseId` 取 id），各掛一個 `gh-wait run <id> -R audichuang/openidea`。紅了照第 3 步處理；重跑 develop 前排除冷編撞上限，並確認 `git ls-remote fork refs/heads/develop` 仍是該 run 的 `headSha`。已前進就看新 run，重跑舊的會擋住新的（develop 的 `cancel-in-progress` 是 false）。`Alert on red develop` 只在 develop push 失敗且不全是取消時開或更新 `Fork CI failures on develop`，不 @ 使用者。確認是真紅就在追蹤 issue 寫原因與修法，再推一則 Bark（標題「OpenIDEA fork vNEW-fork.N 發版後 CI 有 N 個紅」，一行原因、一行 issue 連結），不撤版；都綠就不再推，結果補進 PR 留言。
6. 再跑 `"$SKILL_DIR/scripts/mark-releases-done.sh" vNEW`：把使用者 GitHub 收件匣裡 vNEW（含）以前的 l0ng-ai/openidea release 通知標成 Done，使用者看收件匣沒有上游 release 就知道 fork 已跟上。失敗（結束碼非 0）不擋收尾，寫進第 7 步通知。

## 7. Bark 通知（有做事就推）

通知前對照 fork 的 open issue（含前輪等上游修正的票）、自審紀錄與實際 `fork/develop`（隔離測試查原平台結果）。整張已解決才留一句中文證據（commit、PR 或 run ID）關票；第 3d 步移除的防護等發版成功才關追蹤票。部分解決的寫明剩餘項目。發版收鎖後，本輪負責人從最新 `fork/develop` 開一般 PR 移除第 3 步列出的 CI 排除，原平台通過、合併後才算解決。疑似安全問題只記私下報告。

任何結局都先把第 3d 步的候選表寫完（放棄 rebase、交人也一樣）。保留鎖給人的結局（第 1 步放棄、第 2、3 步修不過、第 4 步不移動），還沒有 PR 就照第 1 步第 6 點開（交人用的 PR 不要求快速檢查通過，PR 說明寫哪一項沒過、輸出尾段；放棄 rebase 的不要把 HEAD 推上去蓋掉鎖，PR 說明寫卡在哪個檔），再留言 `<!-- auto-rebase:needs-human -->`。沒有這個留言，precheck 六小時後會判定鎖過期，把分支刪掉重跑，使用者接手的東西就沒了。

派工停在第 4 步前或移動後等同意發版，回報主線也推 Bark（「vNEW 等主線推送／等同意發版 PR #N」）。後者在第 4 步推送前留 `<!-- auto-rebase:hold-release <完整 sha> -->`，附同 sha 的 `<!-- auto-rebase:approved <完整 sha> -->` 交回方法。只限使用者明確同意後以 `audichuang` 核可；worker 與排程同帳號也禁止自行核可。留言與 Bark 都寫「不發就保留鎖、不核可，請主線處理回退；關 PR 或刪鎖都不能取消發版，刪鎖可能自動補發」。保留 PR 與鎖，只寫第 6 步第 2 點的 notes，不推 tag。提早交回前把 `$MAIN/.rebase-review/` 整份（含 notes.md 與閘門證據）複製到 `~/Project/openidea/.agent-work/upstream-steward/rebase-vNEW-$RUN/`，核對後回報路徑。

一次交人只留一則 needs-human。留完之後要補充或更正（多驗了一項、上一則寫錯），先重讀 PR 留言，用 `gh api -X PATCH repos/audichuang/openidea/issues/comments/<id> -F body=@<檔>` 改那一則，或另留一則第一行不是標記的留言。不要再留第一行是 `<!-- auto-rebase:needs-human -->` 的留言：precheck 只認排在最後一則 needs-human 之後的 approved，所以使用者在這之間留的核可會作廢（v0.1.53 的 PR #511：run 在 06:59Z 交人後 07:03Z 補了一則 needs-human 的更正，蓋掉 07:01Z 的核可，晚一小時發版）。更正改變了要使用者決定的事、而他已經核可時，在補充留言裡寫明，撤回由他自己留 needs-human。排程在核可之後留 needs-human 的情況：第 0 步拒絕核可（sha 的 Fork CI 不綠，或上游撤回了 vX 的 Release）、第 4 步持有 hold 時 lease 失敗，以及第 6 步第 3 點推 tag 前重查 Fork CI 不綠。

送 Bark 前核對：已解決的 fork issue 已關、遇到技能缺口已開票、notes.md 首行符合基底（main 用第 0 步、Release 用第 6 步）、提早交回的檔案已複製。組內容與送出在同一個 Bash 指令裡：

```
doppler run -p shioaji -c dev -- uv run --no-project python - <<'PY'
import json, os, sys, urllib.request
title = "OpenIDEA fork <已發 vNEW-fork.N｜vNEW 等你看 PR #N｜vNEW 卡在第 X 步>"
body = """（最多 4 行）"""
if not title.strip() or not body.strip():
    sys.exit("推播內容是空的，不送")
payload = json.dumps({"title": title, "body": body, "group": "openidea"}, ensure_ascii=False).encode("utf-8")
req = urllib.request.Request(os.environ["BARK_URL"], data=payload, headers={"Content-Type": "application/json; charset=utf-8"})
resp = json.load(urllib.request.urlopen(req, timeout=15))
print("bark:", resp)
sys.exit(0 if resp.get("code") == 200 else 1)
PY
```

使用者在手機上看推播，嫌逐項列出太複雜。body 最多 4 行、每行一件事，不寫 sha、run id、衝突細節：

1. 結果一句：跟上哪一版上游、模式（自審放行的寫「MANUAL，自審通過」，再接「視窗 chrome 已實測」或「未實機測試」）；沒發版就寫為什麼（必交人路徑、自審 finding、chrome 實測沒過、哪一步紅、lease 失敗）
2. 只有使用者能做的事（有才寫，例如看 PR、處理第 0 步沒刪的 worktree）。對 develop 開著的 PR 已在 PR 上留言，不寫
3. 一個連結：發版成功給 release，否則給 PR
4. 發版成功時固定寫：`app 下次啟動會提示更新，按更新即可`

例：

```
跟上上游 v0.1.41（MANUAL，已核可）
https://github.com/audichuang/openidea/releases/tag/v0.1.41-fork.1
app 下次啟動會提示更新，按更新即可
```

閘門與 CI 的狀態照實寫：有「上游也紅」或排除不擋的項目時，不寫「都綠」「全過」，寫「N 個和上游一樣紅」（v0.1.47 的推播說閘門都綠，其實遠端 nextest 有 2 個和上游一樣的紅）。

細節（衝突、這次列進 #823 的每個上游問題與影響、閘門與 CI、重跑過或上游也紅的 job、develop 有沒有移動、對 develop 開著的 PR、沒刪的 worktree、第 3d 步盤點檔的路徑與候選數量、第 3c 步證據的路徑）寫在 PR 留言與對話裡。前面各步說「列進通知」「寫進通知」的，也寫在這些細節裡，只有要使用者動手的才進 Bark。最後在對話裡印出 Bark 的內容，再列這些細節。

## 限制

- 不 push `origin`、不對上游開 PR。`main` 與 tag 只在第 6 步動；`develop` 只在第 4 步那一次 lease 推送動。
- 不刪 `backup/*`；不動 `~/Project/openidea` 主 checkout（只在它的 `.agent-work/` 存盤點與交接檔，不碰 git 狀態）；暫時 worktree 只用 `../ar-$RUN-*`，用完刪。
- 不放寬的三條，任何例外與 Fable 的裁定都不能越過：fork 造成的紅不放行；fork 造成的資料遺失要擋（NT 重現但歸因不明也算）；ClipCode 格式與更新鏈交給使用者。
- 不在本機編 Rust（Mac mini 磁碟），不安裝或更新 app、不開 app。唯一例外是第 3c 步的 `pnpm dev:app`，做完照它的收尾清掉。
