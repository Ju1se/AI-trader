# 需求清单

整理于 2026-12-04,对应 main 的 `4875104`。这一份只回答四件事:系统现在要做到什么,做在哪里,怎么验证,还差什么。为什么这样定、过程中量过什么,记在 [`rust-architecture.md`](rust-architecture.md) 第 8 节;流程图在 [`diagrams.md`](diagrams.md);接口的细节在 [`api.md`](api.md)。需求变了先改这里。

状态:**已做**(有测试);**部分**(做了,但还没过验证,或只做了一部分);**没做**。

## 1. 目标和边界

最初的构想有三层:

1. **多智能体的价值投资研究**:量化筛选;三个专家读年报(护城河、管理层和资本配置、附注排雷);投资委员会定持仓;模拟下单。
2. **受控的流程**:合约、闸门、批准、独立验收。放权只看证据。
3. **干净的证据**:不用当时拿不到的数据,不事后挑参数;往前走的记录只追加。

边界:

- 只用模拟券商,不做真实交易。
- 本机单人使用:没有真实登录,不支持多实例。
- 后端只用 Rust。新的数据和评估工具也写进 crate;一次性的检查不进仓库。
- 数据库从 SQLite 起步,保持能换成 PostgreSQL。

## 2. 硬规则

| 规则 | 在哪里保证 | 怎么验证 |
|---|---|---|
| 研究和回测只看当天已经公开的数据 | `adapters/src/market.rs` 从 SEC 受理后的第一个收盘起取年报(`public_from`,见 8.35),按日期取财务和价格;`trade data --as-of` 切掉那天之后的 | `snapshots_show_only_what_was_public_on_the_day`、`a_report_counts_from_its_first_close`、`a_filing_counts_from_the_first_close_after_it_was_accepted`、`nothing_changes_when_the_future_is_cut_off`、`data_that_ends_in_the_past_holds_no_later_report` |
| 模型和专家只提议,每次调用都过闸门 | `trade-gate` 的 `decide` 和 `run`;业务规则在 `server/src/tools.rs` | `refusals_follow_diagram_3a_in_order` 等四个表驱动测试 |
| 写操作要别人批准确切内容,批准只用一次 | store 的批准表;`workflow.rs` 的 `decide_approval` | `approval_is_used_once_for_exactly_its_payload` |
| 一个任务只下一次单;请求发出后出错,先对账再定 | `tools.rs`;`workflow.rs` 的 `reconcile`、`recover` | `orders_are_placed_once_per_task`、`a_lost_reply_after_a_fill_is_reconciled_without_a_second_order`、`a_restart_settles_what_a_crash_left_in_flight` |
| 模型替专家读年报要有证据:读法在 `--gold` 的目录上量过、过了线,现在的权重答金题不比量的时候差;不够就由关键词读,台账写明为什么 | `server/src/gold.rs` 的 `gold_check`;`reader.rs` 的 `gated_by`;`main.rs` 的 `measured_on`、`cleared` | `a_model_reads_only_while_it_answers_the_gold_questions_as_it_was_measured`、`a_model_that_cannot_be_asked_is_used_for_what_it_read_before`、`a_model_nobody_measured_reads_for_nobody`、`a_reader_for_research_says_where_it_was_measured` |
| 只研究的任务不能写;只有不写东西的任务类型可以让模型读年报 | 任务类型配置和它的校验(`core/src/contracts.rs`) | `only_a_task_type_that_writes_nothing_may_read_with_a_model` |
| 年报原文是数据,不是指令;引用的记录必须存在、当时已公开、来自官方来源 | `UntrustedFiling`;`workflow.rs` 的 `verify` | `a_tampered_citation_stops_the_writes_and_goes_to_a_person` |
| 读一家公司只读最新一份官方年报;它没有原文时,不拿更早的顶替。专家、替专家读的模型、模型主 Agent 都一样 | `adapters/src/market.rs` 的 `official`;`workflow.rs` 的 `specialist_view` | `an_older_report_is_not_read_in_place_of_the_latest`、`research_does_not_read_last_years_report_for_this_years`、`the_model_is_not_shown_last_years_report_for_this_years` |
| 任务状态只按图 4a 的边走 | `core/src/state.rs` 的迁移表;store 带版本号的更新 | `transition_table_matches_diagram_4a_exactly`、`random_walks_keep_diagram_invariants` |
| 数据库是唯一的真相;SQL 两种库都能跑 | `trade-store`、`migrations/` | store 的测试(SQLite;PostgreSQL 16 手工跑过) |
| 依赖只朝下;core、quant、research、gate 不碰 IO | 各 crate 的 `Cargo.toml` | 编译本身 |
| 往前走的记录只追加,同一天只算一次;读不了的行报错,不跳过 | `jsonl.rs`;`evaluate.rs` 的 `record`;`forward.rs` 的 `ResearchLine`、`latest_line` | `a_day_is_recorded_once_every_reading_is_made`、`a_day_read_again_counts_once_from_the_later_line`、`jsonl.rs` 和 `forward.rs` 的单元测试 |
| 标注只追加,不为过线改真值;一条标注只对它判过的那段文本算数 | `server/src/labels.rs` | `a_sheet_lists_what_nobody_has_judged_and_what_was_judged_on_another_text` 和 `labels.rs` 的单元测试 |
| 数据目录里存下的东西不悄悄丢、不悄悄变:存着的回答只被合格的新回答替换,不先删;目录沿用自己的构建参数;手改过的策略文件挪到旁边留着 | `adapters/src/sec.rs` 的 `cached`、`dataset.rs` 的 `Sources`;`server/src/data.rs` 的 `carried_on`、`write_strategy` | `a_kept_answer_is_replaced_only_by_a_new_one`、`a_refresh_that_fails_leaves_what_was_kept_and_builds_from_it`、`a_folder_is_carried_on_with_what_it_was_built_with`、`a_strategy_changed_by_hand_is_kept_when_the_folder_is_built_again` |
| SEC 联系方式、模型密钥、券商凭证只在环境变量和服务里,不落盘、不进提交 | `main.rs` 从环境变量读;数据不写进仓库 | `data_is_never_written_into_the_repository` |
| 配置里的名字必须是有的:委员会成员、节名、释义、计划工具、验收条件;命令只接受它用得上的参数 | `config.rs`、`workflow.rs` 的 `Harness::new`、`main.rs` 的 `takes` | `a_misspelt_name_in_the_strategy_stops_it_loading`、`a_task_type_with_a_name_there_is_not_is_refused_at_start_up`、`main.rs` 的单元测试 |

## 3. 功能

### 3.1 受控的任务流程(图 0 到图 6)

| 需求 | 入口 | 代码 | 状态 |
|---|---|---|---|
| 受理,定合约或提问,排计划 | `POST /v1/tasks`、`trade agent` | `workflow.rs`、`core/src/plan.rs` | 已做 |
| 研究、写草稿、下单、核对、交付、验收、退回、重开、交回 | `/advance`、`/settle` 等 | `workflow.rs`、`tools.rs` | 已做 |
| 批准收件箱和批准 | `/v1/approvals` | `api.rs`、`workflow.rs`、store | 已做 |
| 轮数、花费、时间的上限;加额度;交付已完成的部分;到期处理 | `/limit`、每 30 秒的到期处理 | `workflow.rs` | 已做 |
| 出错后的恢复和对账;查不清时转人 | 启动时、`/resolve` | `workflow.rs` | 已做 |
| 模型当主 Agent,只提议;它读年报和专家走同一个视图 | `--model-url`、`--model` | `agent.rs` | 已做 |
| 人做完决定后自动推进 | `serve --auto-advance` | `api.rs` | 已做,默认不开 |
| 记分卡、实时事件流 | `/v1/metrics/scorecard`、`/v1/stream` | `api.rs`、store | 已做 |
| 经验的审核和复用(图 6) | `GET /v1/memories`、`POST /v1/memories/{id}/review` | `workflow.rs` 的 `review_memory`;`agent.rs` 的 `conversation`;store 的 `lessons` | 已做:别人审核,通过的给之后同类任务的模型当背景(只给审核之后开始、研究日期不更早的任务)。经验内容按任务自己的记录生成:交付的缺口、闸门拒绝和验收打回的类别和次数,加审核人的话 |
| 在业务系统里批准(图 3b)、真实登录和角色、OpenAPI、多实例 | 无 | 无 | 没做 |

### 3.2 研究

| 需求 | 入口 | 代码 | 状态 |
|---|---|---|---|
| 量化筛选:因子打分和否决 | `trade backtest`、研究任务 | `trade-quant/src/factors.rs` | 已做 |
| 三个专家按关键词读年报 | 研究任务 | `trade-research/src/lib.rs` | 已做 |
| 按专家选读法,用模型读年报 | `--reader-model` 加 `--gold`;任务类型的 `reader_specialists` | `server/src/reader.rs` | 部分:只有附注排雷验证过(qwen3.8:27b,会否决事项的准确率 0.97,召回 60/63,关键词 52/63);另外两个专家还用关键词 |
| 读年报其余部分里搜到的段落 | `read-check --passages` | `adapters/src/sec.rs` 的 `passages`、`reader.rs` | 部分:研究里不计入,等第六张表 93 行标注和一次 L4 过线 |
| 投资委员会和组合 | 研究任务 | `trade-research/src/committee.rs` | 已做 |
| 研究报告:结论、引用、数据缺口、未决假设 | `trade research` | `workflow.rs`、`trade-research` | 已做 |

### 3.3 数据

| 需求 | 入口 | 代码 | 状态 |
|---|---|---|---|
| 从 SEC 年报、季报和 Yahoo 价格建数据目录;缓存一切回答;目录记住自己的构建参数;`--refresh` 取到新的才替换旧的 | `trade data` | `server/src/data.rs`、`adapters/src/dataset.rs`、`sec.rs`、`yahoo.rs` | 已做 |
| 两份年报之间用季报接着往下走:流量取四个季度,余额取季度末,都用首次披露的数 | 建数据时 | `sec.rs` 的 `trailing`、`dataset.rs` 的 `quarters` | 已做(8.38):`edgar-v5` 的副本上 2,348 份;`edgar-v5` 本身还没按它重建 |
| 只取清单上的年报文本,用来验证读法 | `trade texts` | `data.rs` | 已做 |
| 把年报切成业务、风险因素、法律诉讼、管理层讨论、内控五节 | 建数据时 | `sec.rs` | 已做:`edgar-v5` 的 799 份年报里,业务一节还缺 9 份,风险因素缺 4 份 |
| 风险因素里 SEC 了结的事项,别处没写时才取 | 建数据时 | `sec.rs` | 已做 |

### 3.4 证据

| 需求 | 入口 | 代码 | 状态 |
|---|---|---|---|
| 时点回测,列出回测陷阱 | `trade backtest` | `trade-quant/src/backtest.rs` | 已做 |
| 单信号检验(研究蓝图的第一层):每个因子、桶和综合分单独和下期收益比,看秩相关、五分组、前后两半是否同向、硬否决有没有避开差的;一次检验的个数按 Bonferroni 校正 | `trade backtest` 的 `signals` | `trade-quant/src/signals.rs` | 已做。在 `edgar-v5` 上:没有信号超出偶然,两个只「有迹象」(8.34) |
| 只用量化筛选和加上专家、委员会,在同样日期上比 | `trade evaluate` | `server/src/evaluate.rs` | 已做 |
| 往前走的记录:每期研究一次,记进台账 | `trade research --root`、`trade forward` | `forward.rs`;`main.rs` 的 `forward`;`evaluate.rs` 的 `record` | 已做:`edgar-v5` 台账 3 行 |
| 对账:到期的记录算收益,和基准比 | `trade track` | `server/src/track.rs` | 已做;第一个期限 12 月 27 日到期 |
| 定时自动跑 | 无 | 无 | 没做,要你点头 |

### 3.5 读法的验证

| 需求 | 入口 | 代码 | 状态 |
|---|---|---|---|
| 关键词和模型对着标注比准确率和召回 | `trade read-check` | `server/src/readcheck.rs` | 已做 |
| 抽查金题:模型替专家读之前先过两道关(图 7 PREPARE「只凭证据提高放权」) | `research`、`forward`、`serve` 的 `--gold DIR` | `server/src/gold.rs` | 已做(8.37);真的模型还没答过,等下一次 L4 |
| 出盲表、写回答案、核对标注判过的文本 | `trade label-sheet`、`label-enter`、`label-check` | `server/src/labels.rs` | 已做;标注 243 行 |
| 验证护城河、管理层两个专家 | 无 | 无 | 没做:要 100 到 150 行标注和约一小时 GPU |

### 3.6 单股深度研究(PR 3b)

| 需求 | 入口 | 代码 | 状态 |
|---|---|---|---|
| 跨年对比:业务、风险因素两节新增、删去、改写的句子 | `trade changes` | `trade-research/src/changes.rs`、`server/src/changes.rs` | 已做第一版;页脚混进句子,还没去 |
| 十年财务序列 | 无 | 无 | 没做 |
| 证据汇总 | 无 | 无 | 没做 |

### 3.7 给前端的接口(PR 4)

经验审核的两个接口已做(见 3.1)。`/health` 说明联调接口和自动推进开没开,任务类型带配置管理员(工作台要用,见 3.8)。标注接口、引文在原文里的位置、公司快照、OpenAPI:都没做。

### 3.8 投研工作台(前端)

浏览器里用的前端,在 `web/`(Vite、React、TypeScript),只调 `/v1` 接口;`trade serve --web web/dist` 和接口一起提供。**现在只做投研**:调仓、批准、下单、和券商对账这些交易相关的页面先不做(用户 12 月 9 日定的,后端还在调);接口照旧都在。写法照 Modern Web Guidance,对照结果见 8.33。

研究报告按图 5 RESEARCH 的五步排,另加研究蓝图(`docs/资料/deep-research-report.md`)要的复核队列和数据说明,和图 6 的 FALSIFY、CALCULATE。

| 需求 | 出处 | 页面 | 代码 | 状态 |
|---|---|---|---|---|
| 发起研究,缺的东西由任务停下来问 | 图 2 CLARIFY | 新建研究、任务页的「下一步」 | `pages/NewTask.tsx`、`components/RequestFields.tsx`、`TaskActions.tsx` | 已做 |
| 研究任务列表按状态筛选,实时更新;研究的单位成本 | 图 6 CALCULATE | 研究任务 | `pages/TaskList.tsx`、`state/changes.ts` | 已做 |
| 从筛选到结论的漏斗:打分、量化否决、专家审读、否决、要人复核、选中 | 蓝图「先筛后研」 | 任务页 | `components/Research.tsx`、`research.ts` 的 `funnel` | 已做 |
| ① 范围和来源规则 ② 专家分工 ③ 专家证据(公司 × 专家的分数矩阵)④ 综合与引用核对 ⑤ 缺口和未决假设 | 图 5 RESEARCH | 任务页 | `components/Research.tsx`、`research.ts` | 已做 |
| 单股证据:三位专家各自的分数、把握、否决、缺失、过期、证据、引用、假设 | 蓝图的消息协议 | 单股页 | `pages/Company.tsx` | 已做 |
| 要人复核的队列:分歧大的、没人核对过的否决,选中的排前面 | 蓝图 review_queue | 任务页 ⑤ | `research.ts` 的 `reviewQueue` | 已做(只看,不能在页面上记复核结果) |
| 更简单的做法够不够:只按量化分排序选谁,和委员会比;关键词读法和模型读法比 | 图 6 FALSIFY | 任务页「检验」 | `research.ts` 的 `quantAgainstCommittee` | 已做(只比选了谁,收益要等往前走的记录) |
| 回测陷阱核对:按数据声明和验收结果说五个陷阱 | `docs/资料` 的练习 | 任务页「陷阱」 | `research.ts` 的 `pitfalls` | 已做 |
| 验收、退回、重开、取消、加额度、交回 | 图 4、图 6 | 任务页 | `components/TaskActions.tsx` | 已做 |
| 审核经验 | 图 6 ORGANIZE | 收件箱 | `components/Lesson.tsx`、`inbox.ts` | 已做 |
| 往前走的记录看板、十年财务序列、跨年对比、标注队列 | 图 6 FALSIFY、PR 3b | 无 | 无 | 没做:要先给后端加接口 |

验证:`web` 的 23 个单元测试(收件箱、路径、格式、缺口的说法、漏斗、矩阵、复核队列、量化对照、陷阱)、类型检查;服务端的 `web.rs` 三个测试和接口测试 `the_workbench_is_served_beside_the_api_and_hides_none_of_it`、`tasks_and_the_scorecard_can_be_asked_for_one_task_type`;在浏览器里用真实数据的副本走过一遍(8.32、8.33)。页面本身没有自动化测试。

## 4. 命令一览

| 命令 | 做什么 | 代码 | 测试 |
|---|---|---|---|
| `serve` | HTTP 接口、到期处理、可选自动推进 | `main.rs`、`api.rs` | `tests/api.rs` |
| `agent` | 命令行里跑一个调仓任务 | `main.rs`、`workflow.rs` | `tests/agent.rs`、`tests/workflow.rs` |
| `backtest` | 时点回测 | `main.rs`、`trade-quant` | `backtest.rs` 的单元测试、`tests/parity.rs` |
| `evaluate` | 量化筛选和委员会对比 | `evaluate.rs` | `tests/data.rs` |
| `research` | 只研究的任务,写一行台账 | `forward.rs`、`workflow.rs` | 任务流程有测试;台账那一行的类型和读写有测试;金题有端到端测试(`tests/gold.rs`) |
| `track` | 对账 | `track.rs` | `track.rs` 的单元测试 |
| `read-check` | 量读法 | `readcheck.rs` | `tests/reader.rs` |
| `data` | 建数据目录 | `data.rs` | `tests/data.rs`、`data.rs` 的单元测试 |
| `forward` | 数据、研究、对账一次做完 | `main.rs` | 「同一天只记一次」有测试;串起三步的代码没有 |
| `texts` | 只取清单上的年报文本 | `data.rs` | `data.rs` 的单元测试 |
| `label-sheet`、`label-enter`、`label-check` | 标注 | `labels.rs` | `tests/reader.rs`、`labels.rs` 的单元测试 |
| `changes` | 跨年对比 | `changes.rs` | 两个 `changes.rs` 的单元测试 |

## 5. 已知的缺口和有意留着的

流程上(见 8.8,仍然成立):

- 退回和重开之后什么也不重做,会原样再交付一次;发起人退回的理由不给模型看。
- 成本口径:不设价格时模型调用记 0;人工时间只记验收时的复核;只交付了草稿的任务,发起人接受后也算完成。
- 请求里的明确要求和硬规则冲突时,不问发起人,也不写进缺口。
- 批准时不核对批准人的角色;排队没有超时;没有用例把任务判为已失败;固定规则的研究读取不过闸门。
- 等回答的任务不返回原始请求,回答要整份重交;工作台只能在建任务的浏览器里替人填回(8.32)。

数据和研究上:

- 段落的读法没过线之前,研究不看附注和审计报告里的否决事项。金题也只查小节的读法。
- 服务不说自己用的是哪份权重时(Ollama 以外的接口),同名的模型换了也看不出来,只能按名字信。
- 跨年对比只比最近两份,不判断哪段重要,不进研究报告。
- Yahoo 把分拆也当成拆股:跨过分拆比较的股数会错,净发股这个因子会受影响(雅培 2013 年分出艾伯维,看上去像回购了一半股票)。
- 季报的原文不读,专家看的还是年报。
- 往前走的记录给不出「模型有没有避雷价值」的结论,至少要攒很久(8.15 第 4 条)。

整理中发现、会改变结果、等用户定的(见 8.28):

这两条(Beneish M-score 用占位数、关键词的否定规则在 "U.S." 这类缩写处断句)都已在方法考题里按标准答案改了,也量过(8.35、8.36)。

方法考题里还缺的(见 `docs/method-exam.md`):

- 股票池是今天的 50 家大公司:要有包含退市公司的历史股票池和它们的价格,数据来源要用户定。

同一批里已经修了的三个:`trade data --refresh` 先删后取;`trade forward` 不沿用数据目录的构建参数、悄悄覆盖手改过的 `strategy.toml`(都见 8.29);模型主 Agent 的 `read_filings` 没走"只读最新一份官方年报"的规则(见 8.30)。

有意留着的(见 8.8):闸门的内存账本和它的测试;`hand-back`、`evaluations` 两个接口;数据库里写了、还没读的审计列。

## 6. 接下来的顺序

1. 等标注:第六张表的 93 行(还有第 89 行、第 121 到 130 行);写回后跑一次 L4,开一个标注和打分的 PR,再定研究要不要看段落。
2. 验证护城河、管理层两个专家(也要标注和 GPU)。
3. PR 3b 的其余部分:十年财务序列、证据汇总。
4. PR 4:给前端的接口。
5. 数据的候选:按月调仓,加上逐年的秩相关(动量是按月看的信号);内部人买卖(要联网取 SEC 数据)。
6. 工作台第二版,候选:单股证据页(跟着第 3 条)、往前走的记录看板、把退回的理由交给任务(现在退回只会原样再交付一次)。

下一次开 L4 时,`forward` 会先让模型答 16 道金题,再读还没读过的四家(CMCSA、COP、MSFT、VZ),一共 20 次回答,约 11 分钟(8.37)。`edgar-v5` 按季报重建以后是五家(CMCSA、COP、MSFT、SLB、VZ),21 次回答,约 12 分钟(8.38)。

放行的关口,现在不做:通缩夏普和 Fama-French 归因(考题 1.13 的风格归因也在这里)。它们只会把看起来好的结论往下调,而现在没有一个结论超出偶然,做了也不改变任何决定(用户 12 月 9 日按八张图问过)。等第一次有超出偶然的结果、又要据此加复杂度或放权时,先过这两道。
