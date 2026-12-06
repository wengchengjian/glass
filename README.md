# Glass

Glass 是一个分布式采集集群的公开「壳子」：一个 `glass-master` 控制面 + 多个
`glass-host` 执行面，通过 WebSocket 协议分发任务、租约和代理出口，前端是 Vue 3
管理面板。仓库以 AGPL-3.0 发布，**不包含任何真实站点的爬虫、反爬/逆向代码、业务
解析算法、估值模型或真实数据**。

开箱即用的是一个完全离线的演示数据源：`DemoMarketplace` 从合成 fixture 返回列表
和详情，`DefaultDetailParser` 透传解析结果，`DemoValuer` 用公开的等级/稀有度公式
给出示例估值。真实部署在自己的仓库里实现这些扩展点即可。

> 这是**社区版**。需要国内账号平台的生产适配器、真实数据接入和商业估值模型，
> 可以了解 [Pro 版](docs/editions.md)。

## 功能

- **Master / Host 集群**：WS 注册、心跳、任务派发、租约与回收。
- **任务队列**：列表、详情批次、巡检、回填；SQLite 默认，通过 SeaORM 可切 PostgreSQL。
- **代理预算与租约**：全局日预算、双层闸门、按来源/出口归因。
- **自适应调速**：`off` / `observe` / `auto` 三种模式，按封禁率与样本数收缩。
- **鉴权**：Cookie 会话、TOTP、设备审批、scoped re-auth、可选请求签名、按 host token。
- **发布验签**：Ed25519 + 可选 ML-DSA-65 双签名。
- **管理面板**：总览、账号浏览、收藏、捡漏榜、游戏分析、节点、任务、代理预算、
  诊断、成员、备份、更新。账号/捡漏/分析页由内置只读 demo API 提供数据。

## 目录

```
crates/
  glass-proto/          wire 协议、ID、Source/TaskType 枚举
  glass-core/           配置、存储（SeaORM）、认证工具、解析扩展点
  glass-valuer/         估值扩展点
  glass-master/         控制面 HTTP/SSE/WS 服务与 CLI
  glass-host/           执行面守护进程、Marketplace 扩展点、演示数据源
  glass-db-migration/   数据库迁移与实体
frontend/               Vue 3 + Pinia 面板
examples/               演示 master/host 配置
docs/adr/               架构决策记录
```

## 快速开始

前置：Rust 1.97+、Node 20+、pnpm。

```bash
# 1. 构建前端（输出到仓库根目录 static/）
cd frontend && pnpm install && pnpm build && cd ..

# 2. 启动控制面（默认 http://127.0.0.1:8081）
cargo run -p glass-master -- serve --config examples/demo-master.yaml --dev

# 3. 另开终端启动执行面
cargo run -p glass-host -- run --config examples/demo-host.yaml
```

打开 <http://127.0.0.1:8081>，首次进入会引导创建管理员账号。创建完成后，master
会从演示注册表自动种入 `demo-market` / `demo-exchange` 两个采集目标，host 领取
列表和详情任务后读取 `crates/glass-host/fixtures/` 下的合成数据并写库。

演示 fixture 由 `tools/make_demo_fixtures.py` 从一份脱敏目录样本生成：只保留
价格分布与在售/下架比例，所有标识、标题、标签和属性都是合成的。

常用运维命令：

```bash
glass-master stats     --config examples/demo-master.yaml
glass-master diag      --config examples/demo-master.yaml --window 1h
glass-master targets   --config examples/demo-master.yaml list
```

## 在线演示

GitHub Pages 上有一个纯静态演示版本：

<https://wengchengjian.github.io/glass/>

它使用浏览器内的 mock API 和合成数据，账号、收藏、捡漏榜、分析页面都可以点开，
但不会连接真实后端，也没有采集任务、WebSocket 或持久化。构建方式：

```bash
cd frontend && pnpm build:pages
```

部署工作流见 `.github/workflows/pages.yml`。

## 示例页面

以下截图来自上面的静态演示，数据均为合成数据。

| 总览 | 捡漏榜 |
|---|---|
| ![总览](docs/screenshots/overview.jpg) | ![捡漏榜](docs/screenshots/bargains.jpg) |
| **账号探索** | **估值拆解** |
| ![账号探索](docs/screenshots/accounts.jpg) | ![估值拆解](docs/screenshots/valuation.jpg) |
| **价格趋势** | **市场解剖** |
| ![价格趋势](docs/screenshots/price-trend.jpg) | ![市场解剖](docs/screenshots/game-market.jpg) |

## 扩展点

| Trait / 注册表 | 位置 | 说明 |
|---|---|---|
| `Marketplace` | `glass-host/src/crawler/marketplace.rs` | 列表/详情抓取与 egress 识别 |
| `DetailParser` | `glass-core/src/parser/mod.rs` | 原始 payload → 结构化字段 |
| `GameValuer` | `glass-valuer/src/lib.rs` | 结构化字段 → 估值 |
| `GameDef` / `Source` | `glass-core/src/games.rs`、`glass-proto/src/ids.rs` | 游戏与数据源注册 |

新增一个真实数据源时，实现 `Marketplace` 并在 `LiveCrawlExecutor::with_marketplaces`
注册；新增解析器时实现 `DetailParser` 并在 host/master 的解析入口替换默认实现。
请自行确认目标站点的服务条款与当地法律。

## 社区版与 Pro 版

本仓库是**社区版**：完整集群、扩展点和合成数据，可自托管、修改和二次开发。

需要生产级能力的团队可以了解 **Pro 版**：面向已取得平台授权的团队与数据合作方，
提供国内账号交易平台的生产适配器、真实目录数据接入、商业估值模型与部署支持。
Pro 版代码、适配器与数据不包含在本仓库。任何真实平台接入都应先取得平台授权，
并遵守其服务条款与当地法律。

详见 [docs/editions.md](docs/editions.md)。

## 文档

- [ARCHITECTURE.md](ARCHITECTURE.md) — 进程、协议、调度与存储
- [CONTEXT.md](CONTEXT.md) — 术语表
- [docs/adr/](docs/adr/) — 架构决策记录
- [docs/agents/crawl-diagnostics.md](docs/agents/crawl-diagnostics.md) — 预算/队列诊断

## 许可证

AGPL-3.0-only，见 [LICENSE](LICENSE)。

本项目与任何第三方交易平台无关联，不提供真实站点凭据、接口或数据。
