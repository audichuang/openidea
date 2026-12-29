# 已知問題總表（上游既有、fork 不修）

每列一個問題。NB 是那次 rebase 的新上游基底。auto-rebase 第 3b 步的「已知問題」與「上游功能的 finding」在這裡加一列，不另開 issue。原 issue 都已關閉（細節在各自的留言；這張表 12-22 以前是 #823，當時的留言也在那裡）。

處理方式：上游修好並隨 rebase 進來 → 刪列；要修就開 issue 走一般 PR；根源在上游的交給 Openidea管理員 bot 排上游 PR（`openidea-upstream-pr`）。安全問題不寫在這裡，只走上游 private advisory。

<!-- 下面的標記讓 oxfmt 不替表格補空白對齊，新列也不用對齊 -->

<!-- prettier-ignore-start -->

| 原 issue | 問題 | 程式位置 | 狀態 | 來源 |
| --- | --- | --- | --- | --- |
| #381 | 三欄合併畫面：滑鼠所在那欄捲到底後，其他欄的尾端捲不到 | 上游 | 12-04 讀碼確認仍在 | — |
| #409 | Git Graph／Git Log：長線收成箭頭後的兩個畫法問題 | 上游 `graph.ts`（fork 版輸出與上游相同） | 12-05 對照測試確認在上游輸出 | — |
| #452 | Combined diff 大量檔案快速捲動時的慢幀與空白區塊（未達 2% 目標） | 上游虛擬化 | 仍在 | — |
| #593 | Maximize Commit Message 一次掛載全部選取的 commit（上萬筆時） | 上游 `CommitMessage.tsx`（`l0ng-ai/openidea#6864`） | 推論未量測；上游 PR 候選 | PR #592 |
| #668 | macOS 縮放中的群組加分頁後，取消縮放整組落在 0,30 1900×940 | 上游 AppKit 層（打開上游 New Tab 流程結果相同） | 12-05 實測 | — |
| #727 | 關窗時輔助文件視窗詢問期間，其他專案視窗可能 3 秒後先關掉 | 上游 `l0ng-ai/openidea#7501` 流程 | 讀碼推論 | — |
| #751 | One-shot automation 在 host 中途結束時遺失自排的下一次 | 上游 | 讀碼確認仍在 | — |
| #802 | 視窗群組以分頁加入失敗時，回滾不會還原原本的來源群組 | 上游 `src-tauri/src/window_groups.rs` `JoinRollback` | 讀碼推論，未重現 | PR #798 |
| #803 | 視窗群組存檔失敗時，專案已開啟卻回報開啟失敗 | 上游 `src-tauri/src/commands/app.rs`、`src-tauri/src/commands/window.rs` 的 `persist(&app).await?` | 讀碼推論，未重現 | PR #798 |
| #809 | 開啟單擊篩選（branchClickFilters，預設關）後，分支面板 ⌘／Shift 多選不保留給工具列與右鍵批次操作（範圍只會縮小） | 上游 `src/features/vcs/log/BranchesPanel.tsx` 的 `manual.key !== filterKey` 清選取 | 12-05 vitest 重現；三種保留寫法都會擴大範圍，重現測試在 `.agent-work/issue-triage-20261204/branch-panel-809-810-tests.patch` | PR #798 |
| — | Local History 還原已刪除的檔：同文字、只差換行或編碼的兩筆紀錄共用一個 id，選較舊的那筆仍寫回較新的位元組（文字相同） | 上游 `crates/ide-workspace/src/history.rs` 的 `undo_blob`（`l0ng-ai/openidea#8198`） | NB 上探針重現；上游 PR 候選（版本 id 與內容 blob 分開）。fork 的存檔紀錄因 #851 不附位元組，只剩外部變更與原始內容的紀錄會遇到 | PR #850 |
| — | UTF-16 檔的未存文字含帶 0x0A 位元組的字（如「上」）時，Annotate 行數截斷後可能錯位（推論，未實跑；rebase 前 fork 版相同） | `crates/ide-vcs/src/write.rs`（`--contents` 退路的行數截斷） | 上游 PR 候選 | #890 |
| #759 | 暫存區取消勾選 repository 時，被 IDE 忽略名單隱藏的 staged 檔仍隨 Merge（與一般暫存區提交）一起提交 | 上游 `crates/ide-vcs/src/status.rs` `collect` | 讀碼推論，未重現 | PR #755 |
| #759 | 關掉「未追蹤檔分開顯示」時，只剩未追蹤檔的 repository 取消勾選仍完成它的 Merge；Merge 中途切換 staging／Commit All 設定，Commit 按鈕要等下次狀態更新才跟上 | fork `src/features/vcs/commitSelection.ts` 的 `hidesStaged`（只看 changes 組）與 `useMergeCommittable`（未訂閱設定） | Fable 審查讀碼，未重現 | PR #825 |
| — | 比較視窗（Diff／部署比較）裡唯讀檔有未存修改時，Save 不寫入也沒有提示，Git 操作與 Synchronize 直接用磁碟內容進行；修改留在視窗，關窗時交給專案視窗，不丟 | `src/editor/core/embeddedDocuments.ts` 的 `save`／`savePaths`；`DocModel.save` 對唯讀檔直接返回 | 照上游（`l0ng-ai/openidea#8776`）；讀碼，未實機重現；上游 PR 候選：操作前提示有未存的唯讀檔 | PR #850、#913 |
| — | 外部寫入長度不變、又把 mtime 改回原值時，autosave 可能把它蓋掉（#291 用內容 hash 擋，已移除，回到上游行為） | 上游 `crates/ide-workspace/src/documents.rs` autosave 的磁碟比對只看 mtime／長度 | 2026-12-09 存檔防護實測情境 6，上游同樣；上游 PR 候選 | PR #928 |
| #514 | 套用重構後外部程式又寫入同一檔，再 undo，在特定順序下會蓋掉外部寫入 | 上游 `crates/ide-workspace/src/documents/workspace_edit.rs` | 2026-12-09 存檔防護實測情境 9，fork 與上游相同 | PR #928 |
| #533 | UTF-16 解碼有損，或檔案被換成 JPEG 時重新載入，可能把替換字元當成文字載入（fork 的重載防護隨 #291 移除） | 上游 `crates/ide-vfs/src/encoding.rs` | 審查判讀，未實機重現 | PR #928 |
| — | 按「在新視窗中開啟」而存檔途中又打字時，分頁留在原處，沒有反應也沒提示 | fork `src/editor/core/controller.ts` `detachTab` 存檔後的 dirty 檢查（#928） | 讀碼，單元測試只驗分頁留下 | PR #928 |
| — | Windows：裝過舊 fork 的機器，檔案總管「Open Folder as OpenIDEA Project」登錄項更新後仍在，解除安裝也不會移除 | fork 舊版的 NSIS hook 寫入，那個檔已從 repo 移除 | 讀碼；只影響舊安裝 | PR #930 |
| — | 下載依賴 jar 後，External Libraries 清單偶爾仍是舊的，直到 manifest 或被追蹤的資料夾再變動（唯讀清單，不遺失資料）：jar 寫入若和上次 stamp 落在同一個時間戳刻度，`dependency_groups` 直接回快取 | 上游 `crates/ide-sdk/src/libraries.rs` `dependency_groups`（upstream PR 9553） | 純上游在 ubuntu-22.04 也紅（`a_dependency_jar_downloaded_after_the_listing_shows_up`）；機制是讀碼推論；上游 PR 候選 | PR #975 |
| — | Git Log 作者選單：`mailmap.file` 設成相對路徑、IDE 又從 repo 外啟動時，作者選單的項目篩不到任何 commit（讀碼推論，未重現） | 上游 `crates/ide-vcs/src/history.rs` 作者清單（fork 的 `fork_log_users` 已照上游拿掉） | 上游 PR 候選 | PR #1032 |
| — | 信任模式下 status 會觸發 partial clone 的 lazy fetch；promisor 遠端掛住時 Changes 的 status 一直等（fork 原本的 `GIT_NO_LAZY_FETCH` 已照上游拿掉） | 上游 `crates/ide-vcs/src/status.rs` `run_status` | 上游行為；上游 PR 候選（status 加 `GIT_NO_LAZY_FETCH`） | PR #1030 |
| — | Git 2.34.1：partial clone 的 promisor 遠端被移除後，status 遇到 `fatal: unable to read <oid>`（2.34.1 的 stderr 不同，fork 只認得 `transport ... not allowed` 那種） | 上游 `status.rs` 的 `--no-renames` 重試判斷 | 讀碼推論，未重現；舊版 Git 限定 | PR #1030 |
| — | 啟動時重開 SSH 專案、握手卡住時按 Cancel：主視窗回到 Welcome，但已存的視窗群組要等握手結束才還原（fork 的遠端重開取消已照上游拿掉） | fork `src/features/welcome/session.ts` 的 `reopenLastProject` finally、`src/platform/forkStartupProject.ts` | 只影響遠端開發（使用者不用）；修法：遠端嘗試失效時就解除等待 | PR #1042 |
| — | macOS 冷啟動後的第一次更新檢查若早於 PAC 腳本下載完成，會直連；只有 PAC 能出去的網路上這次檢查失敗，下一次自動檢查在 4 小時後 | 上游 `crates/ide-http/src/pac.rs`（腳本在背景載入，未載入前用手動代理設定） | 讀碼推論，未重現；上游 PR 候選（第一次載入時等待腳本，有上限） | PR #1044 |
| — | 視窗群組：還原還沒做完時就存檔（例如啟動中取消結束、關掉專案），還沒重開的群組會從 `window-groups.json` 消失（fork 的 `groups_restore_done`／`groups_unrestored` 守門已照上游拿掉） | 上游 `src-tauri/src/window_groups.rs` `persist`（只寫目前開著的視窗）、`restore` | 讀碼推論，未重現；上游 PR 候選（還原沒完成時合併舊檔） | PR #1081 |
| — | 視窗群組：(1) 成員重開出錯（資料夾不存在以外）時，下一次存檔就不再有它；(2) 還原的分頁在信任提示按「不開啟」後留在 Welcome，在它關掉或開成專案之前整個工作階段都不存檔，之後新開的專案也不會存（舊檔保留） | 上游 `src-tauri/src/window_groups.rs` `restore` 的 `reopen_saved_window`、`crates/ide-workspace/src/window_groups.rs` `session()` 的 `projects?` | 「不開啟」時舊檔保留是實測，停止存檔是讀碼推論；上游 PR 候選（略過無專案成員） | PR #1081 |
| — | 視窗群組：以 reopenLastProject=false 啟動、之後在 Welcome 打開這個設定再開專案，會在工作途中重開上次的群組 | 上游 `window_groups.rs` `restore` 先判斷設定才 `groups_restored.swap` | 讀碼推論（Codex），未重現；上游 PR 候選（先 swap） | PR #1081 |
| — | 視窗群組：還原等待期間被關掉的視窗 label 仍會 merge 進群組 model（fork 的 `group_windows` 已照上游拿掉） | 上游 `window_groups.rs` `restore` 的 `merge(group.members)` | 讀碼推論，未重現 | PR #1081 |
| — | Linux：分頁加入群組時 `copy_frame` 把群組的位置給新分頁，但 window-state 在視窗 map 後可能把它移回這個 label 自己存的位置（fork 的 `frame_inherited` 已照上游拿掉） | 上游 `src-tauri/src/window_groups/frames.rs` `copy_frame`、`linux_window_state.rs` `restore_position` | 讀碼推論，要 Linux 桌面才能重現；使用者不用 Linux | PR #1083 |
| — | VCS 狀態讀取錯誤橫幅：status 這次成功但 branch info 失敗時，前一次的錯誤橫幅不消失；反過來也可能漏報。只影響警告，不影響資料 | `src/features/vcs/store.ts` 的 `"error" in selected` 分支（上游 9794）沒更新 fork 的 `statusError` | 要依倉庫追蹤 statusError；直接更新會讓局部刷新清掉別的倉庫的錯誤 | PR #1084 |
| — | ClipCode：經「指向倉庫子資料夾」的符號連結拼寫的選取路徑對不上倉庫相對路徑（單選回 Nothing to copy，多選少複製該檔）；目前 UI 產不出這種路徑（Fable 讀碼裁定） | `crates/ide-host/src/ops/clip.rs` `rel_set` 的 fallback | 在 fallback 補「祖先 canonicalize 後在倉庫內」的比對，幾行可修 | PR #1167（rebase 到 v0.1.60-main-e4ee634b4） |
| — | Local History 執行期容量清理（上游 PR 10950）可能刪掉同一次刪除操作還要用來 Undo 的 blob：容量設小（16 MiB）時一次刪掉 20 個各 1 MiB 的檔，Undo 只還原一部分，沒有垃圾桶時遺失內容 | `crates/ide-workspace/src/history.rs` 的 `capture_deletion_undo` 與 `maybe_enforce_retention`；`crates/ide-host/src/ops/fs.rs` 呼叫它的刪除流程 | 讀碼推論，未重現（Codex）；照上游 | PR #1174（rebase 到 v0.1.61） |
| — | 共用專案（桌面與手機同開一份未存文件）的 Close Other Tabs：在一個分頁選 Don't Save 後於另一分頁取消，整批中止但已釋放的文件引用沒還原；再關一次選 Don't Save 會再減一次引用，手機端的未存編輯可能失去後端資料 | `src/features/app/closeGuard.ts:583-589`（NB，上游 `e19c735721`）；`src-tauri/src/window_groups.rs:586-596`；`crates/ide-workspace/src/documents.rs:962-988` | 讀碼推論，未重現（Codex）；使用者不用手機端（不擋使用）；照上游 | PR #1174（rebase 到 v0.1.61） |
| — | 遠端開發：從專案 B 執行 Update Remote Server 時只檢查發起的視窗，同一伺服器上斷線專案 A 留在後端的未存編輯會隨 daemon 重啟被清掉 | `crates/ide-host/src/upgrade.rs:247-262`（NB，上游 `258647052f`）；`src/features/remote-dev/index.ts:353-365` | 讀碼推論，未重現（Codex）；只在遠端開發走到，使用者沒有在用；照上游 | PR #1174（rebase 到 v0.1.61） |
| — | 退出桌面程式時，手機在桌面沒開的文件裡留下的未存編輯不會被檢查，可能遺失 | `src/features/app/closeGuard.ts` 的 `projectShared` 檢查（上游 PR 11277）；`src-tauri/src/mobile.rs`；`crates/ide-host/src/lib.rs` | 讀碼加模擬依賴重現，未以實際手機重現；使用者不用手機端（不擋使用）；照上游，上游 PR 候選 | PR #1182（rebase 到 v0.1.61-main-76b9b056a） |
| — | 分頁 Git Log 圖：Refresh 時頂端出現新的合併或新分支頂端，顏色編號整段位移，已載入的清單整份重排（10,000 列 66.8 ms，線性時 8.0 ms；排版每 12 ms 讓出，不卡 UI） | `src/features/vcs/pagedLogGraph.ts` 的 `resync` 對 `nextColor` 的檢查 | 修法：依顏色差重編保留列與 checkpoint | PR #1182（rebase 到 v0.1.61-main-76b9b056a） |
| — | Agent 草稿防護擋休眠擋得太寬：(1) 共用 localStorage 裡其他專案的草稿也算，任一視窗有草稿，所有視窗都不能休眠；(2) @檔案插入後再刪空文字，殘留的 FileRef 讓空白輸入框仍擋。手動 Hibernate Tab 也會被拒，只顯示通用訊息、看不到原因。方向保守，不丟資料 | `src/features/agents/forkDraftGuard.ts` `draftLostOnReload`；`src/features/agents/storeState.ts`；`src/features/agents/Composer.tsx` | 補充測試重現；修法：改用 `composerModel.ts` 的 `canSend`、只看本視窗的草稿 | PR #1182（rebase 到 v0.1.61-main-76b9b056a） |
| — | 分頁 Git Log 圖：合併邊的次要父提交先載入、之後的 Refresh 又移出載入範圍時，重用列沿用舊色號，只影響顏色 | `src/features/vcs/pagedLogGraph.ts` 的 `sameOrder` | 6 頁 1,800 筆重現；修法：以父提交為 colorKey 的 lane 一律比色號（隔離副本驗過） | PR #1182（rebase 到 v0.1.61-main-76b9b056a） |
| — | Web 版或 `--stdio` 複製 ClipCode：回覆編碼後超過 256 MiB 時，outbound 預算會取消整個連線，同時進行的其他呼叫一起失敗，複製顯示失敗；之後前端自動重連，可以繼續用。桌面版不走這條；上游的 `doc_open` 開 256–512 MiB 的檔也會撞 | `crates/ide-host/src/web_server/mod.rs` 的 `acquire`（上游 11463）；`crates/ide-host/src/ops/clip.rs` | 實測（2026-12-27）：255 MiB 成功，257 MiB 斷線；上游 PR 候選：超額的回覆只對那個 request 回錯誤；fork 側根治是 `clip_copy` 改用 Channel 分段 | PR #1195（rebase 到 v0.1.61-main-85b6d51ef） |
| #1211 | Windows：已下載並等待安裝的更新 A 還沒裝，又對較新的 B 按安裝時回報「已安裝」，重啟裝的是 A；下一次檢查才會再提供 B（多一輪更新，不丟資料） | 上游 `src-tauri/src/updates.rs:187-209` `InstallCoordinator::begin_or_join`（不比版本；上游 commit `972f8f9b52`） | 讀碼推論，未重現；上游 PR 候選 | PR #1229 |
| — | 傳訊息給 Agent 前會先存所有未存檔的文件（`saveDocumentsForAgent` → `saveAll`，explicit），檔案在磁碟上同時被外部程式改過時會被蓋掉 | 上游 `src/features/agents/store.ts` `saveDocumentsForAgent`（upstream PR 11924） | 讀碼推論，未重現；上游 PR 候選：有外部修改的文件不自動存，照一般存檔衝突處理 | PR #1259 |
| — | Windows：同一個網路分享對應到兩個磁碟機代號時，同一個檔會得到兩個路徑，開成兩份文件 | 上游 `crates/ide-core/src/canonical.rs` `canonicalize`（upstream PR 11791） | 讀碼推論，未重現；上游 PR 候選 | PR #1259 |
| — | 視窗群組（macOS）：把分頁從「全螢幕、其他分頁都在休眠」的群組移到另一個群組時，若剛喚醒來頂替的分頁在全螢幕轉場期間被關掉，加入會被拒，移動的分頁落單；休眠分頁不遺失，轉場結束後再加入一次即可 | `src-tauri/src/window_groups.rs` 第二次 `show_replacement` 之後沒有再等；`rollback_join` 不放回來源群組 | 讀碼推論，未重現；修法：重複「顯示替代分頁、等轉場」到穩定，隨 fork 的轉場檢查一起列上游 PR 候選 | PR #1259 |
| — | Agent 任務的行內 diff 評論還沒送出（含輸入中的草稿）時，切到別的專案分頁後原分頁休眠，評論會消失：休眠防護只看文件、一般審查草稿、圖片與 PR 草稿，不看這個只在記憶體的 store | 上游 `src/features/app/closeGuard.ts` `hasUnsavedChanges`、`src/features/agents/diffReviewComments.ts:122`（`l0ng-ai/openidea#13270`） | 單元測試重現（有評論時 `hasUnsavedChanges()` 為 false；兩檔與 NB 相同）；上游 PR 候選：把待送評論與草稿算進 `hasUnsavedChanges` | PR #1274 |
| — | 完整的狀態讀取失敗後剛好找到新的巢狀儲存庫，而下一次完整讀取成功前只刷新了其他儲存庫時，新儲存庫的檔案會離開原本的變更清單（只丟分組，檔案內容不受影響） | `src/features/vcs/store.ts` 的 `rootsSettled`（fork 在讀取失敗時沿用上次的狀態） | 讀碼推論，三個條件要接連發生。修法：按儲存庫記錄哪些已讀到，局部刷新只清已讀儲存庫的歸屬。不要只收緊成「完整讀取成功才算」：試過，正常情況也會停住 | PR #1274 |
| — | Windows／Linux：焦點在 Agent 輸入框時，Ctrl+Alt+Shift+V 開啟上游的貼上歷史，不是 ClipCode 還原；其他地方與選單照舊 | 上游 `src/platform/keymaps/intellij-windows.ts:639` | 讀碼；照上游的快捷鍵 | PR #1284 |
| — | 快速修正選單在游標上方、預覽疊在旁邊時，滑鼠移過項目清單會跳動；E2E 3/12 因此紅（`e2e/codeInsight.spec.ts:959`「above the caret, stacked」） | 上游 `e2e/codeInsight.spec.ts:981` | 純上游 `03fd8e29c` 本機重現；上游 PR 候選 | PR #1284 |
| — | 未追蹤檔超過 50,000 個時，Agent 那一輪把大資料夾加進 `.gitignore` 後，Last Turn 的 Rollback 會刪掉使用者原有的未追蹤檔 | 上游 `crates/ide-vcs/src/status.rs` 的 `UNTRACKED_LIMIT` 折疊，與 `crates/ide-agent/src/worktree.rs` 的 `snapshot_repo_rows` | 純上游 `679730a3e` 上用測試重現；上游 PR 候選 | PR #1334 |
| — | ClipCode：提交訊息結尾沒有換行時（`git commit --cleanup=verbatim`、`git commit-tree`），複製分支再還原會多一個換行；檔案、作者、日期不變 | `crates/ide-clip/src/branch_mail.rs` 的 `normal()`（`git am` 一定補行尾） | 實測；文字裡沒有地方記「結尾沒有換行」，要保留得改 IntelliJ、VS Code、Orca 共用的格式 | fork 已知限制（2026-12-27 驗收） |
| — | ClipCode：`git clone --depth=1` 的分支頂端剛好是合併提交時，複製完整歷史不會提示合併會變成直線（還原結果不受影響） | `crates/ide-clip/src/branch_series.rs` 的 `copy()`：Git 不列出淺層邊界提交的父提交 | 讀碼與 `git log` 輸出（Codex）；修法：對邊界提交另讀原始標頭 | fork 已知限制（2026-12-27） |
| — | Agent 開始前就有的未追蹤檔，被 Agent 改過並加進 `.gitignore`，下一輪期間使用者存檔或用 ClipCode 還原後，「全部回滾」會換回 Agent 開始前的內容。Agent 沒把它加進 `.gitignore` 時不會發生 | 上游 `crates/ide-agent/src/lib.rs:8448`（只對這一輪 Git 看得到的變更記 `ide_saves`）與 `crates/ide-agent/src/worktree.rs:1296` `lost_changes`（upstream PR 14309） | 純上游 v0.1.64 用測試重現；上游 PR 候選。修法方向（未測）：`attribute_recorded_turn_changes` 收 `ide_saves` 時也收這個任務 `before` 裡的路徑 | PR #1366 |

<!-- prettier-ignore-end -->
