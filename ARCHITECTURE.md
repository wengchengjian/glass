# 架构

Glass 是一个单写多读的采集控制面加执行面集群。控制面只负责调度和持久化，执行面
负责网络请求。公开仓库保留完整集群机制，业务侧只提供演示实现。

```
                 browser / operator
                        │ HTTPS (tunnel / reverse proxy)
                        ▼
┌──────────────────────────────────────────────┐
│ glass-master                                 │
│  human plane   :8081  REST / SSE / static    │
│  machine plane :8082  /ws/host, /api/proxy/* │
│                                              │
│  auth / signing       scheduler / queue      │
│  catalog.db           runtime.db             │
│  proxy broker         release store          │
└──────────────────────────────────────────────┘
                        ▲ WebSocket
                        │ register, heartbeat, claim, result
                        ▼
┌──────────────────────────────────────────────┐
│ glass-host                                   │
│  worker 0..N                                 │
│  LiveCrawlExecutor ── Marketplace trait      │
│      DemoMarketplace (fixtures, offline)     │
│  ProxyManager ── leased egress               │
└──────────────────────────────────────────────┘
```

## 进程

### glass-master

- 人类平面（`master.bind_addr`，默认 `127.0.0.1:8081`）提供 REST、SSE 和前端静态
  文件。对外部署时放在隧道或反向代理之后。
- 机器平面（`master.machine_bind_addr`，默认 `127.0.0.1:8082`）提供 host
  WebSocket、代理租约/上报、发布文件下载和 Prometheus 指标。只应监听 loopback
  或私有网络。
- 启动时加载 YAML → 运行迁移 → 打开 `catalog.db` / `runtime.db` → 启动调度器、
  WebSocket、备份和更新检查。
- 人类平面中间件移除 `Authorization` 与 `X-Cluster-Token`，机器凭据不能认证浏览器
  会话。

### glass-host

- 通过 `host.master_url` 连接机器平面，发送 `Register` 与周期心跳。
- 每个逻辑 worker 维护并发槽位，领取任务后交给 `LiveCrawlExecutor`。
- `LiveCrawlExecutor` 通过 `Marketplace` 注册表按 `Source` 选择实现。公开版只有
  `DemoMarketplace`，它读取 `crates/glass-host/fixtures/` 下的合成 JSON，不联网。
- 任务结果、列表记录、详情 payload 和代理反馈通过 WS 回传 master。

## 协议

`glass-proto` 定义 host 与 master 之间的帧：

- **注册/心跳**：host 身份、CPU/内存/电池、worker 槽位、版本。
- **任务**：`list`、`detail_batch`、`check_active`、`sweep`、`backfill` 等类型；
  每类任务带 source、target key、payload JSON、优先级、最大尝试次数。
- **租约**：master 下发任务时写入 `lease_owner` / `lease_expires_at`；worker 完成
  时必须匹配 owner。过期租约由调度器回收，完成/失败/重排都走受控状态机。
- **结果**：列表记录批量入库；详情批次写入 `listing_details` 和压缩后的
  `listing_raw`；代理反馈更新出口统计。
- 大帧可以 zstd 压缩。协议结构使用 ts-rs 导出前端类型。

## 调度

调度器在 master 进程内按固定节拍运行，主要 lane：

1. **list**：按 crawl target 生成列表页任务，去重键防止重复排队。
2. **detail**：对缺少详情或详情过期的活跃 listing 生成详情批次。
3. **check_active**：按活跃度和最后检查时间巡检售出状态。
4. **sweep**：大池按批次全量复检。
5. **backfill**：按页推进历史回填，记录 generation 和已见 product id。

所有任务写入 `runtime.db`，按优先级、`not_before`、source 过滤后领取。调度器读取
`catalog.db` 的统计快照，避免每个请求都做全表聚合。

## 存储

`glass-db-migration` 管理两套 schema：

- `catalog.db`：`listings`、`listing_details`、`listing_raw`、`price_snapshots`、
  用户/会话/设备/邀请、凭据、crawl targets/sources、采集源健康。
- `runtime.db`：任务队列、租约、host、代理提取事件、crawl events、audit log、
  会话与设备凭据。

默认 SQLite；SeaORM 支持 PostgreSQL。迁移在启动时自动执行，旧库按迁移链原地升级。

## 代理预算与自适应

- master 是代理租约的唯一 broker。host 按批次申请租约，拿到 egress + TTL；同一
  host 的多个来源可以共享同一出口，封禁按 source/egress 记录。
- 每日预算是上海自然日内的提取上限。claim 时检查一次，broker 真正提取时再检查
  一次；缓存复用不计费。
- 自适应控制器按 source 统计封禁率、有效详情和样本数，给出或应用请求间隔。所有
  决策写入 `crawl_events` 和诊断快照，`glass-master diag` 可离线读取。

## 鉴权与签名

- 人类会话：`glass_session` cookie，服务端存哈希；绝对 TTL + 空闲超时。
- TOTP：管理员强制或租户强制由配置控制。
- 设备审批与 scoped re-auth：危险操作（导出、备份、OTA、凭据）需要短期
  `X-Reauth`；下载可换取单次 ticket。
- 机器：按 host token + scope；共享 cluster token 可在迁移期临时接受。
- 请求签名（可选）：method + path + body hash + timestamp + nonce，设备密钥 HMAC。

## 发布与更新

- 发布包由控制面托管，host 下载后校验 SHA-256 和签名再替换自身。
- 支持 Ed25519 与可选 ML-DSA-65；配置了后量子公钥时必须双签通过。
- 更新可金丝雀推送到单个 host，或全量推送。更新状态通过 WS 事件回报。

## 前端

Vue 3 + Pinia + Vite。页面分为运维与演示业务两组：

- **总览**：目录统计、节点集群、最近任务、出口代理、自适应面板。
- **账号 / 收藏**：分页列表、收藏、通用属性筛选。
- **捡漏榜 / 分析**：估值拆解、同号参考、价格趋势、市场大盘。
- **成员**：用户、邀请、host token、审计、备份与发布。
- **设置**：账户安全、主题、查询窗口、每日代理预算、备份、更新。

账号/捡漏/分析页调用 `glass-master` 内置的只读 demo API（`/api/accounts`、
`/api/games/{game}/bargains`、`/api/games/{game}/market` 等），数据全部来自
catalog 中由演示 host 写入的合成 listing，不联网、不含真实站点逻辑。

前端构建输出到仓库根目录 `static/`，master 直接托管；也可用 `embed-static`
feature 编进二进制。

## 安全边界

- 人类平面与机器平面物理分离，凭据不跨面。
- 所有危险操作先鉴权再触达目标；审计日志记录 actor、scope 和结果。
- 公开仓库不包含任何真实站点端点、凭据、反爬资产或业务模型；扩展点见
  [ADR-0005](docs/adr/0005-open-source-shell.md)。
