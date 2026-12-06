# Glass 采集集群

分布式采集与目录管理的术语表。只记录领域词汇，不记录实现细节。

## Language

**调度节点 (master)**:
生成任务、维护队列与租约、唯一写入目录库的进程，不执行抓取。
_Avoid_: 主爬虫、服务端

**执行节点 (host)**:
连接调度节点、领取任务并执行抓取的进程；一台机器一个 host，内部可跑多个逻辑 worker。

**Worker**:
执行节点内的逻辑并发单元，是租约和任务结果的归属者。

**Source**:
数据源标识。公开版为 `demo-market` / `demo-exchange`，由 `Source` 枚举和
`Marketplace` 注册表描述。

**Marketplace**:
执行侧的抓取扩展点，负责列表、详情和出口作用域声明。公开版为 fixture 驱动的
`DemoMarketplace`。

**Listing / 条目**:
一条采集到的商品记录，以 `(source, product_id)` 唯一标识。

**Detail / 详情**:
条目对应的结构化 payload 与原始快照，由 `DetailParser` 从上游数据生成。

**Target / 采集目标**:
`(source, game, platform)` 三元组，决定列表任务的抓取范围。

**Task / 任务**:
调度器生成的工作单元，分 list、detail_batch、check_active、sweep、backfill 等类型。

**Lease / 租约**:
任务或代理出口的短期独占权。任务租约必须由持有者完成；代理租约绑定出口和 TTL。

**Egress / 出口**:
一次网络请求使用的代理 IP:port。封禁与预算按出口归因。

**预算 (budget)**:
按上海自然日统计的代理提取上限，防止单一部署过度消耗供应商额度。

**自适应调速 (adaptive pacing)**:
按数据源统计封禁率和有效产出，自动调高或调低请求间隔的控制器。

**Valuer / 估值器**:
把详情结构化字段映射为估值的扩展点。公开版 `DemoValuer` 只做透明示例计算。

**Canary**:
金丝雀发布目标，指向单个 host；全量发布则推送到所有在线 host。
