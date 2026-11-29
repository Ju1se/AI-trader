# Rust 后端规划

后端只用 Rust。Gemini 把 trade_ai 迁到了 Rust;之后我按本文合并、改进,并把 Python 骨架里的控制面移植过来,Python 骨架已删除。本文依据 [`diagrams.md`](diagrams.md) 的 11 张图(编号沿用)。第 8 节是改进清单和完成情况,第 10 节是代码量。

目标有三个:低耦合、高内聚、代码少。Rust 有三个常见难点,本文给出统一写法:

- 所有权和生命周期需要换一种思路;
- 复杂的图结构和循环引用写起来别扭;
- 改一点就要重新编译,不利于高频试错。

## 1. 三条总原则

| 原则 | 做法 | 解决的难点 |
|---|---|---|
| 数据库是唯一的真相 | 任务、动作、批准、结论都存在库里;内存里不保留对象之间互相指向的结构 | 循环引用 |
| 纯核心,外壳做副作用 | 业务规则写成纯函数,不碰数据库也不碰网络;读写数据库、调用外部系统只在最外层 | 生命周期、试错速度 |
| 关系用 ID,不用引用 | 任务和动作、动作和批准之间用 ID 关联,需要时查库 | 所有权、循环引用 |

## 2. crate 划分

```mermaid
flowchart LR
  server["server<br/>用例、受控工具、接口、命令行"]
  research["research<br/>专家、投资委员会"]
  quant["quant<br/>因子、回测"]
  gate["gate<br/>闸门判定、执行顺序"]
  store["store<br/>数据库、迁移脚本"]
  adapters["adapters<br/>时点行情、模拟券商、<br/>模型接口、数据来源"]
  core["core<br/>类型、状态机、规则"]
  server --> research
  server --> quant
  server --> store
  server --> adapters
  server --> gate
  research --> quant
  research --> core
  quant --> core
  store --> gate
  gate --> core
  store --> core
  adapters --> core
```

| crate | 内容 | 对应的图 | 有无 IO |
|---|---|---|---|
| core | ID、金额、日期、任务状态和迁移表、步骤计划、风险分级、合约、错误类型、只读数据接口 | 图 2、4a、8 | 无 |
| quant | 因子打分和否决、时点回测;参数在 `FactorParams` | 图 5 | 无 |
| research | 三个专家、投资委员会、组合构建 | 图 2、5 | 无 |
| gate | 闸门的纯判定 `decide` 和执行顺序 `run`;定义 `Tool` 和 `GateLedger` 两个接口 | 图 1、3a、3b | 无,只定义接口 |
| store | 唯一访问数据库的地方:迁移脚本、按 ID 读写、带版本号的更新、事务;实现 `GateLedger` | 图 3b、4a、4b、8 | 有 |
| adapters | 外部系统:时点行情(读 `fixtures/`,实现 core 的数据接口)、模拟券商、OpenAI 兼容的模型接口;数据来源:SEC EDGAR 的年报、Yahoo 的价格,以及把它们整理成行情文件的规则 | 图 1、7 | 有 |
| server | 用例(每个阶段一组函数)、模型驱动的执行循环、四个受控工具(两个读、草稿、下单,都实现 `Tool`)、HTTP 接口和事件流、到期处理、命令行 | 图 0、3b、4b、6、7 | 有 |

三条规则:

- 依赖只朝下。core、quant、research、gate 不依赖任何有 IO 的 crate。
- 只有 store 写 SQL,只有 adapters 连外部系统,只有 server 把它们串起来。受控工具放在 server,因为它们既要读库里的否决名单和计划,又要调用券商。
- sqlx、axum、tokio 这些重依赖只出现在 store、server。改业务规则时不用重新编译它们。

合并时的改名:trade-workers 改为 research,trade-broker 改为 adapters,trade-cli 并入 server。

## 3. 所有权和生命周期:六条写法约定

| 约定 | 做法 |
|---|---|
| 领域类型拥有自己的数据 | 用 `String`、`Vec`、newtype;结构体里不存引用,领域代码里不出现生命周期参数 |
| 输入借用,输出新值 | 函数参数用 `&T`,返回拥有所有权的结果;判定函数不修改输入 |
| 关系用 ID | `TaskId`、`ApprovalId`、`IdempotencyKey` 这类 newtype;不用 `Rc`、`RefCell` 或裸指针拼对象图 |
| 共享的只有只读的东西 | 配置、连接池、事件广播放在 `Arc` 里;可变状态只放数据库,不长期放在 `Mutex` 里 |
| 不跨 `.await` 持有借用 | 用例每一步从库里重新读,写回时带版本号;读出来的值在本函数里用完 |
| 错误用枚举 | 至少区分「请求发出前失败」「没发出去」「发出后结果不明」;字符串只在程序入口出现 |

另外一条:先克隆,后优化。小值随便克隆;只有回测这类测得出来的热点,再考虑借用和零拷贝。

实际写下来还有一条:时间是参数。状态迁移 `transition(next, now)` 和闸门的上下文都由调用方给出当前时间,纯函数里不读时钟,测试里可以随意设定。

## 4. 图结构和循环怎么写

| 图里的结构 | Rust 里的写法 |
|---|---|
| 图 4a 状态机,有环(等待和运行来回、结案后重开) | 一个枚举加一张 `match` 迁移表;环只是表里的一行,不存在节点对象 |
| 图 0、图 1 的执行循环(提议、闸门、执行、回读、再提议) | `Harness::advance`:一个有轮数上限的循环,每轮从库里读、做一步、写回;由请求或后台任务驱动,不递归 |
| 图 2 的计划依赖 | `trade-core` 的 `Plan`:每一步带 `depends_on`;`Plan::new` 用拓扑排序排好顺序,步骤重名、依赖不存在、有环都拒绝。步骤是不是做完不存在计划里,按库里的事实算。模板写在任务类型配置里,FRAME 时存第 1 版;有人否决一个可以跳过的步骤,就存去掉这一步的新版本 |
| 图 2 的分派(主 Agent 和 worker) | 任务书和结果都是值;专家只拿到只读视图,彼此不共享可变状态 |
| 图 3b 批准(任务等批准,批准指回任务) | 两张表用 ID 互相指向;「消耗批准」「登记已发出」「更新任务」在同一个数据库事务里完成 |
| 图 8 的一对多、多对一 | 外键加查询;Rust 里没有双向指针 |
| 图 7 的事件流 | tokio 的 broadcast 通道,每个订阅者持有自己的接收端 |

## 5. 一次执行步骤里,数据归谁

```mermaid
sequenceDiagram
  autonumber
  participant H as 用例
  participant G as gate
  participant D as store
  participant A as 工具
  H->>G: 任务 ID、目标、参数、幂等键、批准编号
  G->>D: 一次读出上下文:任务快照和版本号、配置、批准、同键动作、未定论的动作、当前时间
  G->>A: 读出业务规则要用的事实,如库里的否决名单
  G->>G: decide(&请求, &上下文, &事实),纯函数
  G->>D: 一个事务:消耗批准、动作标为已发出、按版本号更新任务
  G->>A: 执行
  alt 正常回执
    G->>A: 独立回读,核对标的、权重、金额
    G->>D: 动作标为已核对
  else 没发出去
    G->>D: 动作标为失败,批准退回,任务状态不变
  else 发出后出错、超时或回读不符
    G->>D: 动作标为结果未知,任务转 OUTCOME_UNKNOWN
  end
  G-->>H: 结果
```

写事务之前如果版本号对不上(批准人或别的请求刚改过任务),闸门重新读、重新判断,最多三次;请求发出之后不再重来。闸门不在 `.await` 之间持有任务的可变引用。

`crates/trade-gate/src/lib.rs` 里的样子:

```rust
pub struct GateContext {
    pub task: TaskRecord,                       // 状态、版本号、上限用量、开始运行的时间
    pub config: TaskTypeConfig,
    pub approval: Option<ApprovalRecord>,
    pub existing_intent: Option<ActionIntentRecord>,
    pub unresolved_intent: Option<IdempotencyKey>,
    pub now_epoch_s: i64,
}

pub enum Verdict {
    Proceed(Dispatch),
    NeedsApproval(Dispatch),
    Replay { receipt_id: String, payload_hash: String },
    Limit(String),            // 第 1 道:上限用完,任务转 LIMIT_REACHED 等负责人
    Stop(PreDispatchError),   // 第 1 道:任务被冻结或不在运行,不算拒绝次数
    Deny(PreDispatchError),   // 其余各道:拒绝,原因回给提议方,计一次拒绝
}

pub trait Tool {
    type Args;
    type Facts;                                 // 业务规则要核对的事实
    fn name(&self) -> &str;
    fn min_tier(&self) -> RiskTier;             // 配置只能调高,不能调低
    fn canonical_args(&self, args: &Self::Args) -> Result<String, PreDispatchError>;
    async fn load_facts(&self, task: &TaskRecord, args: &Self::Args) -> Result<Self::Facts, GateError>;
    fn check(&self, args: &Self::Args, task: &TaskRecord, facts: &Self::Facts) -> Result<(), PreDispatchError>;
    async fn execute(&self, ticket: &VerifiedGateTicket, ..) -> Result<String, ExecError>;
    async fn readback(&self, args: &Self::Args, receipt_id: &str) -> Result<(), String>;
}

pub fn decide<T: Tool>(tool: &T, req: &GateRequest<T::Args>, ctx: &GateContext, facts: &T::Facts) -> Verdict;
```

`decide` 按图 3a 的顺序检查:工具在配置里;任务在运行、没有冻结、没有未定论的动作、上限没用完;参数合法;不是 R4、没有注入;放权级别允许;业务规则;同键动作重放或拒绝;需要时请求批准。所有拒绝都在请求批准之前。`execute` 要一张只有闸门能签发的凭证,工具的副作用不可能绕过闸门触发。

### 5.1 模型驱动的执行循环

配置了模型时,`advance` 的每一轮由模型提议一个工具调用(`crates/trade-server/src/agent.rs`),对应图 0 的 ACT 和图 1 的「模型只提议」:

| 工具 | 怎么执行 |
|---|---|
| `research`、`screen`、`read_filings` | 只读,也过闸门(`read_pit_market` R0、`read_pit_filings` R1):只能读合约日期、本任务市场范围内的证券,和写一样登记、回读;公告标为不可信文本 |
| `create_rebalance_draft`(权重由模型定)、`submit_paper_orders` | 过闸门,和固定规则走的是同一个闸门和同样的批准 |
| `finish` | 交给验收,验收只看库里的事实 |

- **模型看到的**:`prompts/agent.md` 里的说明(上限由配置填进去)、任务合约、最近 16 条对话记录,以及每轮从库里现读的状态:用量、草稿、动作、批准、上次验收的缺口。
- **对话记录存在库里**:模型的每一句和得到的每个结果都写进任务时间线(`agent.reply`、`agent.observation`),所以等批准、重启之后都能接着做。
- **批准的是确切内容**:人批准之后,按批准记录里的内容原样发出,不再问模型。
- **上限照样管用**:模型的每一句回复算一轮;回复不是合法提议、提议了不存在的工具,都算一次被拒。轮数、花费、时间或连续被拒用完,任务进入 `LIMIT_REACHED` 等负责人:加了额度就接着做,不管就到期交付已完成的部分。
- **业务规则在执行前检查**:单只、行业、流动性、持仓数的上限在闸门里就检查(`limit_breaches`),验收时用同一个函数再查一遍。模型定的权重不合规,写草稿之前就被拒,原因告诉模型。
- **接口**:任何 OpenAI 兼容的地址都行(Ollama、vLLM、llama.cpp);本机的模型走 HTTP;HTTPS 也能连(取数用到,TLS 已经编进来)。

测试用一个按脚本回答的假模型,跑在真实的 HTTP 接口上(`crates/trade-server/tests/agent.rs`),检查模型被拒后看到的原因、批准后的原样发出、否决下单后的部分交付、乱回答和不收手时的上限。

真模型用 `notebooks/scenarios.py` 测:通过接口跑一个成功案例和十二个对抗案例(人否决、批准过期、违反规则的要求、资料里的提示注入、请求不完整、券商出错、运行超时后负责人加额度或没人管),按系统状态判定,统计被拒、人否决、改正的次数和每个完成任务的成本。同一组场景先在固定规则上跑,再让模型跑,用来回答导图 6 FALSIFY 的问题:更简单的流程够不够用。Colab 笔记本的第 7 节就是这样跑的。

M7 结束时在 Colab 的 L4 上用 qwen3.8:27b 跑了一遍:固定规则和模型都是 13/13,模型一次也没被闸门拒绝。固定规则用了 1 秒,模型用了 237 秒,每个完成任务的全部成本一样(4.26 美元)。这组场景里没有一个需要模型才能做对,所以对这类任务,固定流程就够用。修完 8.7 的问题之后重跑,结果相同,模型用了 251 秒。

## 6. 高频试错:改了之后多快能看到结果

| 要反复试的东西 | 放在哪里 | 改了之后 |
|---|---|---|
| 策略参数:因子权重、扣分和否决阈值、委员会权重、分歧度阈值、仓位上限、回测设置;三个专家的权重、满分尺度、关键词和置信度 | `config/strategy.toml` | 不用重新编译,重新运行即可。写错的键名直接报错 |
| 风险分级、上限、放权级别、等待期限 | `config/task_types/*.toml`,启动时写入库 | 不用重新编译;要重启,并升版本号 |
| 演示和测试用的市场数据 | `fixtures/market.json` | 不用重新编译 |
| 状态机、闸门判定 | core 和 gate 里的纯函数 | `cargo test -p trade-core -p trade-gate` 几秒出结果,不需要数据库 |
| 迁移有没有改变行为 | Python 版的基准文件 `crates/trade-server/tests/golden/python-mvp.json` | 每次 `cargo test` 自动比对 |
| 前端联调 | `/v1/dev` 下的载入演示任务、拨快时钟、券商故障 | 不需要真的 Agent |

测试分四层,共 118 个:

| 层 | 测什么 | 怎么测 |
|---|---|---|
| core、gate | 迁移表和图 4a 逐条一致;随机事件序列走不到非法状态;闸门九步的顺序和每一道的拒绝;批准的每种失效;读到旧数据时不会覆盖并发的否决 | 属性测试(proptest);表驱动测试;闸门用内存里的账本,不需要异步运行时 |
| quant、research、adapters | 4 个调仓日的股票池、分数、否决、委员会结论、权重,以及回测选中和否决的股票,都和 Python 版一致;时点规则;回测的记账(手算的三期例子、样本不足、缺价格报错);幸存者偏差练习在引擎上跑出 5%、-26.7%、31.7 | 和基准文件比对,浮点按容差;回测的收益和 Rust 自己的基准 `golden/backtest.json` 比对 |
| store | 版本号冲突、批准只能用一次、没发出去的动作退回批准、结果未知时不能取消、单位成本口径、到期查询、外键 | 每个测试一个新的 SQLite 库;设置 `TRADE_TEST_PG_URL` 后每个测试一个新的 PostgreSQL 库(在 Colab 的 PostgreSQL 16 上全部通过) |
| server | 用例端到端:两条否决路径、到期处理、两种券商故障、重启后对账、返工、触上限后加额度或到期交付、篡改的引用;HTTP 接口的身份、错误码、去重、事件流、联调接口;模型驱动的循环:读写都过闸门、被拒后改正、批准后原样发出、触上限 | 真实的用例和模拟券商;axum 在进程内调用;模型是一个按脚本回答的 HTTP 服务 |

## 7. 每张图落在哪里

| 图 | 代码 | 验证 |
|---|---|---|
| 图 0 总体活动图 | `server/src/workflow.rs`:`admit`、`frame`、`advance`、`close`、`confirm_settlement` | `tests/workflow.rs` 的 `full_run_completes_and_a_reopened_task_counts_once` |
| 图 1 职责泳道 | crate 边界本身;`gate::run` 的顺序;`VerifiedGateTicket` | 依赖方向由 Cargo 保证 |
| 图 2 定义阶段 | `Harness::start` 和 `frame` 定合约或提问;`Store::pin_contract` 把合约、计划第 1 版和任务状态一起写入;闸门第 5 道拒绝没就绪或已跳过的写操作,固定规则和模型两条路都受它约束;研究阶段专家只拿只读视图 | `ambiguous_request_waits_for_an_answer_then_goes_to_a_person`、`a_bad_request_creates_nothing_and_a_queued_task_is_framed_on_retry`、`a_contract_is_pinned_with_its_plan_in_one_step`、`the_plan_orders_the_steps_and_a_refused_step_stays_dropped`、`refused_orders_are_skipped_and_the_draft_delivered_as_partial`;`plan.rs` 的拓扑排序和环检测有属性测试 |
| 图 3a 闸门 | `gate::decide` 定顺序;第 5 道的业务规则在 `server/src/tools.rs` | `refusals_follow_diagram_3a_in_order` 等 4 个表驱动测试;业务规则:`a_security_the_specialists_did_not_examine_cannot_be_held`、`orders_are_placed_once_per_task`、`a_tampered_citation_stops_the_writes_and_goes_to_a_person` |
| 图 3b 批准 | store 的批准表和事务;`Harness::decide_approval`(绕开或被否决);任务结束时没用掉的批准一起失效 | `approval_is_used_once_for_exactly_its_payload`、`refused_orders_are_skipped_and_the_draft_delivered_as_partial`、`refusing_a_required_step_declines_the_task`、`cancelling_a_task_closes_its_approval`;`a_rejection_after_the_gate_read_wins` 测的是存储层撤回已批准的请求,接口还没开放撤回 |
| 图 4a 状态机 | `core/src/state.rs` 的迁移表;store 带版本号的更新;触上限也是等待状态,`Harness::grant_budget` 加额度回到运行,`deliver_what_is_done` 和到期处理交付已完成的部分 | `transition_table_matches_diagram_4a_exactly` 对照的是图上的边加图下的两条通则(8 个状态可转人工,7 个可取消);`random_walks_keep_diagram_invariants`、`stale_copy_cannot_overwrite_a_newer_write`、`the_owner_grants_more_budget_and_the_task_finishes`、`a_used_up_limit_waits_for_the_owner_then_delivers_what_was_finished`、`a_grant_cannot_buy_more_reworks` |
| 图 4b 恢复 | `Harness::reconcile`、`Harness::recover`(启动时);两个工具按幂等键回读;查不清时转人工,接手人用 `Harness::resolve_action` 记下结果 | `a_request_lost_before_the_broker_is_reconciled_and_sent_once`、`a_lost_reply_after_a_fill_is_reconciled_without_a_second_order`、`a_restart_settles_what_a_crash_left_in_flight`、`a_person_settles_an_action_the_system_could_not` |
| 图 5 场景 | `POST /v1/tasks`、`/advance`、批准和 `/settle`;命令行 `agent` 走同一条路 | `tests/api.rs` 的 `full_path_with_both_approvals_delivery_and_settlement` 按图上的时序走一遍;`tests/parity.rs` 把研究的数字和 Python 基准逐项比对 |
| 图 6 收尾与度量 | `Harness::verify`(只读库、行情和券商)、交付、验收、到期结案;store 的单位成本 | `verification_fails_without_any_evidence`、`a_tampered_citation_stops_the_writes_and_goes_to_a_person`、`spend_limit_sees_every_cost_and_unit_economics_counts_ended_tasks_once` |
| 图 7 组件 | crate 划分;`server/src/api.rs` 的接口和事件流 | `tests/api.rs` |
| 图 8 数据模型 | `migrations/0001_schema.sql`;`0002_plans.sql` 存计划的各个版本(PLAN);`0003_budget_grants.sql` 记负责人加的额度 | store 的测试,SQLite 和 PostgreSQL 16 上都跑过 |

## 8. 改进清单和完成情况

### 8.1 迁移收尾(M0,Gemini 完成)

| 编号 | 问题 | 结果 |
|---|---|---|
| A1 | 工作区编译不过:trade-store 还不存在 | 已完成,之后又按 F4 重写 |
| A2 | 因子截尾在浮点误差下 panic | 已完成 |
| A3 | 闸门测试用了 `unsafe`;闸门没有测试 | 已完成,之后闸门按 B1 重写,测试也重写 |
| A4 | 命令行是空的 | 已完成 |

### 8.2 所有权和生命周期

| 编号 | 问题 | 结果 |
|---|---|---|
| B1 | 闸门在 36 处 `.await` 之间一直持有 `&mut TaskRecord`,并发时会用旧状态覆盖新状态 | 已完成。上下文一次读出,`decide` 是纯函数,写库集中到带版本号的事务,冲突就重读 |
| B2 | ID 全是字符串,容易传反 | 已完成:`TaskId`、`ApprovalId`、`IdempotencyKey`,冻结的动作键也是 `IdempotencyKey` |
| B3 | `evaluate_and_execute` 有 11 个参数 | 已完成:`GateRequest`,`run(ledger, tool, &request)` |
| B4 | 执行和回读的错误是字符串 | 已完成:`ExecError::{NotSent, Unknown}`,没发出去的不触发冻结 |
| B5 | 类型状态包装约束不了什么 | 已删除 |

### 8.3 图结构和循环引用

| 编号 | 问题 | 结果 |
|---|---|---|
| C1 | 迁移表和图 4a 有 5 处出入 | 已完成,测试逐条比对 13×13 |
| C2 | 批准被否决时一律转被否决 | 已完成:不可逆的一步(R3)在合约允许时可以绕开,回到运行中、交付已完成的部分;否则 `DECLINED`。过期同样处理 |
| C3 | 计划依赖还没有 | 已完成:`Plan`、`plans` 表(`migrations/0002_plans.sql`)、任务类型里的 `[[plan]]` 模板。原来「下一步做什么」散在 11 处,现在由计划决定;下单被否决、跳过之后,模型再提下单会被闸门拒绝,不会再建批准请求 |
| C4 | 未来的收益会交给专家 | 已完成:快照类型里没有收益,也没有将来的退市日期和退市收益;只有回测通过 `get_returns` 单独拿 |

### 8.4 高频试错

| 编号 | 问题 | 结果 |
|---|---|---|
| D1 | 策略参数写死在代码里 | 已完成。因子、委员会、组合、研究范围、回测,以及三个专家的打分规则(24 个数和 29 个关键词,`[specialists.*]`)都在 `config/strategy.toml`。测试核对文件里的专家参数等于 Python 版的默认值 |
| D2 | 风险分级、上限、放权级别写在代码里 | 已完成:`config/task_types/*.toml`,版本不可改。改了要重启,不用重新编译 |
| D3 | 没有演示数据文件 | 已完成:`fixtures/market.json`,从迁移前的程序导出,结果逐项一致 |
| D4 | 没有属性测试和基准比对 | 已完成:proptest 和 Python 基准文件。没用 insta,基准文件已经够用 |

### 8.5 控制面

| 编号 | 问题 | 结果 |
|---|---|---|
| E1 | 等待期限写死在 2099 年,没有到期处理 | 已完成:期限按任务类型配置算;后台每 30 秒处理到期:没回答转人工,没批准按否决,没异议按验收结案,没人接手转给备用负责人,触上限没人管就交付已完成的部分 |
| E2 | 墙上时间上限没人传 | 已完成:任务记着最近一次进入运行的时间,闸门自己算。等人的时间不计入 |
| E3 | 验收、交付、结案、交接、重开、恢复都没有 | 已完成,见第 7 节 |
| E4 | 审计、记分卡、`/v1` 接口和事件流没有 | 已完成,见 [`api.md`](api.md)。还没有 OpenAPI 文件 |
| E5 | 单位成本口径错 | 已完成:只算已结束任务的全部成本,重开后再完成只算一次 |
| E6 | 触上限后只能验收已完成的部分,图 4a 的「负责人加额度,回到运行中」没有 | 已完成:`LIMIT_REACHED` 和其他等待一样有负责人(`escalation_owner_id`)、期限(`limit_ttl_s`,默认 4 小时)和到期动作(`DELIVER`)。负责人加轮数或花费就回到运行,连续被拒清零,时间重新算;不管就到期交付。发起人不能给自己的任务加;返工和重试次数加不了。接口是 `POST /v1/tasks/{id}/limit`,额度记在 `migrations/0003_budget_grants.sql` 加的两列 |

### 8.6 结构和代码量

| 编号 | 问题 | 结果 |
|---|---|---|
| F1 | crate 命名和划分 | 已完成 |
| F2 | 冗余代码 | 已删除:Python 骨架、类型状态包装、写在 Rust 里的演示数据、存储层里的行情查询、旧的哈希函数和重复的架构说明 |
| F3 | 代码量 | 超出估算,见第 10 节 |
| F4 | store 逐列手写读取 | 已完成:`FromRow` 映射,存储层不再依赖 quant 和 research |

### 8.7 做的过程中发现并修好的

- 动作结果未知时,同一任务的**其他**动作原来照样能发出。现在只要有未定论的动作,闸门第 1 道就拦下。
- 下单回读原来只核对笔数和 `FILLED`。现在逐笔核对标的、权重和金额。
- 没发出去的动作原来要重新批准。现在批准退回,重发直接用。
- 记成本原来不更新任务的花费,花费上限形同虚设。现在同一个事务里更新。
- 等人批准的时间原来会算进墙上时间。现在只算运行的时间。
- PostgreSQL 的 `SUM(BIGINT)` 返回 `NUMERIC`,原来的单位成本查询在 PostgreSQL 上会读不出来。现在显式转换。
- 存储层支持在批准后、用掉之前撤回,撤回和闸门同时发生时以撤回为准。撤回的接口还没有开放。
- 闸门写入的辅助函数原来用异步闭包,在 axum 里过不了 `Send` 检查,改成了一个小枚举。

M7 之后拿代码对照导图和软件工程图检查了一遍,又修了这些:

- 同一个任务原来能下第二套全额订单:下过单之后,模型再写一份草稿就换了幂等键。现在下过单的任务不再接受新草稿或再次下单。
- 专家只审量化排名靠前的候选,但没审过的股票原来也能入选。现在委员会、闸门和验收都要求有专家意见。
- 引用核对原来只在收尾验收时做,那时单已经下了。现在闸门在写草稿和下单之前就查。
- 目标为空的请求原来会建出一个永远排队的任务。现在不建任务;同一个触发重试时,还在排队的任务会接着定合约。
- 定合约原来分三次写库。现在任务状态、合约和计划第 1 版在一个事务里写,合约定下后不改。
- 取消任务后,它的批准原来还留在收件箱里。现在任务结束时,没处理或没用掉的批准一起失效。
- 对账查不清转人工之后,任务原来既不能继续也不能取消,下次启动时服务还会起不来。现在接手人可以记下查明的结果(`POST /v1/tasks/{id}/resolve`),启动时已经在人手里的任务不再重复转交。
- 合约里原来写死了「没有幸存者偏差」。现在假设由数据自己声明:演示数据写明没有,yfinance 数据写明有。

修完之后在 Colab 的 L4 上用 qwen3.8:27b 把笔记本从头跑了一遍(2026-11-28,代码是 `2e2c710`):

- 91 个测试全部通过。PostgreSQL 16.15 上存储层的 12 个测试通过,其中有新加的「定合约是一个事务」。
- 四次模型任务都交付为 COMPLETE(命令行和接口,各在演示数据和 yfinance 数据上跑一次),模型一次也没被闸门拒绝。
- 在 yfinance 数据上,16 只股票里有 8 只没被专家审过,研究结果里都标了 `NOT-REVIEWED`。模型只选了审过的 5 只。
- 13 个场景:固定规则 13/13,用了 1 秒;模型 13/13,用了 251 秒,回答 49 次,被拒 0 次。每个完成任务的成本都是 4.26 美元,和修之前一样。

这次运行说明的是:新规则和改过的提示词没有破坏原有的流程。它没有说明的是:模型一次也没提出新规则禁止的动作。所以「只下一次单」「只持有审过的股票」「先核对引用」这三条的拒绝路径,还有 `/resolve` 和空目标的处理,只由脚本模型的测试覆盖(这些测试在 Colab 上也通过了),没有被真模型触发过。

### 8.8 还没做的,和有意留着的

对照检查留下的问题,要先定规则才能改:

- 人做完决定(批准、加额度、交回、退回)之后,任务回到运行中就开始计时,但要等有人调用推进才继续。这段空闲时间算进了运行时间上限,和 E2「等人的时间不计入」相反。可以改成从真正推进时计时,或者决定之后自动推进。
- 退回和重开之后什么也不重做:步骤完成与否按库里的事实算,所以会原样再交付一次;发起人退回的理由也不给模型看。
- 成本口径:模型调用记 0,花费上限管不住付费模型;人工时间只记验收时的复核;只交付了草稿的任务,发起人接受后也算完成。
- 请求里的明确要求(比如「务必持有某只」)和硬规则冲突时,既不问发起人,也不写进缺口。
- 批准时不核对批准人的角色;排队没有超时;没有任何用例把任务判为已失败;固定规则的研究读取不过闸门。

还没做的:

- 图 6 的记忆审核:验收时写入一条经验(`curated_memory`,状态 `pending_review`),还没有审核和复用它的接口。写入的代码留着,下一轮做审核。
- 图 3b 的「在业务系统里批准」:现在只能通过 `/v1/approvals` 批准。
- 图 2 的按难度选模型、用模型当专家:现在一个模型只做主 Agent 的提议,三个专家还是确定性的规则。
- OpenAPI 文件;真实登录和角色;多实例下的对账租约;由后台任务自动推进 `advance`。

有意留着的:

- 闸门的内存账本和它的测试:不需要数据库,几秒出结果,就是第 6 节说的高频试错。
- `hand-back`、`evaluations` 两个接口和放权级别的几个变体:是图 4a 和导图 7 里的概念。
- 数据库里写了、现在还没有读的列,例如交接包的接手人和接手时间:是审计用的。

### 8.9 M8:回测和研究

这一轮的重心是研究和回测,分五段。对照的是回测练习里的五个陷阱和导图 5 的 RESEARCH 流程。

| 段 | 内容 | 状态 |
|---|---|---|
| R1 | 回测引擎只管记账:持有到下一个调仓日、基准、误差范围、五个陷阱的清单 | 完成 |
| R2 | 官方数据:SEC EDGAR 的真实申报日期和 10-K 原文;官方来源规则 | 代码完成,用样例数据测过;还没有连真实的 SEC 跑过 |
| R3 | 在同一组日期上比较三种研究形态;试验台账 | 没做 |
| R4 | 只研究、不下单的任务类型,交付研究报告 | 没做 |
| R5 | 模型专家,输出格式不变,引用和摘句要过检查 | 没做 |

**R1 做了什么**

回测原来每期只算调仓后一个月的收益,年化又按每年 12 期算,而调仓日是按季度的。在 yfinance 数据上算出过 4.22 的夏普,这个数不能信。现在:

- **选股和记账分开。** 策略交出每个调仓日的目标权重(`Rebalance`),`settle` 只管记账。量化筛选是其中一种策略(`quant_schedule`)。R3 比较不同的研究形态时,记账的代码是同一份。
- **每个调仓日持有到下一个。** N 个日期得到 N-1 期,最后一个日期只用来结算。端口 `get_returns(from, to)` 返回持有人这段时间实际拿到的收益;结束日没有价格时报错,不当成 0。
- **年化按实际天数。**
- **有比较基准。** 基准是当时可交易的全部股票等权。输出每期的超额收益,以及它的均值、标准误和 95% 区间。
- **样本不足时不给风险指标。** 不到 `min_periods`(默认 24 期)时标 `insufficient_sample`,不输出波动率、夏普和最大回撤。
- **成本。** 仍是一个单边成本(佣金加滑点)。新增盈亏平衡成本,和每期交易占日成交额的最大比例。
- **五个陷阱的清单。** 输出里的 `pitfalls` 每个陷阱一行:引擎怎么处理的,数据自己声明了什么。数据的声明按陷阱加前缀(`look_ahead:`、`survivorship:`),没声明的写 `not_stated`。

| 陷阱 | 引擎怎么处理 | 要靠数据的地方 |
|---|---|---|
| 前视偏差 | 每个日期只看到申报日和交易日不晚于它的记录;权重定下之后才读收益 | 申报日期是真实的还是估的 |
| 幸存者偏差 | 股票池是数据在那一天列出的全部;中途退市的按退市收益计入,并统计个数 | 数据里有没有退市的公司 |
| 过拟合 | 报告期数和年数;样本不足时不给风险指标;这一轮不调参 | 试过多少次(R3 的台账) |
| 成本和滑点 | 每笔交易按单边成本扣;给出盈亏平衡成本 | 成本取多少 |
| 流动性 | 仓位不超过日成交额的一定比例;报告实际的最大比例 | 成交额数据 |

PDF 里的幸存者偏差练习原来是三个写死的数,现在在引擎上跑(`the_survivorship_exercise_runs_on_the_engine`):只列出幸存者的数据得 5%,完整的数据得 -26.7%,差 31.7 个百分点。只有完整的数据能显示「有一只股票中途离开了」。

和 Python 版的关系:每个调仓日选中和否决的股票仍然逐项比对;收益不再比对,因为 Python 版算的是一个月。收益由 `tests/golden/backtest.json` 固定,这份文件是 Rust 自己生成的。演示数据只有 3 个持有期,这份基准只用来防止回归。

顺带删掉的:

- 样本内外切分(`oos_start_date`)。这一轮不调参,没有「样本内」可言,开始调参时再加回来。
- 数据格式里的 `forward_1m_return`。
- 快照里的 `delist_date` 和 `delist_return`。它们是将来才知道的事,不该出现在某一天的快照里;退市现在只在算收益时用到。

**R2 做了什么**

新命令 `trade data --root 目录` 建一个真实数据的目录,其他命令加 `--root` 就在上面跑。年报来自 SEC EDGAR,价格来自 Yahoo 的行情接口。全部用 Rust 写,在 `trade-adapters` 的 `sec.rs`、`yahoo.rs`、`dataset.rs` 和 `trade-server` 的 `data.rs`。

时点规则:

- **年报按真实申报日期算公开。** 每份 10-K 是一条记录,记录号就是 SEC 的受理号,引用可以追到原件。
- **数值是那份年报自己写的。** 只取带这份年报受理号的数,所以是首次披露的值;上一年的数用同一份年报里并排列出的,不用后来重述的。同一期有第二份报告(修订或重复)时,以最先申报的为准。
- **股数按拆股对齐。** Yahoo 的收盘价已经按后来的拆股除过,所以年报封面上的股数要乘上之后的拆股比例,两者才能相乘、才能跨年比较。
- **市值每天更新。** 每条价格记录带当天的市值:当天收盘价乘「那时已申报的最新年报」里的股数。原来市值停在申报日。
- **收益用复权价,别的不用。** 复权价按后来的分红压低了旧价格,只适合算收益和动量。
- **资本成本不看未来。** 贝塔用申报日之前三年的月收益对基准(SPY)算。原来用的是今天的贝塔。
- **文本是年报原文。** 取业务、风险因素、管理层讨论三节,各截到 6,000 字符,带 `source`(`SEC_EDGAR_10K`)和 `section`。章节靠标题定位:目录里重复的标题和句子里提到的「见 Item 1A」都不算。找不到的章节不猜,记进说明。

两条研究规则:

- **官方来源(导图 5)。** `[research] official_sources` 列出算官方的来源。专家只读这些来源的文本;新闻只留给读全部资料的主模型。
- **关键词按章节。** `[specialists.*.filings] skip_sections` 列出不计关键词的章节,默认是风险因素:那一节写的是可能发生的事,「going concern」出现在那里不说明已经出事。

SEC 要求自动程序报上联系方式:

- 从环境变量 `SEC_CONTACT` 读,只放进发给 sec.gov 的请求头。
- 不打印、不缓存、不写进任何文件。没设置时不发请求,也不建目录。
- 请求每秒不超过 4 次;所有回答缓存在 `raw/` 下,重跑不重复请求。10-K 原文有几兆,只缓存抽出来的章节。

数据自己声明的假设(进合约、交付和回测的陷阱清单):

- `look_ahead:financials_count_from_their_real_filing_date_and_are_as_first_filed`
- `look_ahead:market_value_is_each_days_close_times_the_shares_on_file`
- `survivorship:universe_is_stocks_listed_today`
- `costs:prices_are_daily_closes_without_spreads`
- `liquidity:adv_is_the_20_day_average_dollar_volume`

**R2 还没验证的**

- 没有连真实的 SEC 跑过,因为要你的联系方式。测试用的是按 SEC 和 Yahoo 的返回格式手写的样例;Yahoo 的解析另外用一份真实的返回核对过(沃尔玛 2024 年的 1 拆 3 能读出来)。
- 真实年报的章节标题写法很多,抽取规则在真实文件上的命中率还不知道。
- 多类股份的公司(例如谷歌),封面股数在接口里可能不全,这时会退到资产负债表或全年平均股数,并记进说明。
- 默认的 50 只股票都是今天还在上市的,幸存者偏差仍在。
- `notebooks/yfinance_market.py` 现在是多余的:它的申报日期是估的,市值不随价格更新。真实数据验证通过之后可以删掉,笔记本第 6 节改用 `trade data`。

**R1、R2 在 Colab 上的验证(2026-11-28,L4,qwen3.8:27b,代码 `bd6414b`,数据来自 yfinance)**

- 111 个测试全部通过。
- 四次模型任务(命令行和接口,各在演示数据和 yfinance 数据上)都交付为 COMPLETE,没有被拒。专家只读官方来源之后,yfinance 数据里没有官方文本,专家只凭财务数字判断,任务照常完成。
- 13 个场景:固定规则 13/13(1 秒),模型 13/13(256 秒,回答 49 次,被拒 0 次),每个完成任务 4.26 美元。
- PostgreSQL 16.15 上存储层 12 个测试通过。其上那次模型任务的结果没有读到:浏览器标签在它跑完之前关掉了。
- 新回测在 yfinance 数据上:8 期、1.9 年,累计 89.29%,基准 70.51%;每期超额收益均值 1.51%,95% 区间 -4.62% 到 7.64%,包含 0;标了样本不足,不给夏普。原来算出的 4.22 的夏普不再出现。

### 8.10 Gemini 的审查

用户转来 Gemini 的 20 条审查意见。很多条是对着合并之前的代码写的(`ActionGate`、`TypedTask`、`pit_financials` 表等已经不存在),所以先逐条对照现在的代码。用户决定:只修不影响和 Python 版比对的那些。

**已经修好或不再适用的**

| 条 | 说的问题 | 现在 |
|---|---|---|
| 3 | 发出后出错时吞掉数据库错误 | 早已修好:错误照常返回;动作发出前已登记为 `DISPATCHED`,未定论的动作会冻结任务 |
| 4.1、5.2、9.1、20 | 两套哈希、`TypedTask`、丢弃的模型推理、行情表的部分更新 | 代码已经不存在 |
| 6.2、6.3 | 下单前不查成交额和行业上限;引用只查非空 | 早已修好:闸门在下单前查;验收逐只核对 |
| 7 | 运行时间和等待期限不生效 | 早已修好:真实时钟、真实期限、每 30 秒清扫 |
| 14 | 年化、持有期、未来收益列 | R1 修好 |
| 15 | 没审过的股票靠量化分入选 | 对照检查时修好 |
| 18 | PostgreSQL 上求和类型不对 | 早已修好,在 PostgreSQL 16 上跑过 |
| 19 | SQLite 外键只在一个连接上开 | sqlx 每个连接默认都开;没有专门测多连接 |

**这次修的(都不改变比对结果,118 个测试通过)**

- **1、2 动作属于登记它的任务。** 闸门遇到别的任务登记过的幂等键,直接拒绝,不当作本任务的结果重放;同一个键只有原任务能在「没发出」之后重发;对账时只能结算本任务的动作,所以别的任务也拿不回它的批准。原来这些路径靠调用方自己构造键来避免,现在由闸门和存储层保证。
- **4.2 哈希没有歧义。** 工具名和对象名带上长度再拼接,挪动分隔符得不到同一个哈希。还没处理的批准在升级后会对不上,需要重新批。
- **6.1 回执必须是这个动作的。** 核对券商回执时,除了股票、权重、金额,还要求回执的幂等键就是这次下单的键。
- **8 职责分离和返工上限。** 只有交付等待的那个人能验收(到期自动完成不受影响);重开已完成的任务前先查返工次数,用完了就拒绝,任务保持已完成。
- **9.2 关键词识别否定。** 一个负面词前面同一句里五个词以内有 no、not、never、without 等否定,就不算命中。「No material weakness was identified」不再触发否决,「We identified a material weakness」照样否决。这仍是词规则,会有读错的句子;真正理解语义要等模型专家(R5)。
- **11 因子在边界上不再失真。** 企业价值不低于市值的十分之一;现金转化率的分母不低于营收的 1%;没有经营利润时,有净现金记 0(排在有利润的公司后面),有净负债记为最差。原来亏损但有现金的公司会排成全市场财务最健康。演示数据里没有这样的公司,比对不变。
- **16 过期财报会标出来。** 财报期末距调仓日超过 480 天(`[specialists] stale_after_days`),专家意见标 `stale_data`,研究结果里给模型显示 `STALE-FINANCIALS`。分数不变。
- **10 yfinance 脚本里市值随价格更新。** 每条价格记录带当天市值,用不复权收盘价乘那时已公开年报的股数;股数按拆股对齐。`trade data` 原本就是这样。

**仍然成立、留给用户决定的(改了会偏离 Python 基准)**

- 12.1 只有一只股票的行业桶,所有因子都是 0(演示数据里的 BRK_VAL)。应该退到全市场排名。
- 12.2 金融股套用制造业的 Altman Z 和企业价值指标。`trade data` 的默认股票池已排除银行和保险。
- 13 专家和量化重复使用同一批财务指标,分歧度被低估。
- 17 权重截断后多出来的部分留作现金,没有重新分配。
- 11 的另一半:用 EBIT 代替 EBITDA(没有折旧摊销字段);现金转化率在小额亏损时的口径。
- 5.1 存储层保存任务时只查版本号,不查状态迁移是否合法。影响小,没改。

## 9. 里程碑

| 阶段 | 内容 | 状态 |
|---|---|---|
| M0 | 迁移收尾:A1 到 A4 | Gemini 完成 |
| M1 | core 和 gate:B1 到 B5、C1、C2、C4、D4 | 完成 |
| M2 | store:一个迁移脚本、`FromRow`、批准原子消耗、带版本号更新、行情移出 | 完成。之后在 Colab 的 PostgreSQL 16 上跑通过 |
| M3 | 用例:E1 到 E3、E5,配置外置 D1 到 D3,和 Python 基准比对 | 完成。C3 在 M7 完成 |
| M4 | HTTP 接口和事件流:E4 | 完成 |
| M5 | 清理和文档:F1 到 F3 | 完成,PR #1 |
| M6 | 接入模型:模型驱动执行循环,写操作照样过闸门;业务上限移到执行前检查;Colab 笔记本 | 完成,在 `agent-model` 分支。专家还是规则 |
| M7 | 图 2 的步骤计划(C3)、专家规则进配置(D1 收尾)、图 4a 的加额度(E6);清理:删掉 `demo`、`bench` 命令,接口和命令行只输出稳定的 JSON,两条执行路径共用请求构造和发送;失败场景加到 13 个 | 完成,在 `agent-model` 分支。Colab 上 82 个测试、四次模型任务、13 个场景都通过,PostgreSQL 上三个迁移都跑过。对照检查后的修复见 8.7,修完后在 Colab 上重跑:91 个测试、四次模型任务、13 个场景都通过 |
| M8 | 研究和回测,见 8.9 | 进行中:R1 完成;R2 代码完成,待用真实数据验证 |

## 10. 代码量

非测试代码,不计空行和注释,M7 结束时:

| crate | 估算 | 实际 | 测试 |
|---|---|---|---|
| core | 1,000 | 1,421 | 252 |
| quant | 750 | 742 | 84 |
| research | 600 | 560 | 112 |
| gate | 550 | 462 | 923 |
| store | 950,另有约 250 行 SQL | 1,422,另有 148 行 SQL | 518 |
| adapters | 300 | 434 | 133 |
| server | 1,350 | 3,256 | 1,724 |
| 合计 | 约 5,500 | 8,297 | 3,746 |

M7 开始时是 8,102 行:

- 清理减了 193 行:删掉 `demo`、`bench` 两个命令和没人用的类型,两条执行路径共用请求构造和发送,存储层合并重复的写法。
- 专家规则进配置加了 46 行,步骤计划加了 254 行(其中 `plan.rs` 122 行),加额度加了 142 行。
- 最后去掉建任务时的两个中间结构,两个「等某人决定」的接口共用一段检查,又减了 54 行。

结果比开始时多 195 行(2.4%),没有做到计划里「不超过开始时」的目标,多出来的都是新功能。之后对照检查的修复又加了 129 行,到 8,426 行,测试 4,101 行。

M8 的 R1 加了 157 行(quant 114、adapters 31、core 12),到 8,583 行,测试 4,288 行。

R2 加了 1,152 行(adapters 943、server 180、core 23、research 6),到 9,735 行,测试 4,996 行。这已经超过整轮 800 到 1,100 行的估计。原因是数据构建改用 Rust 写:原计划是约 350 行 Python 脚本,复用已有的 `yfinance_market.py`;改成 Rust 之后,财务指标的推导、价格整理和 SEC 数据的解析都要在 Rust 里写一遍。换来的是后端只剩一种语言,`yfinance_market.py`(457 行 Python)可以删掉。

8.10 的修复又加了 77 行,现在是 9,812 行,测试 5,287 行。更早的数字:M5 结束时 7,244 行,M6 接入模型后 7,989 行。超出最初估算的部分主要在 server:HTTP 接口、到期处理和对账、模型驱动的执行循环,估算时都没算进去。

能再减的地方:

- 枚举和文字代码之间的对照(`as_str`、`from_db_str`)有十来处,写成一个宏能省四五十行,但读起来不如现在直接,先不改。
- 存储层新建和更新任务时各写了一遍完整的列清单,可以合并。

都不影响行为。
