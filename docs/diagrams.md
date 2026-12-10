# Agent 工作流程图集

用图把七张导图描述的流程梳理一遍。图画的是代码现在的样子;设计里有、代码还没做的部分,在图上标了「未实现」。图用 Mermaid 写成,GitHub 会直接渲染。

- 每张图落在哪些代码和测试上,见 [`rust-architecture.md`](rust-architecture.md) 第 7 节。
- 阶段名沿用导图里的大写动词。来源写法 `3.2.4` 表示第 3 张图第 2 个分支第 4 条。
- 图里的实线是主路径,虚线是异常或旁路。

| 图 | 类型 | 对应导图 |
|---|---|---|
| 图 0 总体活动图 | 活动图 | 图 7 Workflow(整合前六张) |
| 图 1 职责泳道图 | 泳道图 | 图 1 Control |
| 图 2 定义阶段活动图 | 活动图 | 图 2 Decisions |
| 图 3a 闸门判定活动图 | 活动图 | 图 3 Authorize |
| 图 3b 批准时序图 | 时序图 | 图 3 Authorize |
| 图 4a 任务状态机 | 状态机图 | 图 4 Persist |
| 图 4b 恢复活动图 | 活动图 | 图 4 Persist |
| 图 5 场景时序图 | 时序图 | 图 5 Workflows |
| 图 6 收尾与度量活动图 | 活动图 | 图 6 Economics |
| 图 7 组件图 | 组件图 | 技术栈 |
| 图 8 数据模型 | ER 图 | 图 1 的 1.5.2,图 4 |

## 图 0 总体活动图

对应图 7 的五个分支:PREPARE、ADMIT、FRAME、ACT、CLOSE。设计期只做一次,运行期每个任务走一遍,学习期的结论回头改设计。研究(RETRIEVE、DELEGATE)是执行循环里计划的第一步。

```mermaid
flowchart TB
  P["1 PREPARE 设计期,每类任务一次<br/>选最简单且能过评测的形态<br/>定风险分级、上限、计划模板、完成标准<br/>评测成功案例和对抗案例"]
  START(["触发:POST /v1/tasks 或命令行<br/>定时和回调未实现"])
  A["2 ADMIT 受理<br/>INTAKE 按触发键去重,建任务记录<br/>IDENTIFY 发起人取自 X-User-Id,执行身份固定<br/>ISOLATE 启用任务类型的上限"]
  F["3 FRAME 定义<br/>CLARIFY 按请求定合约,缺信息先问<br/>DECOMPOSE 按模板存计划第 1 版"]

  subgraph ACT["4 ACT 执行循环,每个动作一轮"]
    X1["提议一个动作<br/>模型提议;没配模型时固定规则按计划给出"] --> X2{"AUTHORIZE<br/>闸门"}
    X2 -->|"允许"| X4["EXECUTE<br/>先登记,再执行"]
    X2 -->|"需批准"| X3["APPROVE<br/>人批准确切内容"]
    X3 -->|"已批准,原样发出"| X4
    X2 -->|"拒绝,原因回给提议方"| X1
    X4 --> X5["VERIFY<br/>单步回读"]
    X5 --> X6{"还要动作?"}
    X6 -->|"要"| X1
  end

  LIM["触上限<br/>等负责人"]
  C1{"5 CLOSE<br/>VERIFY 结果达标?"}
  C2["DELIVER 交付和清单"]
  C3["SETTLE 等确认,结案"]
  DONE(["已完成"])
  DECL(["被否决"])
  LEARN["学习期<br/>CALCULATE 算单位成本<br/>ORGANIZE 写下经验,人审核后给后来的任务看<br/>FALSIFY 复查设计"]
  HUMAN(["ESCALATE 转人工"])

  P -->|"发布任务类型配置"| A
  START --> A
  A --> F
  F --> X1
  X6 -->|"不要:计划走完,或模型声明完成"| C1
  C1 -->|"未达标,返工"| X1
  C1 -->|"达标或部分达标"| C2
  C2 --> C3
  C3 --> DONE
  DONE --> LEARN
  LEARN -.->|"改配置或换形态"| P
  F -.->|"问了没人答"| HUMAN
  X2 -.->|"上限用完"| LIM
  LIM -.->|"负责人加额度"| X1
  LIM -.->|"负责人选择交付,或到期"| C1
  X3 -.->|"否决或过期,这一步可以跳过:存计划新版本"| X1
  X3 -.->|"否决或过期,这一步不能跳过"| DECL
  X5 -.->|"结果未知且对账查不清"| HUMAN
  C1 -.->|"返工用完仍未达标"| HUMAN
```

## 图 1 职责泳道图:一个动作经过哪几层

对应图 1 的职责分层(1.3)和最小循环(1.4)。模型只提议,Harness 排序和记账,企业后端做决定并执行,人只决定不可逆的事,效果发生在业务系统里。代码里 Harness 和企业后端在同一个进程:H1 是闸门的第 0 到 3 道,B1 是第 4 到 6 道。

```mermaid
flowchart TB
  subgraph L1["模型:只提议"]
    M1["提议一次工具调用<br/>结构化参数"]
    M2["把结果当数据读<br/>继续或改提议"]
  end
  subgraph L2["Harness:排序和记账"]
    H1{"结构、限额<br/>硬拒绝"}
    H2["登记意图和幂等键"]
    H3["回读核对<br/>写日志和成本"]
  end
  subgraph L3["企业后端:决定并执行"]
    B1{"放权级别、业务规则<br/>风险分级"}
    B2["执行处再查一次<br/>持凭证执行"]
  end
  subgraph L4["人:只决定不可逆的事"]
    P1["批准确切内容<br/>绑定哈希,会过期"]
  end
  subgraph L5["业务系统:效果发生的地方"]
    S1["状态改变"]
  end

  M1 --> H1
  H1 -->|"通过"| B1
  H1 -.->|"拒绝"| M2
  B1 -->|"允许"| H2
  B1 -->|"需批准"| P1
  B1 -.->|"拒绝"| M2
  P1 -->|"已批准"| H2
  H2 --> B2
  B2 --> S1
  S1 -->|"独立回读"| H3
  H3 --> M2
  M2 -->|"下一个动作"| M1
```

## 图 2 定义阶段活动图

对应图 2 的 CLARIFY、DECOMPOSE、REPLAN、ROUTE、DELEGATE。合约由代码按请求填,模型不参与。

```mermaid
flowchart TB
  IN(["受理完成"]) --> C["CLARIFY<br/>代码按请求填合约<br/>完成标准取任务类型配置<br/>假设取数据自己的声明"]
  C --> Q{"请求完整吗?"}
  Q -->|"完整;没给市场或持仓数时用策略默认值"| PIN["合约、计划第 1 版、任务状态<br/>在一个事务里写入<br/>合约定下后不改"]
  Q -->|"缺调仓日或资金、日期不合法<br/>市场越权、持仓数为 0"| ASK["问发起人<br/>状态改为等回答"]
  ASK -->|"答复"| C
  ASK -.->|"到期没答"| ESC(["转人工"])
  PIN --> D["DECOMPOSE<br/>按任务类型的计划模板排开步骤<br/>调仓:research、draft、orders<br/>只研究:research 一步<br/>合约允许时,不可逆的 R3 步骤可以跳过"]
  D --> GO(["进入执行循环"])
  GO --> RS["research 步骤<br/>RETRIEVE 只读调仓日已公开的数据<br/>DELEGATE 专家只拿授权市场的只读视图<br/>意见带引用存库,委员会汇总"]
  RS --> GT["闸门第 5 道管顺序<br/>写操作要等计划里这一步就绪<br/>被跳过的步骤不再接受"]
  GT -.-> RP{"REPLAN"}
  RP -->|"人否决或批准过期,且这一步可以跳过:<br/>存去掉这一步的计划新版本"| GO
  RP -.->|"上限用完"| LIM(["触上限,等负责人"])
  NO["未实现:<br/>ROUTE 按难度选模型<br/>结果超出合约时回到 CLARIFY<br/>计划里并行的步骤<br/>(专家读年报可以并发)"]
```

## 图 3a 闸门判定活动图

对应图 3 的 IDENTIFY、AUTHORIZE、APPROVE。每次调用,读也一样,按固定顺序过第 0 到 8 道检查。所有拒绝都发生在请求批准之前。

```mermaid
flowchart TB
  P(["提议的一次调用<br/>读和写都过闸门"]) --> G0{"0 工具在任务类型<br/>配置里?"}
  G0 -->|"否"| DENY
  G0 -->|"是"| G1{"1 任务在运行、没冻结<br/>没有未定论的动作?"}
  G1 -->|"否"| STOP(["停止<br/>不计拒绝次数"])
  G1 -->|"是"| G1B{"上限没用完?"}
  G1B -->|"否"| LIM(["转触上限<br/>等负责人,到期交付"])
  G1B -->|"是"| G2{"2 参数结构合法?"}
  G2 -->|"否"| DENY
  G2 -->|"是"| G3{"3 硬拒绝:R4<br/>或参数里有注入指令?"}
  G3 -->|"是"| DENY
  G3 -->|"否"| G4{"4 放权级别允许?"}
  G4 -->|"否"| DENY
  G4 -->|"是"| G5{"5 范围和业务规则<br/>对照库里的事实"}
  G5 -->|"不符"| DENY
  G5 -->|"符合"| G7A{"7a 这个幂等键<br/>已有动作?"}
  G7A -->|"已核对且内容相同"| REPLAY(["重放回执,不再发"])
  G7A -->|"内容不同"| DENY
  G7A -->|"已发出但没有结果"| STOP
  G7A -->|"没有,或上次没发出去"| RISK{"风险分级"}
  RISK -->|"R0、R1<br/>BOUNDED_AUTO 下的 R2"| G7
  RISK -->|"R3<br/>PER_ACTION_APPROVAL 下的 R2"| G6{"6 带着有效的批准?"}
  G6 -->|"没带批准"| ASK(["建批准请求<br/>任务转等批准"])
  G6 -->|"批准无效"| DENY
  G6 -->|"有效"| G7["7 一个事务:用掉批准<br/>动作登记为已发出,更新任务"]
  G7 -.->|"任务或批准刚被改过:重读重判,最多 3 次"| G0
  G7 --> G8(["8 凭闸门签发的凭证执行<br/>然后独立回读"])
  DENY(["拒绝<br/>原因回给提议方,计一次拒绝"])
```

各道查的内容:

- 第 4 道:`SHADOW` 不许任何写操作,`DRAFT_ONLY` 不许 R3。按角色的权限未实现。
- 第 5 道:
  - 读:只能读合约的调仓日、本任务市场范围内的证券。
  - 写:
    - 研究引用的记录都存在,而且在调仓日之前已公开;
    - 只持有专家审过、没被否决的股票;
    - 满足持仓数、总量、单只、行业和流动性上限;
    - 计划里这一步已就绪,而且没被跳过;
    - 这个任务还没下过单。
  - 下单:还要和库里的草稿逐项一致,而且服务持有券商凭证。
- 第 6 道:批准属于本任务,状态是已批准,没过期,内容哈希一致,批准人不是发起人也不是配置管理员。

## 图 3b 批准时序图

对应图 3 的 APPROVE。现在只有在流程内批准这一种;「在业务系统里批准」未实现。放权级别是 `PER_ACTION_APPROVAL` 时,草稿(R2)和下单(R3)都走这个流程。

```mermaid
sequenceDiagram
  autonumber
  participant M as 模型或固定规则
  participant H as Harness
  participant B as 闸门和存储
  actor A as 批准人
  participant C as 调用方
  participant S as 业务系统

  M->>H: 提议调用,含工具、对象、参数
  H->>B: 过闸门
  B->>B: 建批准记录:内容哈希、确切参数、过期时间
  B-->>H: 需要人批准,任务转等批准
  B-->>A: 事件流通知,收件箱显示确切参数、风险级、规则
  Note over H: 任务状态为等批准,进程可以退出
  A->>B: 批准。批准人不是发起人,也不是配置管理员
  B->>B: 任务回到运行中
  C->>H: POST /advance(服务带 --auto-advance 时由它自己推进)
  H->>B: 按批准的确切内容原样重过闸门,不再问模型
  B->>B: 一个事务:用掉批准,动作登记为已发出,更新任务
  B->>S: 执行
  S-->>B: 回执
  H->>S: 独立回读结果
  S-->>H: 当前状态
  H->>M: 结果作为数据返回
  opt 否决,或到期没人处理
    B-->>H: 这一步可以跳过:存计划新版本,回到运行中,只交付已完成的部分
    B-->>H: 这一步不能跳过:任务以被否决结束
  end
```

- 到期由后台记为 `EXPIRED`,按否决处理,从不当成批准。
- 任务结束时,它还没处理或没用掉的批准一起失效。
- 批准时不核对批准人的角色,和真实登录一起做。

## 图 4a 任务状态机

对应图 4 的 TRACK。导图给了待处理、运行中、等待批准、失败或完成;其余八个状态是补充的。

```mermaid
stateDiagram-v2
  state "排队 QUEUED" as QUEUED
  state "运行中 RUNNING" as RUNNING
  state "等回答 AWAITING_INPUT" as AWAITING_INPUT
  state "等批准 AWAITING_APPROVAL" as AWAITING_APPROVAL
  state "结果未知 OUTCOME_UNKNOWN" as OUTCOME_UNKNOWN
  state "触上限 LIMIT_REACHED" as LIMIT_REACHED
  state "验收中 VERIFYING" as VERIFYING
  state "待确认 SETTLING" as SETTLING
  state "已完成 COMPLETED" as COMPLETED
  state "已失败 FAILED" as FAILED
  state "转人工 HANDED_OFF" as HANDED_OFF
  state "被否决 DECLINED" as DECLINED
  state "已取消 CANCELLED" as CANCELLED

  [*] --> QUEUED: 受理,触发键没出现过
  QUEUED --> RUNNING: 开始定合约
  QUEUED --> FAILED: 迁移表允许,现在没有用例触发

  RUNNING --> AWAITING_INPUT: 向发起人提问
  AWAITING_INPUT --> RUNNING: 发起人答了
  AWAITING_INPUT --> HANDED_OFF: 到期没答

  RUNNING --> AWAITING_APPROVAL: 闸门要求人批准
  AWAITING_APPROVAL --> RUNNING: 批准,或否决后这一步可以跳过
  AWAITING_APPROVAL --> DECLINED: 否决或过期,且这一步不能跳过
  AWAITING_APPROVAL --> HANDED_OFF: 到期时找不到待批的请求

  RUNNING --> OUTCOME_UNKNOWN: 有后果的调用没有明确结果
  OUTCOME_UNKNOWN --> RUNNING: 按键查到确定状态
  OUTCOME_UNKNOWN --> HANDED_OFF: 对账查了一次,查不清

  RUNNING --> LIMIT_REACHED: 轮数、花费、时间或连续被拒用完
  LIMIT_REACHED --> RUNNING: 负责人加了额度
  LIMIT_REACHED --> VERIFYING: 负责人选择交付,或到期

  RUNNING --> VERIFYING: 计划走完,或模型声明完成
  VERIFYING --> RUNNING: 未达标,返工
  VERIFYING --> SETTLING: 达标或部分达标,已交付
  VERIFYING --> HANDED_OFF: 返工用完仍未达标
  VERIFYING --> FAILED: 迁移表允许,现在没有用例触发

  SETTLING --> COMPLETED: 发起人接受,或窗口期满
  SETTLING --> RUNNING: 被退回
  COMPLETED --> RUNNING: 事后发现不对,重开

  RUNNING --> FAILED: 迁移表允许,现在没有用例触发
  RUNNING --> HANDED_OFF: 命中转人工规则
  RUNNING --> CANCELLED: 发起人取消
  HANDED_OFF --> RUNNING: 接手人交回
```

图上没有全画出来的两条通则:

- 排队、运行中、等回答、等批准、结果未知、触上限、验收中、待确认,这 8 个状态都可以转人工。
- 除结果未知以外的 7 个都可以由发起人取消。结果未知要先对账,或由接手人记下结果。

再也出不去的只有已失败、被否决、已取消。已完成可以重开,转人工可以交回。

每个等待都有负责人、期限和到期动作,到期从不当成批准:

| 状态 | 等谁 | 默认期限 | 到期怎么办 |
|---|---|---|---|
| 等回答 | 发起人 | 48 小时 | 转人工 |
| 等批准 | 批准人角色 | 24 小时 | 按否决处理 |
| 触上限 | 升级负责人 | 4 小时 | 验收并交付已完成的部分 |
| 待确认 | 发起人 | 72 小时 | 按接受结案 |
| 转人工 | 升级负责人 | 4 小时 | 转给备用负责人,状态不变 |
| 结果未知 | 无 | 无 | 下一次推进或启动时对账 |

未实现:排队超时;任务终止时通知发起人。

## 图 4b 恢复活动图

对应图 4 的 RECOVER。服务每次启动都走这条路径;任务在运行中进入结果未知时,下一次推进也走同样的对账。

```mermaid
flowchart TB
  T(["服务启动"]) --> R1["找出所有已发出但没有结果的动作"]
  R1 --> R2{"有吗?"}
  R2 -->|"没有"| IDLE(["其余任务不动<br/>等下一次推进或到期处理"])
  R2 -->|"有"| R3["有未定论的动作时<br/>闸门第 1 道拦下这个任务的所有新动作"]
  ADV(["运行中进入结果未知<br/>下一次推进"]) --> R4
  R3 --> R4["到目标系统按幂等键查询"]
  R4 --> R5{"查到什么?"}
  R5 -->|"记录和发出的内容一致"| OK["动作记为已核对"]
  R5 -->|"没有记录"| RE["动作记为没发出,批准退回<br/>下次推进用同一个键重发"]
  R5 -.->|"记录对不上,只查一次"| ESC(["转人工<br/>已经在人手里的不重复转交"])
  ESC --> HUM["接手人查明后记下结果<br/>已发出并带回执,或没发出"]
  HUM --> BACK(["交回后继续,或由发起人取消<br/>验收时系统仍然自己向券商核对"])
  OK --> IDLE
  RE --> IDLE
```

没有后台续做:对账之后,任务等下一次推进。

## 图 5 场景时序图:研究加模拟下单

对应图 5 的四类工作。画的是本仓库实现的这条路径:研究一个股票池,写调仓草稿,人批准,模拟盘下单,回读核对。券商一侧只接模拟盘。

```mermaid
sequenceDiagram
  autonumber
  actor U as 发起人
  participant FE as 前端或脚本
  participant BE as 后端
  participant M as 模型
  participant MD as 行情和资料
  actor AP as 批准人
  participant BR as 模拟券商

  U->>FE: 提交调仓请求
  FE->>BE: POST /v1/tasks
  BE->>BE: 去重,建任务,定合约和计划
  opt 请求缺调仓日或资金
    BE-->>FE: 任务等回答,带要回答的问题
    U->>BE: POST /answer 补全
  end
  FE->>BE: POST /advance
  loop 研究,每个动作一轮
    M->>BE: 提议读行情(R0)或读公告(R1)
    BE->>MD: 闸门放行后,读调仓日已公开的数据
    MD-->>BE: 数据,带来源和日期
    BE-->>M: 结果标为数据
  end
  M->>BE: 提议草稿,带权重(R2)
  BE->>BE: 闸门查规则,建批准记录
  BE-->>AP: 收件箱显示确切参数、风险级、规则
  AP->>BE: 批准
  FE->>BE: POST /advance
  BE->>BE: 按批准的内容写草稿并回读
  M->>BE: 提议按已存的草稿下单(R3)
  BE-->>AP: 再建一条批准请求
  AP->>BE: 批准
  FE->>BE: POST /advance
  BE->>BR: 提交模拟订单,带幂等键
  BR-->>BE: 订单回执
  BE->>BR: 独立回读
  BR-->>BE: 已成交,逐笔与草稿一致
  M->>BE: 声明完成
  BE->>BE: VERIFY 逐条检查完成标准,DELIVER 生成交付清单
  BE-->>FE: 交付清单:完整度、缺口、权重
  U->>BE: POST /settle 接受,或 72 小时窗口期满
```

- 没配模型时,固定规则按计划给出同样的草稿和下单。它的研究由代码直接读数据,不经过闸门,所以没有读的动作记录。
- 一个任务只下一次单。下过单之后,新草稿和再次下单都会被闸门拒绝。
- 回读只认「已成交,而且逐笔和草稿一致」,其他情况都算结果未知。
- 收件箱不显示和现有持仓的差异:系统还不记持仓。

## 图 6 收尾与度量活动图

对应图 6 的 CALCULATE 和 FALSIFY,以及图 7 的 CLOSE。虚线表示向成本台账写数据的时点。

```mermaid
flowchart TB
  V{"VERIFY 结果验收<br/>代码逐条核对完成标准<br/>只读库、行情和券商"}
  V -->|"逐条达标,计划走完"| D["DELIVER<br/>完整交付,附清单<br/>只研究的任务附研究报告"]
  V -->|"逐条达标,但有步骤被否决跳过<br/>或因触上限停下"| DP["DELIVER<br/>部分交付,标出缺口"]
  V -.->|"未达标,返工次数没用完"| BACK(["回执行循环返工"])
  V -.->|"返工用完仍未达标"| HUMAN(["转人工"])
  D --> S{"SETTLE<br/>结果被确认?"}
  DP --> S
  S -->|"发起人接受,或窗口期满"| DONE(["已完成"])
  S -.->|"被退回"| BACK
  DONE -.->|"事后发现不对"| REOPEN(["重开<br/>再完成时只算一次"])

  subgraph LEDGER["成本台账,每个任务一份"]
    L1["接口和工具成本<br/>专家每只 3 美分,券商每次 1 美分,验收 1 美分<br/>模型每次回答按 token 单价或用时费率,向上取整到一分"]
    L2["人工分钟数<br/>现在只记验收时的复核时间"]
  end
  LOOP(["执行循环每一轮"]) -.-> L1
  V -.-> L1
  S -.-> L2

  LEDGER --> CALC["CALCULATE<br/>每个完成任务的成本 =<br/>已结束任务的全部成本 ÷ 完成的任务数"]
  CALC --> FAL{"FALSIFY<br/>更简单的形态<br/>够用吗?"}
  FAL -->|"够,且更便宜"| DOWN(["降一档形态"])
  FAL -->|"不够"| KEEP(["保持"])
  DONE --> ORG["ORGANIZE<br/>验收时写下一条经验,等人审核"]
  ORG -->|"别人审核通过"| RET["RETRIEVE<br/>给之后同类任务的模型<br/>当背景,不是指令"]
  ORG -.->|"不通过"| KEPT(["留着,不给任何任务看"])
```

- 验收只由代码做,没有独立的评分者。
- 部分交付的任务,发起人接受后也算完成。
- FALSIFY 用 `notebooks/scenarios.py` 做:同一组场景先跑固定规则,再跑模型。
- 提问、批准、加额度、交接花的人工时间还没有记进台账。审核经验花的时间记了。
- 经验的审核人不能是来源任务的发起人或配置管理员,一条经验只审一次。通过的只给审核之后才开始、研究日期不早于来源任务的同类任务,最多五条。经验的内容是系统按任务自己的记录写的(用了几轮、交付的缺口、闸门拒绝和验收打回的类别和次数),加上审核人补的话。

## 图 7 组件图

后端是一个 Rust 进程。闸门、记录和工具执行都在这个进程里;模型是可选的外部服务,只负责提议。

```mermaid
flowchart LR
  subgraph CLIENT["调用方"]
    UI["投研工作台 web/、脚本或笔记本<br/>serve --web 同源提供工作台"]
    CLI["命令行 trade<br/>serve、agent、backtest、research、data"]
  end
  subgraph SERVER["后端,Rust,一个进程"]
    API["api<br/>/v1 接口和事件流<br/>身份暂用 X-User-Id"]
    WF["workflow<br/>用例:受理、定义、推进、验收、交付"]
    AGENT["agent<br/>把模型的回复解析成一个提议"]
    GATE["gate<br/>闸门判定和执行顺序"]
    TOOLS["tools<br/>四个受控工具"]
    SWEEP["到期处理,每 30 秒<br/>启动时对账<br/>加 --auto-advance 时<br/>每 2 秒推进运行中的任务"]
    PURE["research 和 quant<br/>专家、委员会、因子、回测<br/>纯计算"]
    STORE["store<br/>唯一访问数据库的地方"]
  end
  DB[("SQLite 或 PostgreSQL")]
  MODEL["模型服务,可选<br/>OpenAI 兼容接口"]
  MD["时点行情<br/>fixtures/market.json<br/>或 trade data 建出的目录"]
  SRC["数据来源<br/>SEC EDGAR 年报、Yahoo 价格"]
  BR["模拟券商<br/>进程内"]

  UI <-->|"HTTP 和 SSE"| API
  CLI --> WF
  CLI -->|"data:取数并建目录"| SRC
  SRC -->|"按申报日期整理"| MD
  API --> WF
  SWEEP --> WF
  WF --> AGENT
  AGENT <-->|"对话;回一个 JSON 提议"| MODEL
  WF -->|"每次调用先过闸门"| GATE
  GATE -->|"放行,带凭证"| TOOLS
  WF --> PURE
  WF --> STORE
  GATE --> STORE
  STORE <--> DB
  TOOLS --> MD
  TOOLS --> BR
```

## 图 8 数据模型

对应图 1 的「业务状态记在模型之外」(1.5.2)和图 4 的记录。和 `migrations/` 下的三个脚本一致,字段只列关键的。

```mermaid
erDiagram
  TASK_TYPE ||--o{ TASK : "配置"
  TASK ||--o| CONTRACT : "合约,定一次"
  TASK ||--o{ PLAN : "版本"
  TASK ||--o{ TASK_EVENT : "时间线"
  TASK ||--o{ APPROVAL : "批准请求"
  TASK ||--o{ ACTION : "动作"
  APPROVAL ||--o| ACTION : "被用掉"
  TASK ||--o{ SECURITY_EVALUATION : "研究结论"
  TASK ||--o{ DRAFT : "草稿"
  TASK ||--o| DELIVERY : "交付"
  TASK ||--o| HANDOFF : "交接包"
  TASK ||--o{ COST : "成本"
  TASK ||--o{ CURATED_MEMORY : "经验"

  TASK_TYPE {
    string task_type PK
    string version PK
    json config_json "风险分级、计划模板、上限、等待期限"
  }
  TASK {
    string task_id PK
    string idempotency_trigger_key UK
    string task_type FK
    string config_version FK
    string requester_id
    string acting_principal
    json authorized_markets
    string state_code
    string state_detail
    string wait_owner
    int wait_deadline_epoch_s
    string wait_timeout_action
    int version
    int running_since_epoch_s
    int turns_used
    int spend_cents
    int granted_turns
    int granted_spend_cents
  }
  CONTRACT {
    string task_id PK
    json contract_json "目标、调仓日、范围、资金、完成标准、假设"
  }
  PLAN {
    string task_id PK
    int version PK
    json plan_json
    string reason
  }
  TASK_EVENT {
    string task_id PK
    int seq PK
    string kind
    string from_state
    string to_state
    int version
    string actor
    string ref_id
    string detail
  }
  APPROVAL {
    string approval_id PK
    string task_id FK
    string tool_name
    string payload_hash
    json args_json
    string status
    string approver_id
    int expires_at_epoch_s
  }
  ACTION {
    string idempotency_key PK
    string task_id FK
    string tool_name
    json args_json
    string payload_hash
    string approval_id
    string status
    string backend_receipt_id
    bool readback_verified
  }
  SECURITY_EVALUATION {
    string task_id PK
    string ticker PK
    bool hard_veto
    json decision_json "委员会结论和专家意见"
  }
  DRAFT {
    string draft_id PK
    string task_id FK
    string as_of_date
    json weights_json
  }
  DELIVERY {
    string task_id PK
    string completeness
    json manifest_json "逐条验收结果、缺口、权重;研究任务另有研究报告"
  }
  HANDOFF {
    string task_id PK
    string owner_id
    json package_json
  }
  COST {
    string cost_id PK
    string task_id FK
    string stage
    string category
    int amount_cents
    float human_minutes
  }
  CURATED_MEMORY {
    string memory_id PK
    string source_task_id FK
    string summary
    string status
  }
  AGENT_CALIBRATION {
    string agent_name PK
    float calibrated_confidence
  }
```

和导图里的设想不同的地方:

- 执行身份、授权范围和当前等待都是任务表里的列,没有单独的表。
- 时间线和审计是同一张表:每次状态变化、拒绝、批准决定、动作、成本,以及模型的每句话,都是一条事件。
- 逐条验收结果放在交付清单里。
- 批准挂在任务下,动作用掉它时记下批准编号。
- 合约每个任务一份,定下后不改,所以没有版本。
