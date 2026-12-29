# 收尾與 Bark 通知

SKILL.md 第 7 步要做時讀這份。「第 N 步」都指 SKILL.md 的步驟；交人與保留鎖的規則在 SKILL.md 第 7 步。

**先收 issue**：對照 fork 的 open issue（含前輪等上游修正的票）、自審紀錄與實際 `fork/develop`（隔離測試查原平台結果）。

- 整張已解決才留一句中文證據（commit、PR 或 run ID）關票；第 3d 步移除的防護等發版成功才關追蹤票。部分解決的寫明剩餘項目。
- 發版收鎖後，本輪負責人從最新 `fork/develop` 開一般 PR 移除第 3 步列出的 CI 排除，原平台通過、合併後才算解決。
- 疑似安全問題只記私下報告（第 3b 步第 5 點），細節只附它的路徑與項數；有上游的安全問題時，Bark 第 2 行寫「安全類 N 項，要不要送上游 advisory 等你決定」，不寫內容。

**送 Bark 前核對**：已解決的 fork issue 已關、遇到技能缺口已開票、notes.md 首行符合基底（main 用第 0 步、Release 用第 6 步）、提早交回的檔案已複製。

**Actions 快取預算**也在這時查：job 照樣是綠的，不查不會發現。只有 develop 的 run 會存快取，所以讀 develop 最近一次已完成的 Fork CI 與 Fork Release 各 job 的 annotation。印出 `reached your configured budget`（actions/cache 的原文；target-cache 自己的 `target cache not saved` 也可能是別的原因）就在 Bark 第 2 行寫「Actions 快取預算用完，快取存不進去，請調高預算」，細節附 run id：

```sh
for wf in fork-ci.yml fork-release.yml; do
  id=$(gh run list -R audichuang/openidea --workflow "$wf" --branch develop --status completed --limit 1 --json databaseId --jq '.[0].databaseId')
  gh api "repos/audichuang/openidea/actions/runs/$id/jobs?per_page=100" --jq '.jobs[].id' |
    while read -r j; do gh api --paginate "repos/audichuang/openidea/check-runs/$j/annotations" --jq '.[].message'; done | grep -m1 'reached your configured budget' && echo "run $id"
done
```

組內容與送出在同一個 Bash 指令裡：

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

閘門與 CI 的狀態照實寫：有「上游也紅」或排除不擋的項目時，不寫「都綠」「全過」，寫「N 個和上游一樣紅」。

細節寫在 PR 留言與對話裡，SKILL.md 各步說「列進通知」「寫進通知」的也寫在這裡，只有要使用者動手的才進 Bark：

- 整輪耗時、等最久的三步與各等多久。
- 衝突、閘門與 CI、重跑過或上游也紅的 job、develop 有沒有移動。
- 這次列進已知問題總表的每個上游問題與影響。
- 對 develop 開著的 PR、沒刪的 worktree。
- 第 3d 步盤點檔的路徑與候選數量、第 3c 步證據的路徑。

最後在對話裡印出 Bark 的內容，再列這些細節。
