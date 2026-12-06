# 爬虫预算与诊断

排查“代理 IP 消耗异常、任务不推进、某数据源变慢或封禁升高”时的只读入口。数据来自 `catalog.db` 与 `runtime.db`，不依赖 master 进程。

## 一条命令

```bash
glass-master diag --config config.yaml --window 1h
glass-master diag --config config.yaml --window 24h --json
```

- 默认窗口 `1h`；可选 `6h` / `24h` 或分钟数（5–1440）。
- `--json` 输出完整结构，适合 Agent 解析；默认输出人类摘要。
- 只读：不会改预算、不会暂停任务。

HTTP 等价入口（dashboard 使用）：`GET /api/diagnostics/crawl?window=1h`。

## 先看什么

1. **budget**：`used/limit`、`remaining_today`、`paced_out`、`exhausted`、`refill_per_hour`、`projected_exhaustion_at`。
   - `paced_out=true`：预算没花完，只是在等令牌（正常节流）。
   - `exhausted=true`：今日额度已用完，需要代理的任务会停到次日 00:00（Asia/Shanghai）。
2. **flags**：每条带 `code`、`severity`、`scope`、`evidence`。先处理 `error`，再看 `warn`。
3. **usage**：窗口内按 source / lane / task_type 的真实提取、复用、失败数。回答“IP 花在谁身上”。
4. **queues**：按 lane 的 pending/leased；`deferred_pending` 高说明重试在放大。
5. **sources / leases**：数据源健康与冷却、活跃租约的剩余 TTL。
6. **adaptive**：每个数据源的模式、ceiling、封禁率/目标、有效页/租约与 A/B 两组数字。先用它回答“数据源被限速了没有、自适应是否更划算”。

## 标记含义

| code | 含义 | 下一步 |
|---|---|---|
| `budget_exhausted` | 今日额度用完 | 改预算或等次日；确认是否被某个 lane 提前吃完 |
| `budget_paced_out` | 等待下一个令牌 | 正常；看 `refill_per_hour` 与 pending 是否可接受 |
| `budget_projected_exhaustion` | 按最近 1h 速率会在今天用完 | 调低 `rate_ms`、调低预算或调整任务量 |
| `deferred_rate_high` | 窗口内 deferred 新任务占比 > 20% | 查 `lease_ttl_short`、`batch_starved`，通常是一批只抓 1 条 |
| `lease_ttl_short` | 超过 5% 的 broker grant TTL < 15s | 批次大于租约剩余寿命；检查 host 的 `lease_need_secs` 与 provider TTL |
| `batch_starved` | 详情/检查事件中超过 25% 只返回 ≤1 条 | 同 `deferred_rate_high`，看是否整批被 defer |
| `source_cooldown` | 数据源在冷却 | 等冷却或查封禁原因/凭据；`scope=source:<slug>` |
| `adaptive_block_rate_high` | 数据源封禁率 > 2× 目标（样本 ≥50） | 调大 ceiling 或切回 `observe`；确认不是单个坏 IP |
| `adaptive_ab_regression` | adaptive 组有效页/租约比 fixed 差 20%+ | 自适应在亏本；切回 `observe` 并检查该数据源 ceiling |
| `extraction_fail_rate` | 提取失败率 > 20% | 供应商余量/链接过期/408；看 `sources` 与供应商后台 |

## 口径（必须记住）

- 预算只计 **broker 成功提取**（`origin=broker AND kind=extract`）。
- 缓存复用租约、失败提取不计。
- 事件保留 7 天；1 分钟聚合保留 30 天。
- 归因到**首个使用该租约的任务**；后续复用记在 `reuse`，不重复计费。
- `extractions_delta` 是 host 的 fetch 计数（含 grant），**不是**预算口径。

## 自适应调速怎么读

- `mode`：`off` 固定基准；`observe` 持有当前 ceiling、只记录建议；`auto` 应用并调整 ceiling。默认 `observe`。
- `ceiling_interval_ms`：当前数据源最小请求间隔；`base_interval_ms` 是数据源调速的 `rate_ms`。间隔越小越快；`auto` 可在 `base/6` 到 30s 之间调整。
- `block_rate` / `target`：窗口封禁率与目标（默认 1%）。封禁率 > 2× 目标且样本 ≥50 会触发自动回退到 `observe`；向上探测只需要 20 个安静样本，因此低流量数据源也能开始学习。
- `pages_per_lease`：有效页 / 不同租约数，是控制器真正优化的指标。
- `business_valid_pages`：窗口内进入估价且仍在售的业务有效页。三层口径：`requests`（原始抓取尝试）→ `valid_pages`（ingest 接受 + inactive 更新）→ `business_valid_pages`（业务有效）。
- `arms`：租约级 A/B。adaptive 组带 ceiling，fixed 组不调速；每组显示有效页/租约、IP/千页与样本量。首次还没有 arm 样本时，控制器用数据源窗口给出初始 ceiling 建议；有样本后只允许 adaptive 组驱动向上探测。任一组样本 < 50 时不要下结论。
- 操作入口：dashboard「数据源 → 自适应」；API `GET /api/adaptive`、`PUT /api/adaptive/{source}`（`{mode, target_block_rate, ceiling_interval_ms}`，ceiling 传 0 回到基准）、`PUT /api/adaptive`（`{"enabled": bool}`，进程级 kill switch）。
- 上游限流可能按单 IP 计数：host 对每个 egress 的请求数设上限，达到后 defer 剩余项并换租约；封禁只隔离 egress，不写 source 级冷却。因此 `block_rate` 高时先看是否个别 IP 受影响。

## 常见排查路径

- **1h 取 IP 很高**：看 `usage.by_lane` 与 `by_task_type` 谁最大；再看 `deferred_pending` 和 `lease_ttl_short`。如果 deferred 高且租约 TTL 短，优先查租约寿命而不是调低巡检频率。
- **任务不推进**：看 `queues.by_lane.pending` 是否集中在 `small-sweep`；`budget.paced_out/exhausted` 是否拦截了 `require_proxy=1` 的任务；`sources.health` 是否 `broken`。
- **某数据源变慢**：看 `sources.rate_ms` 是否被调大、`source_cooldown`、以及该 source 的 `usage` 与 pending；再看 `adaptive.ceiling_interval_ms` 是否被自动调大。若出现 `adaptive_ab_regression`，说明该数据源自适应在亏本，切回 `observe`。
