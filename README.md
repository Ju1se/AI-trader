# AI-trader

价值投资研究和模拟盘执行的 Agent 系统。后端只用 Rust,只连模拟券商,不做真实交易。

- 设计来源:7 张导图,在 [`docs/导图/`](docs/导图/);参考资料在 [`docs/资料/`](docs/资料/)。
- 软件工程图:[`docs/diagrams.md`](docs/diagrams.md),11 张图,编号沿用导图。
- Rust 后端的写法、改进清单和进度:[`docs/rust-architecture.md`](docs/rust-architecture.md)。
- 前端联调:[`docs/api.md`](docs/api.md)。数据库:[`docs/database.md`](docs/database.md)。
- 投研工作台(浏览器里用的前端):[`web/`](web/),用法见下面「投研工作台」。

## 目录

| 路径 | 内容 |
|---|---|
| `crates/trade-core` | 类型、ID、任务状态机(图 4a)、步骤计划(图 2)、风险分级、合约、错误类型。无 IO |
| `crates/trade-quant` | 因子打分和否决;回测的记账:收益、成本、基准、误差范围、五个陷阱的清单。无 IO |
| `crates/trade-research` | 三个专家、投资委员会、年报的跨年对比。无 IO |
| `crates/trade-gate` | 闸门:纯函数 `decide`(图 3a)和执行顺序 `run`。只定义接口,无 IO |
| `crates/trade-store` | 唯一访问数据库的地方。SQLite 和 PostgreSQL 共用一套 SQL |
| `crates/trade-adapters` | 外部系统:时点行情(读 `fixtures/`)、模拟券商、OpenAI 兼容的模型接口;数据来源(SEC EDGAR 年报、Yahoo 价格)和整理规则 |
| `crates/trade-server` | 用例(图 0)、模型驱动的执行循环、受控的读写工具、`/v1` 接口和事件流、命令行;数据和评估工具:建数据目录、往前走的记录和对账、读法验证、标注、跨年对比 |
| `config/strategy.toml` | 策略参数:因子权重和阈值、三个专家的打分规则、委员会、仓位上限、回测。改了不用重新编译 |
| `config/task_types/` | 任务类型配置:工具的风险分级、步骤计划、上限、放权级别、等待期限。现在有两种:调仓,和只研究、不下单 |
| `fixtures/market.json` | 演示和测试用的时点数据 |
| `prompts/` | 给模型的说明:可用的工具和规则,按任务类型各一份(`<任务类型>.md`,没有的用 `agent.md`)。改了不用重新编译 |
| `migrations/` | 数据库结构 |
| `notebooks/` | Colab 笔记本 `colab.ipynb`;`scenarios.py` 跑失败场景 |
| `web/` | 投研工作台:Vite、React、TypeScript。只调 `/v1` 接口;构建后由 `trade serve --web web/dist` 和接口一起提供 |
| `docs/requirements.md` | 需求清单:要做到什么、做在哪里、怎么验证、还差什么 |
| `docs/rust-architecture.md` | 结构、写法约定,和每一轮的记录(第 8 节) |

## 常用命令

```bash
# 全部测试:单元、属性测试、和 Python 版的逐项比对、端到端、HTTP 接口
cargo test --workspace

# 一个任务从受理走到交付:不配模型时按固定规则,bob 批准两次,最后一行是 JSON 结果
cargo run -p trade-server --bin trade -- agent --approve-as approver_bob

# 回测:每个调仓日持有到下一个,和「全部股票等权」的基准比;输出汇总、五个陷阱的清单和逐期明细,
# 以及每个因子、桶和综合分单独的检验(signals:秩相关、五分组、硬否决的效果,按检验的个数校正)
cargo run -p trade-server --bin trade -- backtest
# 研究有没有用:只有量化筛选和量化加专家、委员会,在同样的日期上比较,并说明这个样本能看出多大的差别
cargo run -p trade-server --bin trade -- evaluate
# 只研究、不下单:跑一个研究任务,输出研究报告(结论、引用、数据缺口、未决假设)。都输出 JSON
cargo run -p trade-server --bin trade -- research --as-of 2026-02-10

# 启动接口,带联调接口,数据存在 trade.db
cargo run -p trade-server --bin trade -- serve --dev --db trade.db
```

接口默认在 `http://127.0.0.1:8000`,改用 `--addr`。不给 `--db` 时用内存数据库,进程退出数据就没了。

## 接入模型

模型只负责提议:每一轮提议一个工具调用,写操作都先过闸门,需要人批准的照样要人批准,结果和拒绝原因作为数据告诉模型。任何 OpenAI 兼容的接口都能用,例如本机的 Ollama:

```bash
ollama pull qwen2.5:7b-instruct
cargo run -p trade-server --bin trade -- agent --model-url http://127.0.0.1:11434/v1 --model qwen2.5:7b-instruct --approve-as approver_bob
```

`agent` 用模型跑一个任务并打印对话记录;`--approve-as` 让这个人自动批准,不给就停在第一次批准上。`serve` 加上 `--model-url` 和 `--model` 之后,`POST /v1/tasks/{id}/advance` 由模型驱动。`serve --auto-advance` 让服务自己推进运行中的任务,不用再调这个接口。也可以用环境变量 `AITRADER_MODEL_URL`、`AITRADER_MODEL`、`AITRADER_MODEL_API_KEY`。不配置模型时,按固定规则推进。

模型每次回答都记一笔成本,计进任务的花费上限和每个完成任务的成本:

- 托管的模型按 token 计:`AITRADER_MODEL_USD_PER_MTOK_IN` 和 `AITRADER_MODEL_USD_PER_MTOK_OUT`,每百万个输入、输出 token 多少美元;
- 自己跑的模型按用时计:`AITRADER_MODEL_USD_PER_HOUR`,每小时多少美元;
- 账本只记整分,每次回答向上取整到一分,所以记的数最多比实际多一分;都不设就记 0。

在 Google Colab 上用 GPU 和本地模型跑全程:打开 [`notebooks/colab.ipynb`](notebooks/colab.ipynb)。

## 用真实数据

`trade data` 建一个真实数据的目录:年报和季报来自 SEC EDGAR(真实的申报日期、首次披露的数值、10-K 原文),价格来自 Yahoo。所有命令加上 `--root` 就在这份数据上跑。

SEC 要求自动程序报上联系方式。先设置 `SEC_CONTACT`(姓名加邮箱),它只放进发给 sec.gov 的请求头,不打印、不缓存、不写进文件;没设置时不发请求:

```bash
export SEC_CONTACT="Your Name you@example.com"
```

```bash
cargo run -p trade-server --bin trade -- data --root /tmp/edgar
```

```bash
cargo run -p trade-server --bin trade -- backtest --root /tmp/edgar
```

- 默认 50 只非金融的大盘股、16 年历史,用 `--tickers A,B,C`、`--years N`、`--positions N` 改。10-K 原文默认取同样的年数,`--text-years N` 可以少取。目录把建它时要的这几项记在 `run.json` 的 `built_with` 里:对已有的目录再跑 `data` 或 `forward`,不写这些参数就沿用它自己的,不回到默认值;某只股票某天没取到,下次照样再要。
- 两个来源的回答都缓存在 `/tmp/edgar/raw` 下,重跑不重复请求。10-K 只存纯文本;公司数据、申报列表和价格会更新,加 `--refresh` 重新取。重新取不会先删任何东西:取到合格的新回答才替换旧的;取不到的照旧用旧的,并列在输出和 `run.json` 的 `not_refreshed` 里。其他日期区间的价格文件不动,对账和重建过去某一天都要用它们。这些价格文件不会自动清理:每个收盘日每只股票多一个,50 只股票、16 年的目录一天约 22 MB,一年约 5.5 GB,磁盘或 Google Drive 空间紧时要自己留意。
- 数据目录里的 `config/strategy.toml` 是仓库那份加上这份数据的调仓日期和持仓数,每次构建都重写。要长期改设置,改仓库里的那份。在目录里手改过的那份不会丢:下次构建时挪到旁边(`strategy.edited-<哈希>.toml`),输出的 `edited_strategy_kept_as` 写明放在哪里。上一次构建中途断掉、隔天再建时,也可能留下这样一份,提示里会说明。
- 数据截止到最近一个已经收盘的交易日(按 UTC 22 点之后算收盘,不查节假日),所以同一个交易日之内再跑不会重新取价格,跨过零点和周末也一样。`--as-of 日期` 把截止日定在更早的一天;这时价格仍然取到最近的收盘日再切掉后面的,这样截止日之后的拆股也算得对;截止日之后才提交的年报不收进来。
- 一只股票取不到时记下来,接着取别的;SEC 拒绝访问时整个停下。
- SEC 的代码表只认公司现在的注册主体。改组换过主体的公司(例如 Google 改为 Alphabet),之前的年报在旧主体名下:`trade-adapters` 里的 `PREDECESSORS` 表列出 GOOGL、DIS、MDT、XOM 的旧主体,新主体第一份 10-K 之前的年份从旧主体读,说明里写明旧主体的名字。表是手写的,加新公司时要查 EDGAR。
- 股数先看封面。用同一份年报的净利润除以基本每股收益,得到这份年报的每股收益所依据的股数;封面股数为 0,或者和它相差一半以上(多半是单位错了),就依次看资产负债表上的股数和全年平均股数,说明里写明哪个数没用、为什么。资产负债表上的股数按申报那天的股本算:季度末到申报之间有拆股时,报表里的股数已经按拆股后重述过。
- 两份年报之间用季报接着往下走:利润和现金流取到这个季度末为止的四个季度,余额取季度最后一天,从 SEC 受理后的第一个收盘起算;季报没写的项目沿用上一份年报的数,M-score 照旧按年报算。专家读的仍是最新一份年报。规则和量过的结果见 `docs/rust-architecture.md` 8.38。
- 一年内到期的债,公司有时全写在一个标签里,有时拆成三项;两种都读,`LongTermDebt` 里已经含的那部分不再加一次。
- 调仓日期、每只股票缺了什么、每个数是怎么来的、属于哪个行业组(Fama-French 5 大行业),写在 `/tmp/edgar/run.json` 里。
- 股票池是今天还在上市的公司,有幸存者偏差;数据里照实写明,回测的陷阱清单会列出来。
- 在数据目录上跑的每次 `backtest` 和 `evaluate` 都记进 `experiments.jsonl`,带数据和策略的哈希,输出里写明这是同一份数据上的第几次试验。
- `research` 不给 `--as-of` 时研究数据里的最后一个交易日,并把当天的选股和分数记进同一个文件(`kind` 是 `research`)。这些记录写在结果出来之前,以后和实际走势对账,是往前走的记录。每行还记下它依据什么:数据截止日、任务类型的版本、每个专家由谁读、有多少次阅读退回了关键词、纯量化筛选的选股和当时的全部候选公司、用时和成本。
- 模型只替量过的专家读:只研究的任务类型里 `reader_specialists = ["footnote_forensics"]`,另外两个专家照旧用关键词。不写这一项就是三个专家都由模型读。
- `trade track --root /tmp/edgar` 给台账里每条 `research` 记录对账:在 `config/strategy.toml` 的 `[track] horizons_days`(默认 30、90、180、365 天)到期后的第一个收盘日结算,算每份选股扣掉买入成本后的收益、相对 SPY 同两天的超额,以及模型读的和关键词读的选得不一样的那几只各自的收益。还没到期的写 `pending`,不填数;持仓里有哪只在起止两天缺价格,就点名,这一期不结算。用的是数据目录 `raw/` 里留着的日线,复权口径和回测一样。
- `trade forward --root /tmp/edgar` 一条命令跑完一期:把数据更新到最近一个已收盘的交易日(沿用目录自己的构建参数),研究这一天并记一行(这一天记过就不再记),再对账。只更新价格不需要 `SEC_CONTACT`;要找新年报得加 `--refresh`,那需要 `SEC_CONTACT`,没设时报错退出,存着的数据不动。输出的 `data` 里写明这次没取到的(`failed`)和没能重新取、沿用旧回答的(`not_refreshed`)。加了 `--reader-model`(要带 `--gold`,见下面「模型来当专家」)而模型服务不在时,读过的年报照样用缓存,没读过的退回关键词并记进这一行;之后模型能读了再跑一次,读得更多才会补记一行,对账时同一天只按最后一行算。

年报里没有标签的项目(毛利、营业利润、债务、利息等)不猜:这一行的 `not_stated` 会列出来,依赖它的因子对这家公司记在中间,不扣分也不否决。

在 Colab 上:笔记本第 6 节从 Colab 密钥 `SEC_CONTACT` 读联系方式,数据放在你的 Google Drive 上,换运行时后缓存还在。

## 模型来当专家

只研究、不下单的任务里,三个专家可以由模型来读年报原文:模型只说原文里写了哪些事项确有其事,每一条抄一句原句;代码核对原句确实在那份年报里,再按原来的公式算分、定否决。调仓任务永远用关键词。

模型要先在一个有标注的目录上量过,读完那里的全部年报,才能替专家读(图 7「只凭证据提高放权」):

```bash
cargo run -p trade-server --bin trade -- read-check --root /tmp/validation --reports 200 --specialist footnote_forensics --model-url http://127.0.0.1:11434/v1 --reader-model qwen3:8b
```

```bash
cargo run -p trade-server --bin trade -- research --root /tmp/edgar --model-url http://127.0.0.1:11434/v1 --reader-model qwen3:8b --gold /tmp/validation
```

- `--gold` 给量过的目录。每次先查两件事:那里存着的回答按标注过不过线;现在服务的模型答 16 道金题,是不是和量的时候一样好。两样都过,模型才读;连不上时只用以前读过的;没过的由关键词读,台账写明为什么。Ollama 说得出权重,同样的权重金题只答一次(见 `docs/rust-architecture.md` 8.37)。
- 报告里同时有模型读的和关键词读的两份结论(`baseline`),台账里两份选股并排;关键词报了、模型没报的负面事项列在未决假设里。
- 读过的回答存在数据目录的 `readings.jsonl`,同一份年报每个模型只读一次。
- 每个事项是什么意思、什么不算,写在 `config/strategy.toml` 的 `[specialists.meanings]` 里,提示词会带上;原句和事项名只比字母和数字,空格、标点和引号的写法不影响。
- 任务的花费或运行时间用完时,模型不再被问,剩下的由关键词读,报告里写明。
- 阅读的一方不是能调用的服务时(一个人,或者一个 agent),用 `--reader-replies 目录` 代替 `--model-url`:每个提示写成 `<键>.prompt.txt` 留在目录里,这次读取先等着;有人把回答写成同名的 `<键>.reply.json` 之后,再跑一次就会读进来,照样核对原句、进缓存。
- 模型服务能同时回答几个请求时(Ollama 设了 `OLLAMA_NUM_PARALLEL`,或者云端接口),加 `--reader-concurrency N` 一次发 N 个。读出的结果和一个一个读相同;N 不要超过服务能同时处理的路数,多出来的请求会在那边排队。
- 换模型之前先量:`trade read-check --root /tmp/edgar [--model-url ... --reader-model M]` 用关键词和模型各读 40 份年报,和 `fixtures/reading_labels.jsonl` 的人工标注比准确率和召回,并列出没标过的。
- 年报里没有发给专家的部分(审计报告、财务报表附注、各节截断之后的正文)按触发词搜过,搜到的段落存成这份年报的 `passages` 一节。它在研究里不计入、不引用;`trade read-check --passages` 单独量模型读这些段落读得准不准(只为 footnote_forensics,只读负面事项),过线之前不用。风险因素一节只搜 SEC 已经做了的事(formal order、Wells notice、收到传票);一节都没切出来的年报不出段落。
- 专家只读最新一份年报。最新财报对应的年报没有原文时,不拿更早的年报顶替,`data_gaps` 里记 `X:no_filing_text`。
- 年报的各节按「Item N.」标题切。一节都切不出来时,再按松写的标题找(编号后没有标点、「Item」被空格拆开);还没有,就按年报末尾的条目索引和页脚页码切(Intel、McDonald's、Honeywell 近年的年报没有 Item 标题)。按索引切时,标题不在索引所指的那一页上,这一节就不切。
- `read-check` 还能读别的公司的年报:`trade texts --root /tmp/validation --filings fixtures/validation_filings.jsonl` 只取清单上的 10-K(每份配同一家公司几年前后的一份作对照),不取价格和财务数字;然后 `trade read-check --root /tmp/validation --reports 200 --specialist footnote_forensics`。和 `trade data` 一样要先设 `SEC_CONTACT`。
- 标注有三条命令:`trade label-sheet --root DIR --sheet PATH` 把还没人判过的(记录,事项)写成一张表(不写是谁报出的),`trade label-enter --root DIR --sheet PATH --answers FILE --by 谁` 把答案写进 `fixtures/reading_labels.jsonl`(记下谁、什么时候、判的是哪段文本),`trade label-check --root DIR` 核对标注判过的文本有没有变。文本变了的标注在 `read-check` 里不再计分,并列在 `stale_labels` 里
- 跨年对比:`trade changes --root DIR --ticker T [--as-of DATE]` 拿一家公司最新一份年报和前一份比,列出业务、风险因素两节里新增的段落、删去的段落和改写过的句子。整节原文从数据目录缓存的全文里切;只换了数字的句子不算变化。不读模型,不联网。哪一节没切出来会照实列出

## 失败场景

`notebooks/scenarios.py` 通过接口跑两个成功案例(调仓,和只研究、不下单)和十三个对抗案例:人否决、批准过期、违反规则的要求(包括下完单再下一次)、资料里的提示注入、请求不完整、券商出错、运行超时后负责人加额度或没人管。每个场景按系统状态判定,并统计被拒、人否决、改正的次数和每个完成任务的成本。要在一个刚启动的服务上跑,先固定规则,再接模型,两边比较:

```bash
cargo run -p trade-server --bin trade -- serve --dev
python3 notebooks/scenarios.py
```

## 投研工作台

在浏览器里发起研究、看研究报告和每家公司的证据、验收、审核经验,不用命令行。现在只做投研:调仓、批准下单这些交易相关的页面先不做(后端还在调)。代码在 `web/`,只调 `/v1` 接口,写法照 Modern Web Guidance(见 `docs/rust-architecture.md` 8.33)。要 Node.js 22.18 或更新的版本。

先构建一次:

```bash
cd web && npm install && npm run build
```

然后由后端连同接口一起提供,一个地址就够:

```bash
cargo run -p trade-server --bin trade -- serve --dev --auto-advance --web web/dist --db trade.db
```

打开 <http://127.0.0.1:8000>。右上角选「我是谁」:开发期没有登录,服务按这里选的名字认人(发起人 `alice`,批准人 `bob`)。加 `--root` 指向真实数据目录(比如 `edgar-v5` 的一份副本)就研究真实的 50 家公司;不加时用仓库里的演示数据。

改前端时用 Vite 的开发服务器,改了马上看到。它把 `/v1` 和 `/health` 转给 `trade serve`(默认 `127.0.0.1:8000`,用环境变量 `AITRADER_API` 改):

```bash
cd web && npm run dev
```

检查:`npm run check`(类型)、`npm test`(纯函数的单元测试,用 Node 自带的测试工具,不加依赖)、`npm run build`。

## 用 PostgreSQL

默认用 SQLite。要在 PostgreSQL 上跑,先起本机数据库(要先打开 Docker):

```bash
docker compose up -d db
```

只想把测试跑一遍、不留数据的话,起一个用完即删的容器,用别的端口(下面用 55432,连接串里的端口跟着改):

```bash
docker run --rm -d --name aitrader-pgtest -e POSTGRES_USER=aitrader -e POSTGRES_PASSWORD=aitrader -p 127.0.0.1:55432:5432 postgres:16-alpine
```

然后把连接串交给服务,或者让存储层的测试在 PostgreSQL 上再跑一遍(每个测试建一个新库):

```bash
cargo run -p trade-server --bin trade -- serve --db postgres://aitrader:aitrader@localhost:5432/aitrader
TRADE_TEST_PG_URL=postgres://aitrader:aitrader@localhost:5432/postgres cargo test -p trade-store
```

## 安全约定

- 模型和专家只提议。模型提议的每一次调用都过闸门,读也一样:只能读合约日期、本任务市场范围内的数据(R0、R1),和写一样登记。没写进任务类型配置的工具直接拒绝,R4 永远拒绝,R3 必须由发起人和配置管理员以外的人批准确切内容,批准只能用一次、会过期。
- 只有专家审过、没被否决的股票能进组合。研究引用的记录不存在或当时还没公开时,草稿和下单都会被拦下。
- 一个任务只下一次单:下过单之后,不再接受新草稿或再次下单。
- 只研究的任务只能读:草稿和下单都不在它的任务类型配置里,提了也会被拒;它引用的申报必须来自策略指定的官方来源,核查员自己查每份申报的来源。
- 请求发出后出错,任务冻结为 `OUTCOME_UNKNOWN`,先向券商对账再决定;同一个幂等键不会下第二次单。对账也查不清时转给人,由接手人查明后记下结果。
- 轮数、花费、时间或连续被拒用完,任务停下等负责人:负责人加了额度才继续,没人管就只交付已完成的部分。发起人不能给自己的任务加额度。
- 券商凭证只在服务里,不交给专家或模型。
