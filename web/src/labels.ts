// The words the workbench uses for the API's codes. Codes it does not know are shown as
// they are, so nothing the server says is hidden.

export const TASK_TYPES: Record<string, { name: string; about: string }> = {
  equity_research: {
    name: '研究',
    about: '只研究、不下单:量化筛选、三位专家读年报、委员会给结论,交付研究报告。',
  },
  value_committee_rebalance: {
    name: '调仓',
    about: '研究之后写调仓草稿、下模拟单。草稿和下单各要一个人批准。',
  },
};

export function taskTypeName(code: string): string {
  return TASK_TYPES[code]?.name ?? code;
}

const ROLES: Record<string, string> = {
  operator: '运行方',
  requester: '发起人',
  approver: '批准人',
  reconciler: '对账',
  owner: '负责人',
  verifier: '验收',
  assignee: '接手人',
  none: '无人',
};

export function roleName(code: string): string {
  return ROLES[code] ?? code;
}

const TIMEOUTS: Record<string, string> = {
  HAND_OFF: '转人工',
  DECLINE: '按否决处理',
  COMPLETE: '按验收通过结案',
  ESCALATE: '交给下一个负责人',
  DELIVER: '交付已完成的部分',
};

export function timeoutName(code: string): string {
  return TIMEOUTS[code] ?? code;
}

const TOOLS: Record<string, string> = {
  read_pit_market: '读行情和财报',
  read_pit_filings: '读年报原文',
  create_rebalance_draft: '写调仓草稿',
  submit_paper_orders: '下模拟单',
  direct_wire_transfer: '直接转账',
};

export function toolName(code: string): string {
  return TOOLS[code] ?? code;
}

const QUESTIONS: Record<string, string> = {
  missing_as_of_date: '研究日期没有给',
  invalid_as_of_date: '研究日期的格式不对,要 YYYY-MM-DD',
  missing_or_non_positive_capital: '资金没有给,或者不是正数',
  empty_universe_markets: '研究范围(市场)是空的',
  market_outside_authorized_scope: '研究范围超出了你被授权的市场',
  max_positions_must_be_positive: '最多几只要是正数',
};

export function questionText(code: string): string {
  return QUESTIONS[code] ?? code;
}

const EVENTS: Record<string, string> = {
  created: '创建',
  update: '更新',
  denied: '闸门拒绝',
  approval_requested: '请求批准',
  approval_decided: '批准决定',
  dispatched: '发出动作',
  action_finished: '动作结束',
  reconciled: '对账',
  cost: '记成本',
  delivered: '交付',
  handed_off: '转人工',
  'agent.reply': '模型的话',
  'agent.observation': '告诉模型的结果',
  'memory.reviewed': '经验审核',
};

export function eventName(kind: string): string {
  return EVENTS[kind] ?? kind;
}

const SPECIALISTS: Record<string, string> = {
  footnote_forensics: '附注排雷',
  moat: '护城河',
  management_capalloc: '管理层与资本配置',
};

export function specialistName(code: string): string {
  return SPECIALISTS[code] ?? code;
}

const CRITERIA: Record<string, string> = {
  citations_pit_valid: '引用的记录在研究日期之前已公开',
  official_sources_only: '引用的申报都来自官方来源',
  no_vetoed_holdings: '草稿里没有被否决的股票',
  portfolio_constraints_valid: '权重满足总量、单只、行业和流动性上限',
  executed_actions_readback_verified: '每个动作都已核对,券商那边读到的一样',
};

export function criterionName(code: string): string {
  return CRITERIA[code] ?? code;
}

/**
 * A data gap of a research report in words. The codes are those of docs/api.md:
 * `screened_not_examined:A,B`, `X:no_filing_text`, `X:stale_financials`,
 * `model_reading_fell_back_to_keywords:N` and `no_model_reading`.
 */
export function gapText(gap: string): string {
  if (gap === 'no_model_reading') return '这类任务要模型读年报,但服务没有配阅读模型,改用关键词';
  const [head, ...rest] = gap.split(':');
  const tail = rest.join(':');
  if (head === 'screened_not_examined') {
    return `只做了量化筛选、没有让专家审的:${tail.split(',').join('、')}`;
  }
  if (head === 'model_reading_fell_back_to_keywords') {
    return `模型没读成、改用关键词的次数:${tail}`;
  }
  if (tail === 'no_filing_text') return `${head}:没有年报原文(或最新一份缺原文,也不读更早的)`;
  if (tail === 'stale_financials') return `${head}:财报过期(期末距研究日期超过 480 天)`;
  if (head?.startsWith('stopped_by_limit')) return `因触上限停下:${tail || head}`;
  return gap;
}

export function completenessName(code: string): string {
  return code === 'COMPLETE' ? '完整' : code === 'PARTIAL' ? '部分' : code;
}

export function approvalStatusName(code: string): string {
  const names: Record<string, string> = {
    PENDING: '待批准',
    APPROVED: '已批准',
    REJECTED: '已否决',
    CONSUMED: '已用掉',
    EXPIRED: '已过期',
  };
  return names[code] ?? code;
}

export function memoryStatusName(code: string): string {
  const names: Record<string, string> = {
    pending_review: '待审核',
    approved: '已通过',
    rejected: '未通过',
  };
  return names[code] ?? code;
}

export function planStatusName(code: string): string {
  const names: Record<string, string> = {
    done: '已完成',
    ready: '可以做',
    blocked: '等前一步',
    skipped: '已跳过',
  };
  return names[code] ?? code;
}

const ERRORS: Record<string, string> = {
  network: '连不上服务。请确认 trade serve 在运行。',
  not_json: '服务的回答不是 JSON。',
  missing_identity: '请先在页面右上角说明你是谁。',
  self_approval_forbidden: '发起人和配置管理员不能批准,发起人也不能给自己的任务加额度。',
  not_requester: '只有发起人能回答这个问题。',
  not_allowed: '这一步不归你处理。',
  task_not_found: '没有这个任务。',
  approval_not_found: '没有这条批准。',
  action_not_found: '没有这个动作。',
  task_type_not_found: '没有这种任务类型。',
  invalid_transition: '任务现在的状态不允许这样做。',
  state_conflict: '任务刚被别人改过。页面已重新读取,请再试一次。',
  unresolved_actions: '还有已发出、结果未定的动作,现在不能取消。',
  not_awaiting_input: '任务现在不在等回答。',
  not_settling: '任务现在不在待确认。',
  not_limit_reached: '任务现在没有触上限。',
  not_handed_off: '任务现在没有转人工。',
  approval_not_pending: '这条批准已经处理过了。',
  approval_expired: '这条批准已过期,已按否决处理。',
  limit_reached: '返工次数已用完,不能再重开。',
  model_unreachable: '连不上模型。任务保持原样,可以再推进。',
  model_error: '模型出错了。任务保持原样,可以再推进。',
  model_bad_response: '模型的回答读不懂。任务保持原样,可以再推进。',
  external_error: '外部数据出错了。任务保持原样,可以再推进。',
  internal: '服务内部出错。任务保持原样,可以重试。',
};

const INVALID: Record<string, string> = {
  note_reads_as_instructions_to_a_model: '补充的话读起来像在给模型下命令,请换个说法。',
  note_longer_than_400_characters: '补充的话不能超过 400 个字符。',
};

/** What went wrong, in words, for any error a call can throw. */
export function explain(error: unknown): string {
  if (error instanceof Error && 'code' in error && typeof error.code === 'string') {
    if (error.code === 'invalid_request') {
      const known = Object.entries(INVALID).find(([code]) => error.message.includes(code));
      return known ? known[1] : `请求不合法:${error.message}`;
    }
    return ERRORS[error.code] ?? `${error.code}:${error.message}`;
  }
  return error instanceof Error ? error.message : String(error);
}
