# Fork CI 偶發紅燈總表

上游測試、重跑會過、fork 沒改動的，每列一個測試；Fork CI 還在排除的上游測試也記在這裡（「排除中」的列）。再出現就更新次數；第三次或擋到合併時開 issue 查原因，根源在上游的交給 Openidea管理員 bot 排上游 PR。原 issue 都已關閉（這張表 12-22 以前是 #918，當時的留言也在那裡）。

<!-- 下面的標記讓 oxfmt 不替表格補空白對齊，新列也不用對齊 -->

<!-- prettier-ignore-start -->

| 原 issue | 測試 | 平台 | 最近狀況 | 下一步 |
| --- | --- | --- | --- | --- |
| #560 | `ide-build jbuild` Gradle 測試（檔案鎖競爭） | ubuntu、Windows | 12-09 前 Windows 2 次（runs 48140353938、48010450016） | 上游未修 |
| #779 | `ide-run xcode::tests::a_debug_launch_waits_for_the_debugger_and_prints_the_apps_pid` | macOS | 12-05 紅 3 次（#808、#822）；12-21 develop run 50709625875 第一次卡滿 600 秒逾時，重試才過 | 原因：bash 3.2（macOS 的 `/bin/sh`）的訊號競態。Stop 的訊號落在印出 pid 與 `wait $launch` 之間時，`wait` 醒不來。12-26 用真的 `launch_script` 加假指令重現（只送 shell 5000 次卡 6 次；照產品送整個 process group 5000 次卡 5 次）。產品也會：第一次 Stop 沒反應，要再按一次才強制結束。根因在上游，交 Openidea管理員排上游 PR |
| #829 | `ide-host` `tests/integration/agent_automations.rs` 的 `wait_until`（400 × 20 ms）與 cron 減 60 秒（:616） | 三平台 | 12-09 盤點後沒再記到 | 上游 PR 候選 |
| — | `ide-search line::tests::a_long_line_with_many_windows_is_cut_in_linear_time`（2 秒處理 4 MB 的時間門檻） | macOS | run 48146812462 紅 1 次 | 再出現就開 issue |
| — | 其他重試才過一次：`ide-terminal windows_busy::idle_git_bash_is_not_busy`、`ide-profiler a_coroutines_time_includes_its_awaits`（2 次）、E2E `commentFolding:21`、`dotnetSolutionEdit:105`、`switcherLayout:3` | 各平台 | 12-08～09 | 觀察 |
| #876 | `ide-search::bounded_memory searching_a_big_file_holds_a_bounded_part_of_it`（a skipped file held 1025–1032 KiB，上限 1 MiB） | 自架 macOS 27（openidea-mbp） | **排除中**（只在 self-hosted）。12-22 拿掉排除重測仍連紅兩次（run 50919482382） | 上游 PR 12084 的修正 12-23 已隨 rebase 進來；在 openidea-mbp 跑過再拿掉排除 |
| #1186 | `ide-host::integration remote_daemon::a_phone_pairs_with_the_remote_host_without_a_desktop_grant` | 自架 macOS 27（openidea-mbp） | **排除中**（只在 self-hosted）。原本 4 次裡 2 次連紅；12-22 拿掉排除跑 1 次過，之後 MacBook Pro 離線沒再跑 | MacBook Pro 在家時連三次不加排除都過就拿掉排除 |
| — | `e2e/markdownLargePreview.spec.ts:287`（large previews preserve table navigation…） | Linux E2E 容器 | 12-22 develop run 50942084125 的 E2E 7/12 job 內連紅兩次（第 1 次） | 再出現時查原因 |
| — | `src/editor/core/extendSelection.test.ts`「selects a block's content as whole lines, not from the brace's line end」 | Frontend tests（Linux） | 12-22 develop run 50960569597 的 3/3 紅一次，重跑通過；同一份程式在 PR #1238 是綠的 | 再出現時查原因 |
| — | `ide-run xcode::tests::the_log_stream_ends_with_a_failed_or_stopped_build` | hosted macOS | 至少 5 次重試才過：runs 49474548939（12-15）、50190309896（12-18）、50929513226（12-21）、50942084125（12-22）、51229399840（12-23）；讀過 log 的都是第一次卡滿 600 秒 | 原因：bash 3.2 在前景子程序（`touch`、`sleep`）正常結束的瞬間收到 SIGINT 會吞掉訊號，12-26 用真的 `launch_script` 加測試的假指令重現（1500 次卡 11 次）。只改迴圈不夠：改 `exec sleep` 仍卡 10～11 次，`touch` 後才設 INT trap 仍卡 14 次，第一行就設 trap 降到 2 次。修法未定，送 PR 前用真的 `launch_script` 驗到 0。根因在上游，交 Openidea管理員排上游 PR |
| — | `ide-host::integration groovy_excluded_classpath` 的 `a_project_in_a_folder_the_window_skips_keeps_its_own_classpath`、`a_folder_excluded_in_an_attached_project_leaves_its_classpath` | Windows | 12-19～26 多次重試才過；同檔的 `a_pattern_from_the_window_root…`、`a_folder_excluded_from_the_window…` 也是 | 和下面 `a_nested_project…` 同一個失敗點，#1295 |
| — | `ide-profiler::dotnet_trace a_stopped_run_keeps_its_samples` | Windows | 12-17～26 至少 39 個 job；3 個 job 內連紅兩次 | 原因（42 次失敗的 log 都符合，還沒注入延遲證明）：固定 4 秒就停，runner 慢時 dotnet 還在啟動。修法與數據在 #1295；只在 Windows 紅，Openidea管理員不接 |
| — | `ide-host::integration groovy_excluded_classpath` 的 `a_nested_project_in_an_excluded_folder…` | Windows | 12-18～25 共 54 個 job，看到的都是重試才過 | 等伺服器就緒逾時（Windows 上約 8 秒），第一次為什麼慢還沒查，#1295；只在 Windows 紅，Openidea管理員不接 |

<!-- prettier-ignore-end -->
