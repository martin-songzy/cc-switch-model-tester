<script lang="ts">
  import { onMount } from 'svelte';
  import { commitProviderCopy, previewProviderCopy } from '../lib/api';
  import {
    TABS, errText, type ProviderCopyCommitResult, type ProviderCopyEdit,
    type ProviderCopyTarget, type TabAppType,
  } from '../lib/types';

  let { sourceApp, sourceId, sourceName, sourceProtocol, onClose, onCommitted }: {
    sourceApp: TabAppType;
    sourceId: string;
    sourceName: string;
    sourceProtocol: string;
    onClose: () => void;
    onCommitted: () => Promise<void>;
  } = $props();

  const protocols = [
    { value: 'anthropic_messages', label: 'Anthropic Messages' },
    { value: 'openai_chat', label: 'OpenAI Chat' },
    { value: 'openai_responses', label: 'OpenAI Responses' },
    { value: 'gemini_native', label: 'Gemini Native' },
  ];
  const tierNames = ['haiku', 'sonnet', 'opus', 'fable'];
  const changeKinds = [
    { prefix: '转换：', label: '转换' },
    { prefix: '默认：', label: '默认值' },
    { prefix: '过滤：', label: '过滤 / 未复制' },
  ];

  type Draft = {
    edit: ProviderCopyEdit;
    endpointsText: string;
    protocolChosen: boolean;
    endpointReviewed: boolean;
  };

  let dialog: HTMLDialogElement;
  const destinations = $derived(TABS.filter((tab) => tab.key !== sourceApp));
  let skipped = $state<Partial<Record<TabAppType, boolean>>>({});
  const selected = $derived(destinations.filter(({ key }) => !skipped[key]));
  let drafts = $state<Partial<Record<TabAppType, Draft>>>({});
  let targets = $state<Partial<Record<TabAppType, ProviderCopyTarget>>>({});
  let revision = $state<string | null>(null);
  let previewId = $state<string | null>(null);
  let previewPending = $state(false);
  let previewCurrent = $state(false);
  let confirmed = $state(false);
  let committing = $state(false);
  let result = $state<ProviderCopyCommitResult | null>(null);
  let requestError = $state('');
  let refreshError = $state('');
  let generation = 0;
  let timer: ReturnType<typeof setTimeout> | undefined;

  onMount(() => {
    dialog.showModal();
    schedulePreview(0);
    return () => {
      ++generation;
      clearTimeout(timer);
    };
  });

  function requiresEndpointReview(app: TabAppType) {
    return app === 'codex' && sourceProtocol === 'gemini_native';
  }

  const canConfirm = $derived(
    previewId !== null && !committing && !result && selected.every(({ key }) =>
      !requiresEndpointReview(key) || (drafts[key]?.protocolChosen && drafts[key]?.endpointReviewed)),
  );

  function invalidatePreview() {
    clearTimeout(timer);
    previewId = null;
    previewPending = false;
    previewCurrent = false;
    confirmed = false;
    return ++generation;
  }

  function schedulePreview(delay = 250) {
    const request = invalidatePreview();
    requestError = '';
    if (selected.length === 0) return;
    previewPending = true;
    timer = setTimeout(() => void requestPreview(request), delay);
  }

  function draftEdit(draft: Draft): ProviderCopyEdit {
    return {
      ...draft.edit,
      models: [...draft.edit.models],
      endpoints: draft.endpointsText.split(/\r?\n/).map((url) => url.trim()).filter(Boolean),
      tiers: { ...draft.edit.tiers },
    };
  }

  async function requestPreview(request: number) {
    if (request !== generation) return;
    const apps = selected.map(({ key }) => key);
    try {
      const preview = await previewProviderCopy({
        sourceApp, sourceId, revision,
        targets: apps.map((app) => {
          const draft = drafts[app];
          return { app, edit: draft ? draftEdit(draft) : null };
        }),
      });
      if (request !== generation) return;
      for (const target of preview.targets) {
        targets[target.app] = target;
        // 已编辑或跳过的草稿不能被预览结果覆盖。
        drafts[target.app] ??= {
          edit: target.edit,
          endpointsText: target.edit.endpoints.join('\n'),
          protocolChosen: false,
          endpointReviewed: false,
        };
      }
      revision = preview.revision;
      previewCurrent = true;
      if (apps.every((app) => preview.targets.some((target) => target.app === app && target.errors.length === 0))) {
        previewId = preview.previewId;
      }
    } catch (error) {
      if (request === generation) requestError = `预览失败：${errText(error)}`;
    } finally {
      if (request === generation) previewPending = false;
    }
  }

  function changeEdit(draft: Draft, patch: Partial<ProviderCopyEdit>) {
    draft.edit = { ...draft.edit, ...patch };
    if ('protocol' in patch || 'baseUrl' in patch || 'fullUrl' in patch) draft.endpointReviewed = false;
    schedulePreview();
  }

  function changeEndpoints(draft: Draft, value: string) {
    draft.endpointsText = value;
    draft.endpointReviewed = false;
    schedulePreview();
  }

  function modelOptions(target: ProviderCopyTarget, draft: Draft) {
    return [...new Set([...target.availableModels, ...draft.edit.models])];
  }

  function toggleModel(target: ProviderCopyTarget, draft: Draft, model: string, checked: boolean) {
    const choices = new Set(draft.edit.models);
    if (checked) choices.add(model);
    else choices.delete(model);
    const models = modelOptions(target, draft).filter((id) => choices.has(id));
    const defaultModel = models.includes(draft.edit.defaultModel) ? draft.edit.defaultModel : (models[0] ?? '');
    const tiers = Object.fromEntries(Object.entries(draft.edit.tiers).filter(([, id]) => choices.has(id)));
    changeEdit(draft, { models, defaultModel, tiers });
  }

  function changeTier(draft: Draft, tier: string, model: string) {
    const tiers = { ...draft.edit.tiers };
    if (model) tiers[tier] = model;
    else delete tiers[tier];
    changeEdit(draft, { tiers });
  }

  async function commit() {
    const id = previewId;
    if (id === null || !canConfirm || !confirmed) return;
    committing = true;
    invalidatePreview();
    try {
      result = await commitProviderCopy(id);
      try {
        await onCommitted();
      } catch (error) {
        refreshError = errText(error);
      }
    } catch (error) {
      requestError = `写入失败：${errText(error)}`;
    } finally {
      committing = false;
    }
  }
</script>

<dialog bind:this={dialog} aria-labelledby="provider-copy-title"
  oncancel={(event) => { event.preventDefault(); if (!committing) onClose(); }}>
  <header>
    <h2 id="provider-copy-title">复制供应商到其他客户端</h2>
    <p>来源：{TABS.find((tab) => tab.key === sourceApp)?.label} · <b>{sourceName}</b> <code>{sourceId}</code></p>
  </header>

  <div class="body">
    {#if result}
      <p class="success" role="status">已复制到 {selected.map(({ label }) => label).join('、')}。</p>
      <p>数据库备份：<code>{result.backupPath}</code>（含敏感配置，请妥善保管）</p>
      {#if result.warning}<p class="warning" role="alert">写入成功，但回读验证未完成：{result.warning}。请勿重复提交。</p>{/if}
      {#if refreshError}<p class="warning" role="alert">写入成功，但目录刷新失败：{refreshError}。请关闭后重新加载目录，不要重新复制。</p>{/if}
    {:else}
      <p class="hint">默认复制到以下两个客户端；可以分别编辑或取消勾选。预览不联网、不写入数据库。</p>
      <div class="destinations">
        {#each destinations as { key, label } (key)}
          {@const draft = drafts[key]}
          {@const target = targets[key]}
          <fieldset disabled={committing || revision === null}>
            <legend>
              <label><input type="checkbox" checked={!skipped[key]} disabled={committing || revision === null} onchange={(event) => {
                skipped[key] = !event.currentTarget.checked;
                schedulePreview();
              }} /> 复制到 {label}</label>
            </legend>
            {#if skipped[key]}
              <p class="hint">已跳过，重新勾选可继续编辑。</p>
            {:else if draft && target}
              {@const otherChanges = target.changes.filter((line) => !changeKinds.some(({ prefix }) => line.startsWith(prefix)))}
              <div class="fields">
                <label>供应商 ID <input type="text" value={draft.edit.id} spellcheck="false"
                  oninput={(event) => changeEdit(draft, { id: event.currentTarget.value })} /></label>
                <label>显示名称 <input type="text" value={draft.edit.name}
                  oninput={(event) => changeEdit(draft, { name: event.currentTarget.value })} /></label>
                <label class="wide">协议
                  <select value={requiresEndpointReview(key) && !draft.protocolChosen ? '' : draft.edit.protocol}
                    onchange={(event) => {
                      draft.protocolChosen = true;
                      changeEdit(draft, { protocol: event.currentTarget.value });
                    }}>
                    <option value="" disabled>请选择协议</option>
                    {#each protocols as protocol (protocol.value)}
                      {#if key !== 'codex' || protocol.value !== 'gemini_native'}
                        <option value={protocol.value}>{protocol.label}</option>
                      {/if}
                    {/each}
                  </select>
                </label>
                <label class="wide">主端点 URL（只能修改同源路径）
                  <input type="url" value={draft.edit.baseUrl} spellcheck="false" autocomplete="off"
                    oninput={(event) => changeEdit(draft, { baseUrl: event.currentTarget.value })} />
                </label>
                {#if key !== 'pi' || draft.edit.fullUrl}
                  <label class="wide check"><input type="checkbox" checked={draft.edit.fullUrl}
                    onchange={(event) => changeEdit(draft, { fullUrl: event.currentTarget.checked })} />
                    {key === 'pi' ? '来源使用完整 URL，Pi 不支持。请核对并改为基础地址后取消勾选' : '使用完整请求 URL（需要 cc-switch 代理转换）'}</label>
                {/if}
                <label class="wide">候选端点（每行一个）
                  <textarea rows="2" value={draft.endpointsText} spellcheck="false" autocomplete="off"
                    oninput={(event) => changeEndpoints(draft, event.currentTarget.value)}></textarea>
                </label>
              </div>
              <p class="hint">候选端点须与主端点同源，或是来源已有的候选。URL 不可含凭据、查询参数或片段。</p>
              {#if requiresEndpointReview(key)}
                <p class="warning">Codex 不支持 Gemini Native。请选择可用协议，并核对主端点与候选端点是否适用。</p>
                <label class="check"><input type="checkbox" checked={draft.endpointReviewed} disabled={!draft.protocolChosen}
                  onchange={(event) => { draft.endpointReviewed = event.currentTarget.checked; schedulePreview(); }} />
                  已复核 Codex 端点</label>
              {/if}

              <details open>
                <summary>模型（已选 {draft.edit.models.length}{target.maxModels !== null ? ` / 上限 ${target.maxModels}` : ''}）</summary>
                <div class="models">
                  {#each modelOptions(target, draft) as model (model)}
                    {@const picked = draft.edit.models.includes(model)}
                    <label class="check"><input type="checkbox" checked={picked}
                      disabled={!picked && target.maxModels !== null && draft.edit.models.length >= target.maxModels}
                      onchange={(event) => toggleModel(target, draft, model, event.currentTarget.checked)} /> <code>{model}</code></label>
                  {:else}
                    <p class="hint">没有可选模型。</p>
                  {/each}
                </div>
                <div class="fields">
                  <label class="wide">默认模型
                    <select value={draft.edit.defaultModel} disabled={draft.edit.models.length === 0}
                      onchange={(event) => changeEdit(draft, { defaultModel: event.currentTarget.value })}>
                      <option value="" disabled>请先选择模型</option>
                      {#each draft.edit.models as model (model)}<option value={model}>{model}</option>{/each}
                    </select>
                  </label>
                  {#if key === 'claude'}
                    {#each tierNames as tier (tier)}
                      <label class="tier">{tier} 档位
                        <select value={draft.edit.tiers[tier] ?? ''}
                          onchange={(event) => changeTier(draft, tier, event.currentTarget.value)}>
                          <option value="">不指定</option>
                          {#each draft.edit.models as model (model)}<option value={model}>{model}</option>{/each}
                        </select>
                      </label>
                    {/each}
                  {/if}
                </div>
              </details>

              <p>认证：{target.authHint || '无可显示的认证提示'}</p>
              <label class="check"><input type="checkbox" checked={draft.edit.copyUsage} disabled={!target.hasUsage}
                onchange={(event) => changeEdit(draft, { copyUsage: event.currentTarget.checked })} />
                {target.hasUsage ? '复制余额脚本' : '来源无可复制的余额脚本'}</label>

              <div class="outcome">
                {#if !previewCurrent}<p class="hint">以下为上次预览，仅供参考。</p>{/if}
                <p class:warning={target.needsProxy}><b>代理依赖：</b>{target.needsProxy ? '需要 cc-switch 本地代理，不能直接使用该配置。' : '此配置不需要 cc-switch 本地代理。'}</p>
                {#each changeKinds as { prefix, label }}
                  {@const lines = target.changes.filter((line) => line.startsWith(prefix))}
                  {#if lines.length}
                    <b>{label}</b>
                    <ul>{#each lines as line}<li>{line.slice(prefix.length)}</li>{/each}</ul>
                  {/if}
                {/each}
                {#if otherChanges.length}
                  <b>其他变化</b>
                  <ul>{#each otherChanges as line}<li>{line}</li>{/each}</ul>
                {/if}
                {#if target.warnings.length}
                  <div class="warning"><b>注意</b><ul>{#each target.warnings as warning}<li>{warning}</li>{/each}</ul></div>
                {/if}
                {#if target.errors.length || (requiresEndpointReview(key) && !draft.endpointReviewed)}
                  <div class="error"><b>阻断 · 此目标暂不可写入</b><ul>
                    {#each target.errors as error}<li>{error}</li>{/each}
                    {#if requiresEndpointReview(key) && !draft.endpointReviewed}<li>选定协议后，请确认已复核端点，或跳过此目标。</li>{/if}
                  </ul></div>
                {/if}
                {#if previewCurrent && target.errors.length === 0}
                  <details>
                    <summary>查看预览值（{target.edit.models.length} 个模型）</summary>
                    <p><b>{target.edit.name}</b> · <code>{target.edit.id}</code></p>
                    <p>{protocols.find(({ value }) => value === target.edit.protocol)?.label ?? target.edit.protocol} ·
                      {target.edit.fullUrl ? '完整请求 URL' : '基础 URL'}：<code>{target.edit.baseUrl}</code></p>
                    <p>模型：{target.edit.models.join('、') || '无'}；默认：{target.edit.defaultModel || '无'}</p>
                    {#if key === 'claude'}
                      <p>Claude 档位：{tierNames.filter((tier) => target.edit.tiers[tier]).map((tier) => `${tier}：${target.edit.tiers[tier]}`).join('、') || '未指定'}</p>
                    {/if}
                    <p>候选端点：{target.edit.endpoints.join('、') || '无'}</p>
                    <p>余额脚本：{target.edit.copyUsage ? '复制' : '不复制'}</p>
                  </details>
                {/if}
              </div>
            {/if}
          </fieldset>
        {/each}
      </div>
    {/if}
  </div>

  <footer>
    {#if requestError}<p class="error" role="alert">{requestError}。若来源已变更，请关闭后重新打开预览。</p>{/if}
    <p class="hint" role="status">
      {#if committing}{result ? '正在刷新供应商目录…' : '正在备份并写入，请勿关闭…'}
      {:else if !result && previewPending}正在更新预览…
      {:else if !result && selected.length === 0}请至少勾选一个目标。
      {:else if !result && canConfirm}最新预览已就绪，请确认后写入。
      {:else if !result && previewCurrent}请修正阻断项，或取消勾选对应目标。
      {/if}
    </p>
    {#if !result}
      <p class="hint">建议先退出 CC Switch。写入前会在数据库旁生成含敏感配置的完整备份。仅新增供应商，不覆盖已有记录，也不切换客户端配置。</p>
      <label class="check"><input type="checkbox" bind:checked={confirmed} disabled={!canConfirm} />
        我已核对最新预览，同意写入以上勾选的目标。</label>
    {/if}
    <div class="actions">
      <button type="button" onclick={onClose} disabled={committing}>{result ? '关闭' : '取消'}</button>
      {#if !result}
        {#if requestError}<button type="button" onclick={() => schedulePreview(0)}>重新预览</button>{/if}
        <button class="primary" type="button" onclick={commit} disabled={!canConfirm || !confirmed}>确认写入</button>
      {/if}
    </div>
  </footer>
</dialog>

<style>
  dialog {
    box-sizing: border-box; width: min(940px, calc(100vw - 24px)); max-width: none;
    max-height: calc(100vh - 24px); padding: 0; color: var(--text); background: var(--surface);
    border: 1px solid var(--border); border-radius: 10px; overflow: hidden;
  }
  dialog[open] { display: flex; flex-direction: column; }
  dialog::backdrop { background: rgb(0 0 0 / 45%); }
  header, footer, .body { padding: 12px 16px; }
  header { border-bottom: 1px solid var(--border); }
  footer { border-top: 1px solid var(--border); }
  h2 { margin: 0; font-size: 17px; }
  p { margin: 5px 0; overflow-wrap: anywhere; }
  ul { margin: 3px 0 8px; padding-left: 22px; overflow-wrap: anywhere; }
  .body { overflow: auto; min-height: 0; }
  .destinations { display: grid; grid-template-columns: repeat(2, minmax(0, 1fr)); gap: 12px; align-items: start; }
  fieldset { margin: 0; min-width: 0; border: 1px solid var(--border); border-radius: 7px; }
  legend { font-weight: 600; }
  .fields { display: grid; grid-template-columns: repeat(2, minmax(0, 1fr)); gap: 8px; }
  .wide { grid-column: 1 / -1; }
  .fields label { min-width: 0; }
  input:not([type='checkbox']), select, textarea {
    display: block; box-sizing: border-box; width: 100%; min-width: 0; margin-top: 3px; padding: 4px 6px;
    border: 1px solid var(--border); border-radius: 5px; color: var(--text); background: var(--surface); font: inherit;
  }
  textarea { resize: vertical; }
  .check { display: flex; align-items: baseline; gap: 5px; overflow-wrap: anywhere; }
  .check input { flex: none; }
  .tier { text-transform: capitalize; }
  details, .outcome { margin-top: 8px; padding-top: 6px; border-top: 1px solid var(--border); }
  summary { cursor: pointer; }
  .models { max-height: 140px; overflow: auto; margin: 6px 0; }
  .hint { color: light-dark(#565f71, #bdc7d8); }
  .error { color: light-dark(#982c2c, #ffa1a1); }
  .warning { color: light-dark(#79520a, #f4c76d); }
  .success { color: light-dark(#146c35, #83d8a1); }
  .actions { display: flex; justify-content: flex-end; gap: 8px; margin-top: 8px; }
  button {
    border: 1px solid var(--border); background: var(--surface); border-radius: 5px;
    padding: 5px 12px; color: var(--text); font: inherit; cursor: pointer;
  }
  button:hover:not(:disabled) { background: var(--surface-hover); }
  button.primary:not(:disabled) { background: light-dark(#285ad3, #3457a4); color: white; border-color: transparent; }
  button.primary:hover:not(:disabled) { background: light-dark(#204bb4, #3e67bd); }
  button:disabled { opacity: 0.55; cursor: default; }
  @media (max-width: 670px) { .destinations { grid-template-columns: minmax(0, 1fr); } }
</style>
