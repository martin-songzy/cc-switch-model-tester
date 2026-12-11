<script lang="ts">
  import { onMount } from 'svelte';
  import ModelCopyMenu, { modelMenu, type CopyMenu } from './ModelCopyMenu.svelte';
  import { sortRows, toggleSort, type SortState, type SortValue } from '../lib/tableSort';
  import { historyAttempts, historyClear, historyDeleteRun, historyRuns } from '../lib/api';
  import type { HistoryAttempt, HistoryRun } from '../lib/types';

  let runs = $state<HistoryRun[]>([]);
  let errorMsg = $state('');
  let loading = $state(false);
  /** 分类过滤：全部 / claude / codex / pi */
  let appFilter = $state<'all' | string>('all');

  const APP_LABELS: Record<string, string> = {
    claude: 'Claude Code',
    codex: 'Codex',
    pi: 'Pi agent',
  };

  let runSort = $state<SortState>(null);
  let attemptSort = $state<SortState>(null);
  let copyMenu = $state<CopyMenu | null>(null);

  const runColumns = [
    ['startedAt', '开始时间'], ['appType', '分类'], ['status', '状态'],
    ['completedAttempts', '完成 / 总数'], ['passed', '通过'], ['failed', '失败'], ['passRate', '通过率'],
  ];
  const attemptColumns = [
    ['providerName', '供应商'], ['modelId', '模型'], ['credentialHint', 'API Key'],
    ['endpointDisplay', '端点'], ['protocol', '协议'], ['status', '结果'],
    ['httpStatus', 'HTTP'], ['totalLatencyMs', '耗时'], ['testedAt', '时间'], ['summary', '摘要 / 错误'],
  ];

  const filteredRuns = $derived(sortRows(
    appFilter === 'all' ? runs : runs.filter((r) => r.appType === appFilter),
    runSort, runSortValue,
  ));
  const presentApps = $derived([...new Set(runs.map((r) => r.appType).filter(Boolean))]);

  // 当前查看的轮次（null = 列表视图）
  let openRun = $state<HistoryRun | null>(null);
  let attempts = $state<HistoryAttempt[]>([]);
  let detailRow = $state<HistoryAttempt | null>(null);
  const sortedAttempts = $derived(sortRows(attempts, attemptSort, attemptSortValue));

  function runSortValue(row: HistoryRun, key: string): SortValue {
    if (key === 'passRate') return hasPassRate(row) ? row.passed / row.totalAttempts : null;
    if (key === 'appType') return APP_LABELS[row.appType] ?? row.appType;
    if (key === 'status') return statusLabel(row.status);
    return row[key as keyof HistoryRun];
  }

  function attemptSortValue(row: HistoryAttempt, key: string): SortValue {
    if (key === 'summary') return row.errorSummary || row.responseSummary;
    if (key === 'modelId') return row.modelDisplayName || row.modelId;
    if (key === 'status') return row.status === 'success' ? '通过' : categoryLabel(row.category);
    const value = row[key as keyof HistoryAttempt];
    return typeof value === 'string' || typeof value === 'number' ? value : null;
  }

  function sortDirection(sort: SortState, key: string) {
    return sort?.key === key ? (sort.dir === 1 ? 'ascending' : 'descending') : 'none';
  }

  function fmtTime(ts: number | null): string {
    if (!ts) return '—';
    return new Date(ts * 1000).toLocaleString('zh-CN', { hour12: false });
  }

  function fmtMs(ms: number | null): string {
    if (ms == null) return '—';
    return ms >= 1000 ? `${(ms / 1000).toFixed(1)}s` : `${ms}ms`;
  }

  function statusLabel(s: string): string {
    if (s === 'running') return '进行中';
    if (s === 'completed') return '已完成';
    if (s === 'cancelled') return '已取消';
    if (s === 'failed') return '异常';
    return s;
  }

  function categoryLabel(c: string): string {
    const map: Record<string, string> = {
      passed: '通过',
      cancelled: '已取消',
      network_error: '网络错误',
      auth_error: '鉴权失败',
      http_error: 'HTTP错误',
      negative_rule: '负面规则',
      parse_error: '解析失败',
      empty_response: '空响应',
      error_object: '错误对象',
    };
    return map[c] ?? c;
  }

  async function reload() {
    errorMsg = '';
    try {
      runs = await historyRuns();
    } catch (e) {
      errorMsg = String(e);
    }
  }
  onMount(reload);

  async function open(run: HistoryRun) {
    loading = true;
    errorMsg = '';
    try {
      attempts = await historyAttempts(run.runId);
      openRun = run;
    } catch (e) {
      errorMsg = String(e);
    } finally {
      loading = false;
    }
  }

  async function removeRun(run: HistoryRun) {
    if (!confirm(`删除 ${fmtTime(run.startedAt)} 这一轮的测试历史？`)) return;
    try {
      await historyDeleteRun(run.runId);
      await reload();
    } catch (e) {
      errorMsg = String(e);
    }
  }

  async function clearAll() {
    if (!confirm('确定清空全部测试历史？此操作不可恢复。')) return;
    try {
      await historyClear();
      openRun = null;
      attempts = [];
      await reload();
    } catch (e) {
      errorMsg = String(e);
    }
  }

  const hasPassRate = (r: HistoryRun) => r.totalAttempts > 0;
  const passRate = (r: HistoryRun) => Math.round((r.passed / r.totalAttempts) * 100);
</script>

<svelte:window
  onkeydown={(e) => {
    if (e.key === 'Escape') detailRow = null;
  }}
/>

<div class="history-wrap">
  {#if openRun === null}
    <div class="toolbar">
      <h3>测试历史</h3>
      <span class="hint">自动保留最近 15 分钟</span>
      <span class="spacer"></span>
      <button class="btn sm ghost danger" onclick={clearAll} disabled={runs.length === 0}>
        清空全部
      </button>
      <button class="btn sm" onclick={reload}>刷新</button>
    </div>

    {#if presentApps.length > 0}
      <div class="app-tabs">
        <button
          class="chip"
          class:active={appFilter === 'all'}
          onclick={() => (appFilter = 'all')}
        >全部（{runs.length}）</button>
        {#each presentApps as app (app)}
          <button
            class="chip"
            class:active={appFilter === app}
            onclick={() => (appFilter = app)}
          >
            {APP_LABELS[app] ?? app}（{runs.filter((r) => r.appType === app).length}）
          </button>
        {/each}
      </div>
    {/if}

    {#if errorMsg}<div class="err">{errorMsg}</div>{/if}

    {#if runs.length === 0}
      <div class="empty">暂无测试历史——完成一轮测试后，这里会自动记录。</div>
    {:else if filteredRuns.length === 0}
      <div class="empty">该分类下暂无测试历史。</div>
    {:else}
      <div class="table-box">
        <table>
          <thead>
            <tr>
              {#each runColumns as [key, label] (key)}
                <th aria-sort={sortDirection(runSort, key)}>
                  <button class="sort-button" onclick={() => (runSort = toggleSort(runSort, key))}>
                    {label}{runSort?.key === key ? (runSort.dir === 1 ? ' ↑' : ' ↓') : ''}
                  </button>
                </th>
              {/each}
              <th>操作</th>
            </tr>
          </thead>
          <tbody>
            {#each filteredRuns as r (r.runId)}
              <tr>
                <td class="mono">{fmtTime(r.startedAt)}</td>
                <td>{APP_LABELS[r.appType] ?? (r.appType || '—')}</td>
                <td>{statusLabel(r.status)}</td>
                <td>{r.completedAttempts} / {r.totalAttempts}</td>
                <td class="good">{r.passed}</td>
                <td class:bad={r.failed > 0}>{r.failed}</td>
                <td>
                  {#if hasPassRate(r)}
                    <span class="rate" class:rate-high={passRate(r) >= 80} class:rate-low={passRate(r) < 40}>
                      {passRate(r)}%
                    </span>
                  {:else}
                    —
                  {/if}
                </td>
                <td class="ops">
                  <button class="btn sm" onclick={() => open(r)} disabled={loading}>查看明细</button>
                  <button class="btn sm ghost danger" onclick={() => removeRun(r)}>删除</button>
                </td>
              </tr>
            {/each}
          </tbody>
        </table>
      </div>
    {/if}
  {:else}
    <div class="toolbar">
      <button class="btn sm" onclick={() => (openRun = null)}>← 返回列表</button>
      <h3>{fmtTime(openRun.startedAt)} 的测试明细</h3>
      <span class="hint">
        通过 {openRun.passed} / 失败 {openRun.failed} / 共 {openRun.totalAttempts}
      </span>
      <span class="spacer"></span>
      <span class="hint">点击行查看完整响应/错误</span>
    </div>

    {#if errorMsg}<div class="err">{errorMsg}</div>{/if}

    {#if attempts.length === 0}
      <div class="empty">该轮没有留下明细记录。</div>
    {:else}
      <div class="table-box">
        <table>
          <thead>
            <tr>
              {#each attemptColumns as [key, label] (key)}
                <th aria-sort={sortDirection(attemptSort, key)}>
                  <button class="sort-button" onclick={() => (attemptSort = toggleSort(attemptSort, key))}>
                    {label}{attemptSort?.key === key ? (attemptSort.dir === 1 ? ' ↑' : ' ↓') : ''}
                  </button>
                </th>
              {/each}
            </tr>
          </thead>
          <tbody>
            {#each sortedAttempts as a (a)}
              <tr class="clickable" onclick={() => (detailRow = a)}
                oncontextmenu={(event) => (copyMenu = modelMenu(event, a.sourceRefs))}>
                <td>{a.providerName}</td>
                <td class="mono">{a.modelDisplayName || a.modelId}</td>
                <td class="mono" title="仅显示末尾几位，用于区分不同 key">{a.credentialHint ?? '—'}</td>
                <td class="mono">{a.endpointDisplay || '—'}</td>
                <td>{a.protocol}</td>
                <td>
                  {#if a.status === 'success'}
                    <span class="pill good">通过</span>
                  {:else if a.category === 'cancelled'}
                    <span class="pill muted">已取消</span>
                  {:else}
                    <span class="pill bad">{categoryLabel(a.category)}</span>
                  {/if}
                </td>
                <td class="mono">{a.httpStatus ?? '—'}</td>
                <td class="mono">{fmtMs(a.totalLatencyMs)}</td>
                <td class="mono">{fmtTime(a.testedAt)}</td>
                <td class="sum">{a.errorSummary || a.responseSummary || '—'}</td>
              </tr>
            {/each}
          </tbody>
        </table>
      </div>
    {/if}
  {/if}

  {#if detailRow !== null}
    <!-- 遮罩点击关闭是浮窗惯例；键盘用户可用 Esc 关闭 -->
    <!-- svelte-ignore a11y_click_events_have_key_events -->
    <div class="modal-mask" role="presentation" onclick={() => (detailRow = null)}>
      <div class="modal" role="dialog" tabindex="-1" onclick={(e) => e.stopPropagation()}>
        <div class="modal-head">
          <strong>
            {detailRow.providerName} · {detailRow.modelDisplayName || detailRow.modelId} · 第
            {detailRow.attemptNo} 次
          </strong>
          <button class="btn sm" onclick={() => (detailRow = null)}>关闭</button>
        </div>
        <div class="modal-body">
          <div class="kv"><span>时间</span><span>{fmtTime(detailRow.testedAt)}</span></div>
          <div class="kv"><span>端点</span><span class="mono">{detailRow.endpointDisplay || '—'}</span></div>
          <div class="kv">
            <span>API Key</span>
            <span class="mono">{detailRow.credentialHint ?? '—'}（仅末尾几位，用于区分）</span>
          </div>
          <div class="kv"><span>协议 / 模式</span><span>{detailRow.protocol} / {detailRow.mode}</span></div>
          <div class="kv">
            <span>结果</span>
            <span>
              {detailRow.status === 'success' ? '通过' : categoryLabel(detailRow.category)}
              {#if detailRow.httpStatus != null}
                （HTTP {detailRow.httpStatus}，耗时 {fmtMs(detailRow.totalLatencyMs)}）
              {/if}
              {#if detailRow.matchedRule}
                命中规则：{detailRow.matchedRule}
              {/if}
            </span>
          </div>
          <div class="kv"><span>提示词</span><pre>{detailRow.promptText}</pre></div>
          {#if detailRow.responseSummary}
            <div class="kv"><span>响应</span><pre>{detailRow.responseSummary}</pre></div>
          {/if}
          {#if detailRow.errorSummary}
            <div class="kv"><span>错误</span><pre class="err-pre">{detailRow.errorSummary}</pre></div>
          {/if}
        </div>
      </div>
    </div>
  {/if}
</div>

{#if copyMenu}
  <ModelCopyMenu menu={copyMenu} onClose={() => (copyMenu = null)} />
{/if}

<style>
  .sort-button {
    cursor: pointer;
    border: 0;
    background: transparent;
    color: inherit;
    padding: 0;
    font: inherit;
    white-space: nowrap;
  }
  .sort-button:hover { text-decoration: underline; }
  .history-wrap {
    display: flex;
    flex-direction: column;
    gap: 10px;
    padding: 16px 20px 24px;
    overflow-y: auto;
    flex: 1;
    min-height: 0;
    box-sizing: border-box;
  }
  .toolbar {
    display: flex;
    align-items: center;
    gap: 10px;
  }
  h3 {
    margin: 0;
    font-size: 14px;
    color: light-dark(#3d4656, #ccd5e4);
  }
  .hint {
    font-size: 12px;
    color: light-dark(#8a93a5, #a9b5c8);
  }
  .spacer {
    flex: 1;
  }
  .app-tabs {
    display: flex;
    gap: 6px;
  }
  .chip {
    border: 1px solid var(--border);
    background: var(--surface);
    border-radius: 14px;
    padding: 3px 12px;
    font-size: 12px;
    color: light-dark(#5a6375, #b5c0d0);
    cursor: pointer;
  }
  .chip:hover {
    border-color: light-dark(#3b6ef6, #6b92ff);
    color: light-dark(#3b6ef6, #6b92ff);
  }
  .chip.active {
    background: light-dark(#e4edfb, #2d4062);
    border-color: light-dark(#3b6ef6, #6b92ff);
    color: light-dark(#2a5aa8, #a2c3ff);
    font-weight: 600;
  }
  .btn {
    border: 1px solid var(--border);
    background: var(--surface);
    color: light-dark(#3d4656, #ccd5e4);
    border-radius: 6px;
    padding: 5px 12px;
    font-size: 12px;
    cursor: pointer;
  }
  .btn:hover:not(:disabled) {
    border-color: light-dark(#3b6ef6, #6b92ff);
    color: light-dark(#3b6ef6, #6b92ff);
  }
  .btn.sm {
    padding: 3px 9px;
    font-size: 11px;
  }
  .btn.ghost {
    background: transparent;
  }
  .btn.danger:hover:not(:disabled) {
    border-color: light-dark(#d64545, #ff9292);
    color: light-dark(#d64545, #ff9292);
  }
  .btn:disabled {
    opacity: 0.45;
    cursor: not-allowed;
  }

  .err {
    background: light-dark(#fdf1f1, #452d33);
    border: 1px solid light-dark(#f2caca, #684449);
    color: light-dark(#b03333, #ffa1a1);
    border-radius: 6px;
    padding: 8px 12px;
    font-size: 12px;
  }
  .empty {
    color: light-dark(#8a93a5, #a9b5c8);
    font-size: 13px;
    padding: 40px 0;
    text-align: center;
  }

  .table-box {
    background: var(--surface);
    border: 1px solid light-dark(#e3e6ea, #3c4658);
    border-radius: 10px;
    overflow: auto;
  }
  table {
    border-collapse: collapse;
    width: 100%;
    font-size: 12px;
  }
  th,
  td {
    text-align: left;
    padding: 7px 12px;
    border-bottom: 1px solid light-dark(#eef0f4, #343e4f);
    white-space: nowrap;
  }
  td.sum {
    max-width: 420px;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  th {
    color: light-dark(#5b6472, #b5c0d0);
    font-weight: 600;
    background: light-dark(#fafbfd, #262e3b);
    border-right: 1px solid light-dark(#e3e6ea, #3c4658);
  }
  th:last-child {
    border-right: none;
  }
  tbody tr:last-child td {
    border-bottom: none;
  }
  tr.clickable {
    cursor: pointer;
  }
  tr.clickable:hover {
    background: light-dark(#f5f8ff, #283449);
  }
  .mono {
    font-family: Consolas, 'Courier New', monospace;
    font-size: 11px;
    color: light-dark(#5b6472, #b5c0d0);
  }
  .good {
    color: light-dark(#1f9d61, #73d8a1);
  }
  .bad {
    color: light-dark(#d64545, #ff9292);
  }
  .rate {
    font-weight: 600;
  }
  .rate-high {
    color: light-dark(#1f9d61, #73d8a1);
  }
  .rate-low {
    color: light-dark(#d64545, #ff9292);
  }
  .pill {
    display: inline-block;
    border-radius: 9px;
    padding: 1px 9px;
    font-size: 11px;
  }
  .pill.good {
    background: light-dark(#e7f6ee, #253e32);
    color: light-dark(#1f9d61, #73d8a1);
  }
  .pill.bad {
    background: light-dark(#fdecec, #4b3035);
    color: light-dark(#d64545, #ff9292);
  }
  .pill.muted {
    background: light-dark(#eef0f4, #343e4f);
    color: light-dark(#8a93a5, #a9b5c8);
  }
  .ops {
    display: flex;
    gap: 6px;
  }

  /* 明细浮窗 */
  .modal-mask {
    position: fixed;
    inset: 0;
    background: rgba(20, 30, 60, 0.55);
    display: flex;
    align-items: center;
    justify-content: center;
    z-index: 50;
  }
  .modal {
    background-color: var(--surface);
    border: 1px solid light-dark(#e3e6ec, #3c4658);
    border-radius: 12px;
    width: min(720px, 90vw);
    max-height: 80vh;
    display: flex;
    flex-direction: column;
    box-shadow: 0 8px 32px rgba(20, 30, 60, 0.25);
  }
  .modal-head {
    display: flex;
    align-items: center;
    justify-content: space-between;
    padding: 12px 18px;
    border-bottom: 1px solid light-dark(#eef0f4, #343e4f);
    font-size: 13px;
    color: light-dark(#3d4656, #ccd5e4);
  }
  .modal-body {
    padding: 12px 18px 18px;
    overflow-y: auto;
    font-size: 12px;
    color: light-dark(#3d4656, #ccd5e4);
  }
  .kv {
    display: grid;
    grid-template-columns: 84px 1fr;
    gap: 8px;
    margin-bottom: 10px;
  }
  .kv > span:first-child {
    color: light-dark(#8a93a5, #a9b5c8);
  }
  pre {
    margin: 0;
    white-space: pre-wrap;
    word-break: break-all;
    background: light-dark(#f7f8fb, #2a3343);
    border: 1px solid light-dark(#eef0f4, #343e4f);
    border-radius: 6px;
    padding: 8px 10px;
    font-size: 11px;
    line-height: 1.6;
  }
  .err-pre {
    background: light-dark(#fdf5f5, #412d33);
    border-color: light-dark(#f2dcdc, #58393e);
    color: light-dark(#a33, #ffa1a1);
  }
</style>
