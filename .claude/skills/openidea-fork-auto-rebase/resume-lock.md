# 有 `rebase/vX` 時怎麼接手

SKILL.md 第 0 步在已有鎖時讀這份。「第 N 步」都指 SKILL.md 的步驟。由上往下，做第一個符合的：

1. **hold**：先查鎖最新 PR 的 `hold-release`。
   - 已關閉的 PR 只認 `headRefOid` 和 hold 的 sha 都等於鎖 tip 的那次暫停，否則當作沒有 PR。
   - 只認最後一次 hold；approved 要排在最後一次 hold 與最後一則 needs-human 兩者之後，取最後一則，sha 須等於 hold 和鎖 tip，不要求有 develop-moved。
   - 未核可（`release held`）就停，不收鎖、不過期。PR 開著時 hold 格式錯或 tip 變了也擋，須補正確的 hold 再核可。
   - 已核可（`release approved`）：重開已關的 PR。核可的 tip 已在 `fork/develop` 歷史上就重留同 sha 的 develop-moved，接下一項；還沒移動則走 approved 那項的閘門與第 4 步，沿用 hold 記的 lease，不重留同一個 hold。
2. **develop-moved**：PR 開著、有 `<!-- auto-rebase:develop-moved <sha> -->` 留言（前一次 run 移動 develop 後、發版途中死了，或發版失敗）→ vNEW=vX、PR=那個 PR，直接做第 6 步，發的是最後一則 develop-moved 留言裡的 sha；vOLD 與 OLD_DEVELOP 取 PR 說明。
   - **發版失敗的例外**，下面全部成立時改發 `fork/develop`：
     - 那個 sha 已有 `vX-fork.N` tag，但這個 tag 沒有已發布的 Release（`gh release view <tag> -R audichuang/openidea` 失敗）。
     - 它最近一次 fork-release run 是 completed failure，或是 completed cancelled 而且有個被取消的 job 帶 `The job has exceeded the maximum execution time` annotation。人手取消或被新 run 取代的 cancelled 沒有這行，不算，留給使用者。
     - `fork/develop` 已經越過它（`git merge-base --is-ancestor <sha> fork/develop` 成功、兩者不同）。
     - `fork/develop` 的 develop push Fork CI `Fork CI passed` 成功。
   - 原因：tag 的 run 永遠用 tag 那個 commit 的 workflow，workflow 本身的問題重跑修不好，只能發新的 commit。
   - 做法：先在 PR 留一則第一行是 `<!-- auto-rebase:develop-moved <fork/develop 完整 sha> -->` 的留言，寫明舊 tag 為什麼失敗、`<舊 sha>..fork/develop` 帶進哪些 commit，再做第 6 步，它會照常算下一個 N。舊 tag 不刪也不移。precheck 看到這個狀態就起 run，不等鎖過期。
3. **approved**：PR 開著、沒有 develop-moved、**最後一則** `<!-- auto-rebase:approved <sha> -->` 留言排在最後一則 needs-human 之後、sha 等於 `git rev-parse fork/rebase/vX`（和 precheck 同一個定義）。sha 不等代表核可後又推過，排在 needs-human 之前代表之前的 run 已拒絕它：兩者都是核可作廢，照下一項處理。符合就 vNEW=vX、PR=那個 PR，vOLD 與 OLD_DEVELOP 取 PR 說明，依序：
   1. 確認這個 sha 過了第 3 步的發版閘門（那裡的腳本結束碼 0）。核可只解除需要人決定的事（保留路徑、自審沒過的取捨），不取代發版閘門；上游也紅的檢查在交人前就照第 3b 步第 1 點處理。沒過就 PR 留言 `<!-- auto-rebase:needs-human -->` 說明 CI 哪裡不綠、核可不能放行，跳第 7 步。
   2. 確認上游沒撤回這個基底：
      - 鎖名是 `vX.Y.Z-main-<9 碼>`（使用者指定的上游 main 基底，FORK.md Terms 的「A `main` base」）：`git merge-base --is-ancestor fork/ci-base/vX origin/main`，不成立才算撤回。`ci-base/vX` 指向新基底；PR 說明的 `upstream-base` 是舊基底，不能用。
      - 其他鎖：`gh api repos/l0ng-ai/openidea/releases/tags/vX --jq .draft`，錯誤訊息含 `HTTP 404`（撤下或改回草稿的 Release 對外都是 404）或印出 `true` 就是撤回。其他失敗（403、額度用完、網路）都不算撤回：不留言，跳第 7 步，下一次排程再查（核可之後的 needs-human 會讓核可作廢）。
      - 撤回了就不移動、不發版，PR 留 needs-human 寫明撤回與鎖上不會被 rerere 重放的修正 commit（下一輪從頭 rebase 時要搬），跳第 7 步；precheck 等上游發下一版再收鎖。
   3. 都符合就 `git checkout --detach <sha>`，從第 4 步的「同一個 SHA」做起（不重跑 rebase 與閘門），接著第 5、6 步。
4. **收鎖**：PR 開著、有 `<!-- auto-rebase:needs-human -->` 留言、沒有符合上一項的 approved（precheck 只在它過時才讓你跑到這：上游出了更新的 release，或 develop 已經在 vX）：
   - `rebase/vX` 的 tip 不在 `fork/develop` 或 `fork/backup/*` 上就先 `git push fork "fork/rebase/vX:refs/heads/backup/rebase-vX-$RUN"`。
   - PR 留言說明原因後 `gh pr close`，刪 fork 的 `rebase/vX` 與 `ci-base/vX`。
   - 重新判斷：vNEW == vOLD 就結束、不推通知；否則 NEW。
5. **鎖過期**：其他（precheck 印 `stale lock`，或使用者確認前一次 run 死了）→ 同樣先備份不在 develop／backup 上的 tip、關 PR（有的話）、刪兩條分支，再照 SKILL.md 第 0 步「沒有 `rebase/*`」重新判斷是結束、RELEASE 還是 NEW（develop 可能已經移動過）。main 基底的鎖收掉後就停，寫進第 7 步通知，要不要重來由使用者決定。不續跑半途的 rebase：從頭重來比較可靠。

main 基底的鎖（`vX.Y.Z-main-<9 碼>`）走 develop-moved 或 approved 時：第 6 步只有 tag 名與 N 用 `vX.Y.Z`（去掉 `-main-…`），其他用到 vNEW 當 git ref 的地方（第 3d 步盤點的 `git log vNEW..HEAD` 等）都用 `fork/ci-base/vX`，否則上游 commit 會被列成 fork 的改動。notes 第一行寫「基於上游 main `<9 碼>`（版本 vX.Y.Z）」。
