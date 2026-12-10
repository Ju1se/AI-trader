import assert from 'node:assert/strict';
import { test } from 'node:test';
import { explain, gapText, questionText, taskTypeName } from './labels.ts';

test('each data gap a report names is said in words, and an unknown one as it is', () => {
  assert.equal(gapText('screened_not_examined:AAPL,MSFT'), '只做了量化筛选、没有让专家审的:AAPL、MSFT');
  assert.equal(gapText('INTC:no_filing_text'), 'INTC:没有年报原文(或最新一份缺原文,也不读更早的)');
  assert.equal(gapText('KO:stale_financials'), 'KO:财报过期(期末距研究日期超过 480 天)');
  assert.equal(gapText('model_reading_fell_back_to_keywords:3'), '模型没读成、改用关键词的次数:3');
  assert.match(gapText('no_model_reading'), /没有配阅读模型/);
  assert.equal(gapText('something_new:X'), 'something_new:X');
});

test('codes the workbench does not know are shown as they are', () => {
  assert.equal(taskTypeName('equity_research'), '研究');
  assert.equal(taskTypeName('future_type'), 'future_type');
  assert.equal(questionText('missing_as_of_date'), '研究日期没有给');
  assert.equal(questionText('new_question'), 'new_question');
});

class Failure extends Error {
  readonly code: string;
  constructor(code: string, message: string) {
    super(message);
    this.code = code;
  }
}

test('an error of the API is explained by its code, a rejected note by what it broke', () => {
  assert.match(explain(new Failure('self_approval_forbidden', 'refused')), /不能批准/);
  assert.match(
    explain(new Failure('invalid_request', 'note_longer_than_400_characters')),
    /400 个字符/,
  );
  assert.equal(explain(new Failure('invalid_request', 'goal is empty')), '请求不合法:goal is empty');
  assert.equal(explain(new Failure('brand_new', 'details')), 'brand_new:details');
  assert.equal(explain(new Error('plain')), 'plain');
});
