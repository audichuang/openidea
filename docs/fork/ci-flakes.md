# Fork CI 偶發紅燈總表

上游測試、重跑會過、fork 沒改動的，每列一個測試；Fork CI 還在排除的上游測試也記在這裡（「排除中」的列）。再出現就更新次數；第三次或擋到合併時開 issue 查原因，根源在上游的交給 Openidea管理員 bot 排上游 PR。原 issue 都已關閉（這張表 12-22 以前是 #918，當時的留言也在那裡）。

<!-- 下面的標記讓 oxfmt 不替表格補空白對齊，新列也不用對齊 -->

<!-- prettier-ignore-start -->

| 原 issue | 測試 | 平台 | 最近狀況 | 下一步 |
| --- | --- | --- | --- | --- |
| #560 | `ide-build jbuild` Gradle 測試（檔案鎖競爭） | ubuntu、Windows | 12-09 前 Windows 2 次（runs 48140353938、48010450016） | 上游未修 |
| #779 | `ide-run xcode::tests::a_debug_launch_waits_for_the_debugger_and_prints_the_apps_pid` | macOS | 12-05 紅 3 次（#808、#822）；12-21 develop run 50709625875 第一次卡滿 600 秒逾時，重試才過 | 上游 PR l0ng-ai/openidea#14104 修（模擬器與實機腳本在 macOS 改用 dash，測試假指令也是）；同情境 main 5000 次卡 7 次，修正版 0。合併並 rebase 後再出現才重查 |
| #829 | `ide-host` `tests/integration/agent_automations.rs` 的 `wait_until`（400 × 20 ms）與 cron 減 60 秒（:616） | 三平台 | 12-09 盤點後沒再記到 | 上游 PR 候選 |
| — | `ide-search line::tests::a_long_line_with_many_windows_is_cut_in_linear_time`（2 秒處理 4 MB 的時間門檻） | macOS | run 48146812462 紅 1 次 | 再出現就開 issue |
| — | 其他重試才過一次：`ide-terminal windows_busy::idle_git_bash_is_not_busy`、`ide-profiler a_coroutines_time_includes_its_awaits`（2 次）、E2E `commentFolding:21`、`dotnetSolutionEdit:105`、`switcherLayout:3` | 各平台 | 12-08～09 | 觀察 |
| #876 | `ide-search::bounded_memory searching_a_big_file_holds_a_bounded_part_of_it`（a skipped file held 1025–1032 KiB，上限 1 MiB） | 自架 macOS 27（openidea-mbp） | **排除中**（只在 self-hosted）。12-22 拿掉排除重測仍連紅兩次（run 50919482382） | 上游 PR 12084 的修正 12-23 已隨 rebase 進來；在 openidea-mbp 跑過再拿掉排除 |
| #1186 | `ide-host::integration remote_daemon::a_phone_pairs_with_the_remote_host_without_a_desktop_grant` | 自架 macOS 27（openidea-mbp） | **排除中**（只在 self-hosted）。原本 4 次裡 2 次連紅；12-22 拿掉排除跑 1 次過，之後 MacBook Pro 離線沒再跑 | MacBook Pro 在家時連三次不加排除都過就拿掉排除 |
| — | `e2e/markdownLargePreview.spec.ts:287`（large previews preserve table navigation…） | Linux E2E 容器 | 12-22 develop run 50942084125 的 E2E 7/12 job 內連紅兩次；上游 12-27～28 的 E2E 3/4 紅 11 個 job，都只掛這個測試（main 有 run 52190259290） | 原因：要完整重建預覽四次，慢的 runner 超過 90 秒時限，沒有卡住。上游 PR l0ng-ai/openidea#14477 已合併（時限改 180 秒）；rebase 帶進來後再出現才重查 |
| — | `src/editor/core/extendSelection.test.ts`「selects a block's content as whole lines, not from the brace's line end」 | Frontend tests（Linux） | 12-22 develop run 50960569597 的 3/3 紅一次，重跑通過；同一份程式在 PR #1238 是綠的 | 再出現時查原因 |
| — | `ide-run xcode::tests::the_log_stream_ends_with_a_failed_or_stopped_build` | hosted macOS | 至少 5 次重試才過：runs 49474548939（12-15）、50190309896（12-18）、50929513226（12-21）、50942084125（12-22）、51229399840（12-23）；讀過 log 的都是第一次卡滿 600 秒 | 上游 PR l0ng-ai/openidea#14104 修，做法同上面 #779；同情境 main 1500 次卡 26 次，修正版 0。合併並 rebase 後再出現才重查 |
| — | `ide-host::integration groovy_excluded_classpath` 的 `a_project_in_a_folder_the_window_skips_keeps_its_own_classpath`、`a_folder_excluded_in_an_attached_project_leaves_its_classpath` | Windows | 12-19～26 多次重試才過；同檔的 `a_pattern_from_the_window_root…`、`a_folder_excluded_from_the_window…` 也是 | 和下面 `a_nested_project…` 同一個失敗點，#1295 |
| — | `ide-profiler::dotnet_trace a_stopped_run_keeps_its_samples` | Windows | 12-17～26 至少 39 個 job；3 個 job 內連紅兩次 | 原因（42 次失敗的 log 都符合，還沒注入延遲證明）：固定 4 秒就停，runner 慢時 dotnet 還在啟動。修法與數據在 #1295；只在 Windows 紅，Openidea管理員不接 |
| — | `ide-host::integration groovy_excluded_classpath` 的 `a_nested_project_in_an_excluded_folder…` | Windows | 12-18～25 共 54 個 job，看到的都是重試才過 | 等伺服器就緒逾時（Windows 上約 8 秒），第一次為什麼慢還沒查，#1295；只在 Windows 紅，Openidea管理員不接 |
| — | `ide-agent tests::stop_ends_the_opencode_children_with_their_session`（`while it asks`：得到 `(Ready, false)`，預期 `(Ready, true)`） | Windows | 12-27 PR #1312 run 52033881006 的 1/3 job 內連紅兩次（第 1 次）；該 PR 沒動 `ide-agent`，同日另外 5 次 run 的同一個 job 都過 | 再出現時查原因 |
| — | E2E 每輪紅不同的測試，都停在 `e2e/fixtures.ts` 的啟動等待（10 秒內沒有 `Project` 樹，或 `#splash` 沒消失） | Linux E2E 容器 | 12-25～27 每輪都有，#1273 | 主要原因：上游設定 `trace: retain-on-failure` 替每個測試錄 trace，而每個測試要向 dev server 載入約 2400 個模組（90 MB），4 核 CPU 用到 91%，慢的 runner 啟動就超過 10 秒。`fork-ci.yml` 改用 `--trace=on-first-retry`；同一台 runner 輪流量，測試時間中位數少 35～40%（run 52038037304）；改後同一個 commit 跑兩輪（runs 52042543514、52042546705）這種失敗 0 次，最慢的 shard 從 23～24 分降到 13～16 分。再出現先看 job 用的 CPU 與模組數，不放寬逾時 |
| — | E2E `agentScroll:573`（點擊時歷史還在載入，之後 10 秒停在 36～48 列，應為 180） | Linux E2E 容器 | 12-27 起不錄 trace 後兩輪都是第一次失敗、重試才過；之前 14 個 shard 全過 | 先查是不是產品問題：點擊落在載入途中後，後面的批次沒再載入。重試有錄 trace 比較慢，會蓋掉它 |
| — | E2E `gitLogToolbarMenus:78`（`openLogPathEditor` 等不到 More Filters） | Linux E2E 容器 | 同上，兩輪都是重試才過 | 看來是測試的競態：版面還沒排好就用 `isVisible()` 決定要按哪個按鈕。上游 PR 候選 |
| — | E2E `paneHighlightDrag:75`（WebKit，搜尋命中數 42 或 20 變 16） | Linux E2E 容器 | 12-21 run 50923299999 紅過；12-27 run 52042543514、12-28 run 52138166934 各連紅兩次；**已修** | 測試的競態，產品沒弄丟結果：輸入框已是 `order` 時，標示還停在 `o`（42 處）或 `or`（20 處）的結果，測試把它記成基準；`order` 本來就是 16 處。改成等標示的文字都是 `order` 再記。上游 PR 候選 |
| — | E2E `agentInlineReview:390` 的 Keep 與 Undo（WebKit，應為 124，得到 704） | Linux E2E 容器 | 12-28 run 52138166934 的 1/12 兩個都是第一次失敗、重試才過 | 再出現時查原因 |
| — | `src/editor/core/cm/linkedTags.test.ts`「renames and restores root tags past the initial parse frontier…」（Razor rename） | Frontend tests（Linux） | 12-27 develop run 52129036394 紅 1 次；PR #1341、#1344 的同一片都過 | 再出現時查原因 |
| — | 不錄 trace 後重試才過一次的 E2E：`agentAutomations:1880`、`diff:312`、`feignNavigation:230`、`findInFilesArrows:9`（12-25 也有一次）、`lookupTab:11`、`makefile:7`、`mergeEditor:340`、`mobileAgentTasks:304`、`mobileGestures:162`、`vimLookupKeys:13`、`workflowNeeds:6` | Linux E2E 容器 | 12-27 runs 52042543514、52042546705 | 測試跑得比較快才露出來，觀察 |
| — | `ide-index worker::metric_tests::readers_interleave_during_batch_publish_and_subtree_removal`（讀取者應插在批次中間，得到 `file_count=0/2048`） | Windows | 12-27 PR #1316 run 52041606924 的 2/3 job 內連紅兩次（第 1 次）；該 PR 沒動 `ide-index`，上一輪 run 52036711647 同一個 job 是綠的 | 讀碼推論、未重現：測試固定睡 5 毫秒等讀取者排隊，runner 忙時會錯過。再出現時查原因 |
| — | `e2e/buttonHoverWithoutColorMix.spec.ts:4`（測試本身通過，結束後 `route.fetch: Test ended` 讓整個 job 失敗） | Linux E2E 容器 | 12-27 PR #1316 run 52041606924 的 E2E 3/12（第 1 次） | 結束時還有攔截中的 CSS 請求；再出現時在測試結尾加 `page.unrouteAll({ behavior: "ignoreErrors" })` |
| — | `src/features/project-tree/ProjectView.test.tsx`「focuses Cancel on macOS before deleting README.md / src from the keyboard」、「focuses Delete … outside macOS」 | Frontend tests（Linux），本機高負載也紅過 | 12-28 PR #1345 的 3/3（job 161232498268）紅前兩個；**已修** | 測試的問題：刪檔時才第一次載入 `@/editor/refactor` 做用途搜尋，沒有轉譯快取又慢的機器要超過 1 秒，`waitFor` 先到期；沒收掉的「Looking for usages…」視窗再弄紅後面的測試。改成測試前先載入。上游 PR 候選 |
| — | `ide-agent tests::turn_checkpoint_runs_concurrently_with_session_startup_but_completes_before_prompt`、`tests::review::option_off_a_background_command_is_not_recorded`（卡滿 600 秒逾時） | ubuntu 建置機；Fork CI 還沒記到 | 12-28 高負載重跑：前者（24 個並行、40 秒算卡住）在 PR #1345 的 2000 次裡卡 358 次，在 develop 6210ecacb4 的最多 2000 次裡至少卡 384 次（最後提早停掉，總次數沒記到）。後者在 `ide-agent` 整套重跑時各卡 1 次（PR 第 2 輪、develop 第 3 輪），單獨跑沒有得到次數 | 前者的原因（兩邊堆疊相同）：測試本體已跑完，但假 Agent 還有一條 blocking 執行緒在等權限回答（`tests.rs:1043`），runtime 收尾一直等它；測試用不會等的 `ShutDown`，改成結尾 `shut_down(&mgr, &agent).await` 應該能修（還沒試）。後者沒有堆疊，原因未查。上游 PR 候選 |
| — | `ide-agent native::claude::tests::a_compaction_without_its_token_count_reads_the_context_usage`（`native/claude/tests.rs:675` 對 `None` 做 `unwrap`） | ubuntu 建置機；上游 ubuntu 也紅過，Fork CI 還沒記到 | 12-28 高負載下 PR #1345 整套重跑紅 1 次；develop 6210ecacb4 單獨跑 1500 次（48 個並行）紅 7 次；上游紅 3 個 job（main 有 run 52200346046） | 原因：用量與壓縮列更新是先後兩則通知，測試看到第一則就去讀第二則；在兩則之間加延遲就每次重現。上游 PR l0ng-ai/openidea#14482 修；合併並 rebase 後再出現才重查 |
| — | E2E `remoteHostUpload:186`（連開三個 SSH 工作階段，應為 3，得到 2） | Linux E2E 容器 | 12-27 不錄 trace 後重試才過一次；上游 12-27～28 的 E2E 4/4 有 4 個 job 連紅兩次 | 原因：終端機模組第一次載入時測試就點下一個，分頁一起開，隱藏的分頁不會連線；延遲該模組可重現。上游 PR l0ng-ai/openidea#14479 已合併；rebase 帶進來後再出現才重查。另一種第三次點選單逾時沒有重現 |
| — | E2E `submitReviewLayout:46`、`:85`（Submit Review 視窗不見） | 上游 Linux E2E；Fork CI 還沒記到 | 上游 12-27～28 `:85` 有 4 個 job 連紅兩次（main 有 run 52190259290），`:46` 重試才過 | 原因：GitHub 模組在測試裝好桌面替身後才載入，去查沒有替身的 `gh` 而斷線；延遲該模組可重現。上游 PR l0ng-ai/openidea#14480 修；合併並 rebase 後再出現才重查 |
| — | `src/editor/core/cm/pythonEnter.test.ts`「parenthesizes an async loop」 | 本機整套 frontend 測試；Fork CI 還沒記到 | 12-28 PR #1353 的整套重跑紅 1 次，單獨跑 3 次都過 | 原因未查。再出現時查 |
| — | `emptyTag.test.ts`「collapses a Svelte component」、`tagAttributes.test.ts`「splits and joins in …」（讀 `run` 時 intention 是 `undefined`） | 本機高負載；上游 main run 52221023946 紅過同類 | 基底 b07d9eeb45 高負載跑 30 次紅 6 次 | 機器忙時才出現，原因未查。再出現時查 |
| — | `ide-host ops::library_files::tests::finds_files_of_library_folders`（`library_files.rs:257`，找新裝的套件得到 0 筆） | Windows（上游） | 上游 PR 14478 job 161645389856 紅 1 次；同基底的 main、14469、14470 都過 | 推測是資料夾修改時間落在同一刻度而沒重掃，未證實；只在 Windows 出現，不派工 |

<!-- prettier-ignore-end -->
