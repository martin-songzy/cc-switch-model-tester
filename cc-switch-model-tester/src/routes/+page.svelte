<script lang="ts">
  import { onMount, tick } from 'svelte';
  import '../lib/theme.css';
  import { loadTheme, saveTheme, type Theme } from '../lib/theme';
  import HistoryPanel from '../components/HistoryPanel.svelte';
  import ProviderCopyDialog from '../components/ProviderCopyDialog.svelte';
  import ProviderCopyMenu from '../components/ProviderCopyMenu.svelte';
  import SettingsPanel from '../components/SettingsPanel.svelte';
  import TestPanel from '../components/TestPanel.svelte';
  import { getAppInfo, getCcSwitchSource, loadProviderCatalog } from '../lib/api';
  import {
    TABS,
    errText,
    selectionKey,
    type AppInfo,
    type ModelView,
    type ProviderCatalogView,
    type SourceInfo,
    type TabAppType,
  } from '../lib/types';

  let theme = $state(loadTheme());
  $effect(() => {
    document.documentElement.dataset.theme = theme;
  });

  function changeTheme(value: Theme) {
    theme = value;
    saveTheme(value);
  }

  let appInfo = $state<AppInfo | null>(null);
  let source = $state<SourceInfo | null>(null);
  let catalogs = $state<Record<TabAppType, ProviderCatalogView[]>>({
    claude: [],
    codex: [],
    pi: [],
  });
  let loadError = $state<string | null>(null);
  let loading = $state(false);
  let activeTab = $state<TabAppType>('claude');
  let search = $state('');
  let statusFilter = $state<'all' | 'ready'>('all');
  let expanded = $state<Record<string, boolean>>({});
  /** 全局选中集合：key = providerId::modelId */
  let selected = $state<Set<string>>(new Set());

  // ---- 客户端仿真：每模型画像选择（localStorage 持久化；默认跟随供应商配置）----
  const EMU_LS_KEY = 'tester.emulation.v2';
  let emuOverrides = $state<Record<string, string>>(readEmuStore());

  function readEmuStore(): Record<string, string> {
    try {
      return JSON.parse(localStorage.getItem(EMU_LS_KEY) ?? '{}');
    } catch {
      return {};
    }
  }
  function persistEmu() {
    try {
      localStorage.setItem(EMU_LS_KEY, JSON.stringify(emuOverrides));
    } catch { /* 忽略存储失败 */ }
  }

  /** 可选画像（与后端 PROFILES 一致） */
  const EMU_PROFILES = [
    { value: '', label: '不仿真' },
    { value: 'claude-code', label: 'Claude Code' },
    { value: 'codex', label: 'Codex' },
    { value: 'gemini-cli', label: 'Gemini CLI' },
    { value: 'pi', label: 'pi' },
  ];
  /** 模型的仿真生效值（画像名；'' = 关）：手动选择 > 供应商配置默认值 */
  function emulationOf(p: ProviderCatalogView, m: ModelView): string {
    const k = selectionKey(activeTab, p.id, m.modelId);
    return emuOverrides[k] ?? (p.clientEmulation?.enabled ? p.clientEmulation.profile : '');
  }
  function setEmulation(p: ProviderCatalogView, m: ModelView, profile: string) {
    const k = selectionKey(activeTab, p.id, m.modelId);
    emuOverrides[k] = profile;
    persistEmu();
    openEmuMenu = null;
  }
  /** 正在展开选择菜单的模型 key */
  let openEmuMenu = $state<string | null>(null);

  type ProviderMenu = {
    app: TabAppType;
    provider: ProviderCatalogView;
    trigger: HTMLButtonElement;
    x: number;
    y: number;
  };
  let providerMenu = $state.raw<ProviderMenu | null>(null);
  let copySource = $state.raw<ProviderMenu | null>(null);

  function providerCopyBlocked(provider: ProviderCatalogView): string | null {
    if (provider.status === 'managed_auth_skipped') return '不支持复制托管认证供应商';
    if (provider.protocol === 'bedrock_converse_stream') return '不支持复制 Bedrock 供应商';
    return null;
  }

  function openProviderMenu(provider: ProviderCatalogView, trigger: HTMLButtonElement, point?: MouseEvent) {
    if (loading) return;
    const bounds = trigger.getBoundingClientRect();
    openEmuMenu = null;
    providerMenu = {
      app: activeTab, provider, trigger,
      x: point?.clientX ?? bounds.left,
      y: point?.clientY ?? bounds.bottom,
    };
  }

  function onProviderContextMenu(event: MouseEvent, provider: ProviderCatalogView) {
    const trigger = (event.currentTarget as HTMLElement).querySelector<HTMLButtonElement>('.provider-actions');
    if (!trigger || trigger.disabled) return;
    event.preventDefault();
    openProviderMenu(provider, trigger, event.clientX || event.clientY ? event : undefined);
  }

  function closeProviderMenu(restoreFocus: boolean) {
    const trigger = providerMenu?.trigger;
    providerMenu = null;
    if (restoreFocus && trigger?.isConnected) trigger.focus({ preventScroll: true });
  }

  function openProviderCopy() {
    if (!providerMenu || providerCopyBlocked(providerMenu.provider)) return;
    copySource = providerMenu;
    providerMenu = null;
  }

  async function closeProviderCopy() {
    const trigger = copySource?.trigger;
    copySource = null;
    await tick();
    if (trigger?.isConnected) trigger.focus({ preventScroll: true });
  }

  // ---- 布局：目录区高度可拖动；测试面板可开关 ----
  let panelOpen = $state(false);
  let catalogOpen = $state(true);
  /** 主视图切换：目录（默认）/ 历史 / 设置 */
  let activeView = $state<'catalog' | 'history' | 'settings'>('catalog');

  /** 设置页保存数据源后：更新状态并重载目录 */
  async function onSourceChanged(info: SourceInfo) {
    source = info;
    loadError = null;
    if (!info.error && info.exists) await refreshAll();
    else {
      ++catalogRequest;
      loading = false;
    }
  }
  let dirHeight = $state(420);
  let dragging = $state(false);
  let dragStartY = $state(0);
  let dragStartH = $state(0);

  function startDirResize(e: MouseEvent) {
    dragging = true;
    dragStartY = e.clientY;
    dragStartH = dirHeight;
  }

  function onWindowMousemove(e: MouseEvent) {
    if (!dragging) return;
    const max = window.innerHeight - 260;
    dirHeight = Math.min(Math.max(dragStartH + (e.clientY - dragStartY), 140), max);
  }

  function onWindowMouseup() {
    dragging = false;
  }

  /** 搜索关键词：空格分隔，AND 逻辑（同时满足） */
  const keywords = $derived(
    search
      .trim()
      .toLowerCase()
      .split(/\s+/)
      .filter(Boolean),
  );
  const searchActive = $derived(keywords.length > 0);

  const PROTOCOL_LABELS: Record<string, string> = {
    anthropic_messages: 'Anthropic Messages',
    openai_chat: 'OpenAI Chat',
    openai_responses: 'OpenAI Responses',
    gemini_native: 'Gemini Native',
    bedrock_converse_stream: 'Bedrock',
  };

  function protocolLabel(p: string): string {
    return PROTOCOL_LABELS[p] ?? p;
  }

  function statusClass(s: string): string {
    switch (s) {
      case 'ready': return 'ok';
      case 'config_error': return 'err';
      case 'unsupported_protocol': return 'orange';
      default: return 'gray';
    }
  }

  // ==================== 模型级禁用测试（可随时重新启用） ====================
  const DISABLED_MODELS_KEY = 'tester.disabled-models.v2';
  const DISABLED_PROVIDERS_KEY = 'tester.disabled-providers.v3';
  const LEGACY_DISABLED_PROVIDERS_KEY = 'tester.disabled.v1';
  let disabledModels = $state<Set<string>>(readDisabledModels());
  let disabledProviders = $state<Set<string>>(readStringSet(DISABLED_PROVIDERS_KEY));
  let legacyDisabledProviders = readLegacyDisabledProviders();

  function readStringSet(key: string): Set<string> {
    try {
      const value: unknown = JSON.parse(localStorage.getItem(key) ?? '[]');
      return Array.isArray(value) ? new Set(value.filter((item): item is string => typeof item === 'string')) : new Set();
    } catch {
      return new Set();
    }
  }

  function readDisabledModels(): Set<string> {
    return readStringSet(DISABLED_MODELS_KEY);
  }

  function readLegacyDisabledProviders(): Set<string> {
    return readStringSet(LEGACY_DISABLED_PROVIDERS_KEY);
  }

  function providerKey(p: ProviderCatalogView): string {
    return `${activeTab}::${p.id}`;
  }

  function isProviderDisabled(p: ProviderCatalogView): boolean {
    return disabledProviders.has(providerKey(p));
  }

  function toggleProviderDisabled(p: ProviderCatalogView) {
    if (!isTestableBase(p)) return;
    const key = providerKey(p);
    const next = new Set(disabledProviders);
    if (next.has(key)) {
      next.delete(key);
    } else {
      next.add(key);
      const nextSelected = new Set(selected);
      for (const model of p.models) nextSelected.delete(selectionKey(activeTab, p.id, model.modelId));
      selected = nextSelected;
    }
    disabledProviders = next;
  }

  function isModelDisabled(p: ProviderCatalogView, modelId: string): boolean {
    return disabledModels.has(selectionKey(activeTab, p.id, modelId));
  }

  function toggleModelDisabled(p: ProviderCatalogView, modelId: string) {
    if (!isTestable(p)) return;
    const key = selectionKey(activeTab, p.id, modelId);
    const next = new Set(disabledModels);
    if (next.has(key)) {
      next.delete(key);
    } else {
      next.add(key);
      const nextSelected = new Set(selected);
      nextSelected.delete(key);
      selected = nextSelected;
    }
    disabledModels = next;
  }

  function migrateLegacyDisabledProviders(loadedCatalogs: Record<TabAppType, ProviderCatalogView[]>) {
    if (legacyDisabledProviders.size === 0) return;
    const next = new Set(disabledModels);
    const remainingLegacy = new Set(legacyDisabledProviders);
    for (const tab of TABS) {
      for (const p of loadedCatalogs[tab.key]) {
        const legacyKey = `${tab.key}::${p.id}`;
        if (!remainingLegacy.has(legacyKey)) continue;
        for (const m of p.models) next.add(selectionKey(tab.key, p.id, m.modelId));
        remainingLegacy.delete(legacyKey);
      }
    }
    disabledModels = next;
    legacyDisabledProviders = remainingLegacy;
    try {
      if (remainingLegacy.size === 0) localStorage.removeItem(LEGACY_DISABLED_PROVIDERS_KEY);
      else localStorage.setItem(LEGACY_DISABLED_PROVIDERS_KEY, JSON.stringify([...remainingLegacy]));
    } catch {
      // 存储不可用时忽略
    }
  }

  $effect(() => {
    try {
      localStorage.setItem(DISABLED_MODELS_KEY, JSON.stringify([...disabledModels]));
    } catch {
      // 存储不可用时忽略
    }
  });

  $effect(() => {
    try {
      localStorage.setItem(DISABLED_PROVIDERS_KEY, JSON.stringify([...disabledProviders]));
    } catch {
      // 存储不可用时忽略
    }
  });

  /** 基础可测性：后端状态 + 有模型 */
  function isTestableBase(p: ProviderCatalogView): boolean {
    return p.status === 'ready' && p.models.length > 0;
  }

  function isTestable(p: ProviderCatalogView): boolean {
    return isTestableBase(p) && !isProviderDisabled(p);
  }

  /** 供应商自身（名称/ID）是否命中所有关键词 */
  function providerMatches(p: ProviderCatalogView): boolean {
    if (keywords.length === 0) return true;
    const hay = `${p.name} ${p.id}`.toLowerCase();
    return keywords.every((k) => hay.includes(k));
  }

  /** 单个模型是否命中所有关键词 */
  function modelMatches(p: ProviderCatalogView, m: { modelId: string; displayName: string | null }): boolean {
    if (keywords.length === 0) return true;
    const hay = `${m.modelId} ${m.displayName ?? ''}`.toLowerCase();
    return keywords.every((k) => hay.includes(k));
  }

  /** 搜索状态下该供应商应显示的模型：供应商自身命中 → 全部；否则仅显示命中的模型 */
  function visibleModels(p: ProviderCatalogView) {
    if (keywords.length === 0) return p.models;
    if (providerMatches(p)) return p.models;
    return p.models.filter((m) => modelMatches(p, m));
  }

  /** 当前标签页经筛选后的供应商（自身命中或有模型命中） */
  const filtered = $derived(
    catalogs[activeTab].filter((p) => {
      if (statusFilter === 'ready' && p.status !== 'ready') return false;
      if (keywords.length === 0) return true;
      return providerMatches(p) || p.models.some((m) => modelMatches(p, m));
    }),
  );

  const currentList = $derived(catalogs[activeTab]);

  function providerSelectedCount(p: ProviderCatalogView): number {
    if (!isTestable(p)) return 0;
    let n = 0;
    for (const m of p.models) {
      if (!isModelDisabled(p, m.modelId) && selected.has(selectionKey(activeTab, p.id, m.modelId))) n++;
    }
    return n;
  }

  /** 供应商选择框反映模型选择及部分模型禁用状态。 */
  function providerCheckState(p: ProviderCatalogView): 'all' | 'some' | 'none' {
    const models = visibleModels(p);
    const available = models.filter((m) => !isModelDisabled(p, m.modelId));
    if (!isTestable(p) || available.length === 0) return 'none';
    if (available.length < models.length) return 'some';
    const n = available.filter((m) => selected.has(selectionKey(activeTab, p.id, m.modelId))).length;
    if (n === 0) return 'none';
    return n === available.length ? 'all' : 'some';
  }

  function toggleProvider(p: ProviderCatalogView) {
    const available = visibleModels(p).filter((m) => !isModelDisabled(p, m.modelId));
    if (!isTestable(p) || available.length === 0) return;
    const allSelected = available.every((m) => selected.has(selectionKey(activeTab, p.id, m.modelId)));
    const next = new Set(selected);
    for (const m of available) {
      const k = selectionKey(activeTab, p.id, m.modelId);
      if (allSelected) next.delete(k);
      else next.add(k);
    }
    selected = next;
  }

  function toggleModel(p: ProviderCatalogView, modelId: string) {
    if (!isTestable(p) || isModelDisabled(p, modelId)) return;
    const k = selectionKey(activeTab, p.id, modelId);
    const next = new Set(selected);
    if (next.has(k)) next.delete(k);
    else next.add(k);
    selected = next;
  }

  /** 顶部“全选”同时显示模型选择进度与已禁用模型造成的部分可用状态。 */
  const filteredSelStats = $derived.by(() => {
    let total = 0;
    let sel = 0;
    let disabled = 0;
    for (const p of filtered) {
      if (!isTestable(p)) continue;
      for (const m of visibleModels(p)) {
        if (isModelDisabled(p, m.modelId)) {
          disabled++;
          continue;
        }
        total++;
        if (selected.has(selectionKey(activeTab, p.id, m.modelId))) sel++;
      }
    }
    return { total, sel, disabled };
  });

  function selectAllFiltered() {
    const next = new Set(selected);
    for (const p of filtered) {
      if (!isTestable(p)) continue;
      for (const m of visibleModels(p)) {
        if (!isModelDisabled(p, m.modelId)) next.add(selectionKey(activeTab, p.id, m.modelId));
      }
    }
    selected = next;
  }

  function invertFiltered() {
    const next = new Set(selected);
    for (const p of filtered) {
      if (!isTestable(p)) continue;
      for (const m of visibleModels(p)) {
        if (isModelDisabled(p, m.modelId)) continue;
        const k = selectionKey(activeTab, p.id, m.modelId);
        if (next.has(k)) next.delete(k);
        else next.add(k);
      }
    }
    selected = next;
  }

  function clearSelection() {
    selected = new Set();
  }

  /** 搜索从“有条件”变为“清空”时：自动展开所有含有已选模型的供应商，便于检查选中情况 */
  let prevSearchActive = $state(false);
  $effect(() => {
    const active = searchActive;
    if (prevSearchActive && !active) {
      const exp = { ...expanded };
      let changed = false;
      for (const tab of TABS) {
        for (const p of catalogs[tab.key]) {
          if (providerSelectedCount(p) > 0 && !exp[p.id]) {
            exp[p.id] = true;
            changed = true;
          }
        }
      }
      if (changed) expanded = exp;
    }
    prevSearchActive = active;
  });

  const totalSelected = $derived(selected.size);

  /** 当前标签页已选目标数 */
  const tabSelectedCount = $derived(
    catalogs[activeTab].reduce((acc, p) => acc + providerSelectedCount(p), 0),
  );

  let catalogRequest = 0;

  async function refreshAll(preserveCatalogState = false) {
    const request = ++catalogRequest;
    loading = true;
    if (!preserveCatalogState) loadError = null;
    try {
      const info = await getCcSwitchSource();
      if (request !== catalogRequest) return;
      if (!preserveCatalogState) source = info;
      if (info.error || !info.exists) {
        if (preserveCatalogState) throw new Error(info.error?.message ?? '找不到 cc-switch 数据库');
        return;
      }
      const [claude, codex, pi] = await Promise.all([
        loadProviderCatalog('claude'),
        loadProviderCatalog('codex'),
        loadProviderCatalog('pi'),
      ]);
      if (request !== catalogRequest) return;
      source = info;
      catalogs = { claude, codex, pi };
      loadError = null;
      migrateLegacyDisabledProviders(catalogs);
      if (!preserveCatalogState) {
        // 默认展开有内容的供应商（首个）
        const exp: Record<string, boolean> = {};
        for (const tab of TABS) {
          catalogs[tab.key].forEach((p, i) => {
            exp[p.id] = i === 0;
          });
        }
        expanded = exp;
      }
    } catch (e) {
      if (request !== catalogRequest) return;
      if (preserveCatalogState) throw e;
      loadError = errText(e);
    } finally {
      if (request === catalogRequest) loading = false;
    }
  }

  onMount(async () => {
    try {
      appInfo = await getAppInfo();
    } catch (e) {
      loadError = errText(e);
    }
    await refreshAll();
  });
</script>

<svelte:window onmousemove={onWindowMousemove} onmouseup={onWindowMouseup} />

<main>

  {#if loadError}
    <div class="banner err-banner">加载失败：{loadError}</div>
  {/if}

  <nav>
    {#each TABS as tab (tab.key)}
      <button
        class="tab"
        class:active={activeTab === tab.key}
        onclick={() => (activeTab = tab.key)}
      >
        {tab.label}
        <span class="tab-count">{catalogs[tab.key].length}</span>
      </button>
    {/each}
    <span class="nav-spacer"></span>
    <button
      class="tab"
      class:active={activeView === 'catalog'}
      onclick={() => (activeView = 'catalog')}
    >测试</button>
    <button
      class="tab"
      class:active={activeView === 'history'}
      onclick={() => (activeView = 'history')}
    >历史</button>
    <button
      class="tab"
      class:active={activeView === 'settings'}
      onclick={() => (activeView = 'settings')}
    >设置</button>
    <button
      class="tab"
      onclick={() => refreshAll()}
      disabled={loading}
      title="重新读取 cc-switch 数据源"
    >{loading ? '加载中…' : '重新加载'}</button>
  </nav>

  <div class="toolbar" style={activeView === 'catalog' ? '' : 'display:none;'}>
    <label class="filter" title="勾选＝选中当前筛选结果里全部可测试模型；取消＝清空">
      {#key activeTab}
        <input
          type="checkbox"
          checked={filteredSelStats.total > 0 && filteredSelStats.sel === filteredSelStats.total}
          indeterminate={filteredSelStats.disabled > 0 && filteredSelStats.total > 0 || (filteredSelStats.sel > 0 && filteredSelStats.sel < filteredSelStats.total)}
          disabled={filteredSelStats.total === 0}
          onchange={(e) => (e.currentTarget.checked ? selectAllFiltered() : clearSelection())}
        />
      {/key}
      全选
    </label>
    <button class="btn sm" onclick={invertFiltered}>反选</button>
    <button class="btn sm" onclick={clearSelection}>清空</button>
    <button
      class="btn sm"
      onclick={() => {
        const anyClosed = filtered.some((p) => isTestableBase(p) && !expanded[p.id]);
        const exp: Record<string, boolean> = { ...expanded };
        for (const p of filtered) {
          if (isTestableBase(p)) exp[p.id] = anyClosed;
        }
        expanded = exp;
      }}
      title="在当前筛选结果中切换全部展开/全部折叠"
    >
      {filtered.some((p) => isTestableBase(p) && !expanded[p.id]) ? '全部展开' : '全部折叠'}
    </button>
    <label class="filter">
      <input
        type="checkbox"
        checked={statusFilter === 'ready'}
        onchange={(e) => (statusFilter = e.currentTarget.checked ? 'ready' : 'all')}
      />
      只看可测试
    </label>
    <span class="spacer"></span>
    <input
      class="search"
      type="search"
      placeholder="搜索：多关键词，空格分隔需同时满足…"
      bind:value={search}
    />
    <button class="btn sm" class:active={catalogOpen} onclick={() => (catalogOpen = !catalogOpen)}>
      {catalogOpen ? '收起目录' : '打开目录'}
    </button>
    <button
      class="btn sm"
      class:active={panelOpen}
      onclick={() => {
        panelOpen = !panelOpen;
        if (panelOpen) catalogOpen = false; // 打开测试面板时默认收起目录，避免挤占空间
      }}
    >
      {panelOpen ? '收起测试面板' : '打开测试面板'}
    </button>
  </div>

  <section
    class="content"
    style={activeView !== 'catalog' || !catalogOpen
      ? 'display:none;'
      : panelOpen
        ? `height:${dirHeight}px; flex:0 1 auto;`
        : 'flex:1;'}
  >
    {#if source?.error || loadError}
      <p class="empty">数据源不可用，无法加载供应商目录。</p>
    {:else if currentList.length === 0}
      <p class="empty">该类型下暂无供应商（cc-switch 中未配置）。</p>
    {:else if filtered.length === 0}
      <p class="empty">无匹配结果。</p>
    {:else}
      {#each filtered as p (p.id)}
        <div class="provider" class:disabled={!isTestable(p)}>
          <div class="prov-row" role="group" aria-label={`供应商 ${p.name}`}
            oncontextmenu={(event) => onProviderContextMenu(event, p)}>
            {#if isTestable(p)}
              <input
                type="checkbox"
                class="prov-check"
                checked={providerCheckState(p) === 'all'}
                indeterminate={providerCheckState(p) === 'some'}
                disabled={!isTestable(p) || visibleModels(p).every((m) => isModelDisabled(p, m.modelId))}
                onchange={() => toggleProvider(p)}
                title={!isTestable(p) ? '站点已禁用测试' : visibleModels(p).every((m) => isModelDisabled(p, m.modelId)) ? '当前可见模型均已禁用' : '全选 / 取消该站点未禁用的模型'}
              />
            {:else}
              <span class="check-placeholder"></span>
            {/if}

            <button
              class="expand"
              onclick={() => (expanded[p.id] = !expanded[p.id])}
              title={expanded[p.id] ? '收起模型列表' : '展开模型列表'}
            >
              {expanded[p.id] ? '▾' : '▸'}
            </button>

            <span
              class="prov-name"
              role="button"
              tabindex="0"
              onkeydown={(e) => {
                if (e.key === 'Enter') expanded[p.id] = !expanded[p.id];
              }}
              onclick={() => (expanded[p.id] = !expanded[p.id])}
              title="点击展开/收起模型列表"
            >{p.name}</span>
            <span
              class="mono muted prov-id"
              role="button"
              tabindex="0"
              onkeydown={(e) => {
                if (e.key === 'Enter') expanded[p.id] = !expanded[p.id];
              }}
              onclick={() => (expanded[p.id] = !expanded[p.id])}
              title="点击展开/收起模型列表"
            >{p.id}</span>

            {#if isTestableBase(p)}
              <button
                type="button"
                class="badge badge-toggle {isProviderDisabled(p) ? 'gray' : 'ok'}"
                onclick={() => toggleProviderDisabled(p)}
                title={isProviderDisabled(p) ? '点击重新启用此站点下的模型测试' : '点击禁用此站点下所有模型测试'}
              >{isProviderDisabled(p) ? '禁用测试' : p.statusLabel}</button>
            {:else}
              <span class="badge {statusClass(p.status)}">{p.statusLabel}</span>
            {/if}
            {#if isTestable(p)}
              <span class="badge">{protocolLabel(p.protocol)}</span>
              <span class="badge">{p.credentialLabel}</span>
              {#if p.candidateEndpointCount > 0}
                <span class="badge" title="另有 {p.candidateEndpointCount} 个候选端点（默认仅测主端点）">+{p.candidateEndpointCount} 候选</span>
              {/if}
            {/if}

            <span class="spacer"></span>
            {#if p.warnings.length > 0}
              <span
    class="warn-dot"
    title={p.warnings.join('\n')}
  >⚠</span>
            {/if}
            <span class="muted models-count">{
              searchActive && !providerMatches(p)
                ? `${visibleModels(p).length}/${p.models.length} 模型`
                : `${p.models.length} 模型`
            }{providerSelectedCount(p) > 0 ? ` · 已选 ${providerSelectedCount(p)}` : ''}</span>
            <button type="button" class="btn sm provider-actions" disabled={loading}
              title="供应商操作（也可右键）" aria-label={`${p.name} 的供应商操作`}
              aria-haspopup="menu" aria-expanded={providerMenu?.app === activeTab && providerMenu.provider.id === p.id}
              onclick={(event) => openProviderMenu(p, event.currentTarget)}
              onkeydown={(event) => {
                if (event.key === 'ContextMenu' || (event.shiftKey && event.key === 'F10')) {
                  event.preventDefault();
                  openProviderMenu(p, event.currentTarget);
                }
              }}>⋯</button>
          </div>

          {#if p.error}
            <div class="prov-detail err-text">错误：{p.error}</div>
          {/if}

          {#if (searchActive || expanded[p.id]) && visibleModels(p).length > 0}
            <div class="models">
              {#each visibleModels(p) as m (m.modelId)}
                <label class="model-row" class:off={!isTestable(p) || isModelDisabled(p, m.modelId)}>
                  {#if isTestable(p) && !isModelDisabled(p, m.modelId)}
                    <input
                      type="checkbox"
                      checked={selected.has(selectionKey(activeTab, p.id, m.modelId))}
                      onchange={() => toggleModel(p, m.modelId)}
                    />
                  {:else}
                    <span class="check-placeholder"></span>
                  {/if}
                  <span class="mono model-id">{m.modelId}</span>
                  {#if m.displayName && m.displayName !== m.modelId}
                    <span class="muted model-display">{m.displayName}</span>
                  {/if}
                  {#if isTestableBase(p)}
                    <button
                      type="button"
                      class="model-disable"
                      class:disabled={isModelDisabled(p, m.modelId)}
                      disabled={!isTestable(p)}
                      aria-label={isModelDisabled(p, m.modelId) ? `重新启用 ${m.modelId}` : `禁用 ${m.modelId}`}
                      title={!isTestable(p) ? '请先启用站点，才能单独管理模型' : isModelDisabled(p, m.modelId) ? '此模型已禁用测试；点击重新启用' : '仅禁用此模型的后续测试'}
                      onclick={(event) => {
                        event.preventDefault();
                        event.stopPropagation();
                        toggleModelDisabled(p, m.modelId);
                      }}
                    >{isModelDisabled(p, m.modelId) ? '已禁用 · 启用' : '禁用测试'}</button>
                  {/if}
                  <span class="spacer model-spacer"></span>
                  <button
                    type="button"
                    class="emu-toggle"
                    class:on={emulationOf(p, m) !== ''}
                    onclick={(e) => {
                      e.preventDefault();
                      openEmuMenu = openEmuMenu === selectionKey(activeTab, p.id, m.modelId) ? null : selectionKey(activeTab, p.id, m.modelId);
                    }}
                    title="客户端仿真：选择模拟的官方客户端指纹（可跨协议选择）"
                  >{emulationOf(p, m) === '' ? '🎭 仿真' : `🎭 ${emulationOf(p, m)}`}</button>
                  {#if openEmuMenu === selectionKey(activeTab, p.id, m.modelId)}
                    <div class="emu-menu" role="menu">
                      {#each EMU_PROFILES as opt (opt.value)}
                        <button
                          type="button"
                          class:current={emulationOf(p, m) === opt.value}
                          onclick={(e) => {
                            e.preventDefault();
                            setEmulation(p, m, opt.value);
                          }}
                        >{emulationOf(p, m) === opt.value ? '✓ ' : ''}{opt.label}</button>
                      {/each}
                    </div>
                  {/if}
                </label>
              {/each}
            </div>
          {/if}
        </div>
      {/each}
    {/if}
  </section>

  {#if activeView === 'catalog' && panelOpen && catalogOpen}
    <button type="button"
      class="splitter"
      aria-label="拖动调整目录区高度"
      onmousedown={startDirResize}
      title="拖动调整目录区高度"
    ></button>
  {/if}
  <div
    class="test-area"
    style:display={activeView === 'catalog' && panelOpen ? 'flex' : 'none'}
  >
      {#if !(source?.error || loadError)}
        <TestPanel
        app={activeTab}
        catalog={() => catalogs[activeTab]}
        selected={() => selected}
        emuOverrides={emuOverrides}
      />
      {:else}
        <p class="empty">数据源不可用</p>
      {/if}
  </div>

  {#if activeView === 'history'}
    <HistoryPanel />
  {:else if activeView === 'settings'}
    <SettingsPanel {source} {theme} onThemeChanged={changeTheme} onSourceChanged={onSourceChanged} />
  {/if}

  <footer>
    <span>
      当前标签页已选 <b>{tabSelectedCount}</b> 个测试目标
      {#if totalSelected !== tabSelectedCount}
        （全部标签页共 {totalSelected}）
      {/if}
    </span>
    <span class="foot-status">
      {#if source}
        <span
          class="badge {source.error ? 'err' : 'ok'}"
          title={source.error ? source.error.message : source.path}
        >{source.error ? '数据源异常' : '已连接'}</span>
        {#if !source.error}
          <span
            class="badge"
            class:warn={!!source.schemaWarning}
            title={source.schemaWarning ?? ''}
          >schema {source.schemaVersion}{source.schemaWarning ? ' · 未验证' : ''}</span>
        {/if}
      {/if}
      {#if appInfo}<span class="version">v{appInfo.version} ({appInfo.commit})</span>{/if}
    </span>
  </footer>
</main>

{#if providerMenu}
  {#key providerMenu}
    <ProviderCopyMenu x={providerMenu.x} y={providerMenu.y} blocked={providerCopyBlocked(providerMenu.provider)}
      onChoose={openProviderCopy} onClose={closeProviderMenu} />
  {/key}
{/if}
{#if copySource}
  <ProviderCopyDialog sourceApp={copySource.app} sourceId={copySource.provider.id}
    sourceName={copySource.provider.name} sourceProtocol={copySource.provider.protocol}
    onClose={closeProviderCopy} onCommitted={() => refreshAll(true)} />
{/if}

<style>
  :global(html, body) {
    margin: 0;
    padding: 0;
    height: 100%;
    font-family: 'Segoe UI', 'Microsoft YaHei', system-ui, sans-serif;
    font-size: 14px;
    color: var(--text);
    background: light-dark(#f5f6f8, #181d27);
  }
  main {
    display: flex;
    flex-direction: column;
    height: 100vh;
    padding: 12px 16px;
    box-sizing: border-box;
    gap: 10px;
  }
  .version { color: light-dark(#8a93a5, #a9b5c8); font-size: 12px; }
  .badge {
    background: light-dark(#e8ebf0, #353f50); border-radius: 10px; padding: 2px 10px;
    font-size: 12px; white-space: nowrap;
  }
  .badge.ok { background: light-dark(#d9f2e0, #284537); color: light-dark(#1a7a3c, #83d8a1); }
  .badge.err { background: light-dark(#fbe0e0, #553438); color: light-dark(#b03030, #ffa1a1); }
  .badge.warn { background: light-dark(#fdf0d9, #4a3a25); color: light-dark(#9a6b0f, #f4c76d); }
  .badge.gray { background: light-dark(#e8ebf0, #353f50); color: light-dark(#6b7385, #afbacd); }
  .badge.orange { background: light-dark(#fde8d3, #503825); color: light-dark(#a05a12, #f1b67b); }
  .badge-toggle { border: none; cursor: pointer; }
  .badge-toggle:hover { filter: brightness(0.94); }
  .mono { font-family: Consolas, 'Cascadia Mono', monospace; font-size: 12px; }
  .muted { color: light-dark(#8a93a5, #a9b5c8); }
  .btn {
    border: 1px solid light-dark(#c9cfda, #536077); background: var(--surface); border-radius: 6px;
    padding: 5px 14px; cursor: pointer; font-size: 13px;
  }
  .btn:hover:not(:disabled) { background: light-dark(#f0f2f6, #262e3d); }
  .btn:disabled { color: light-dark(#aab1bf, #708098); cursor: default; }
  .btn.sm { padding: 3px 10px; font-size: 12px; }
  .banner { border-radius: 6px; padding: 8px 12px; font-size: 13px; }
  .err-banner { background: light-dark(#fbe0e0, #553438); color: light-dark(#b03030, #ffa1a1); }
  nav { display: flex; gap: 4px; border-bottom: 1px solid var(--border); }
  .nav-spacer { flex: 1; }
  .tab {
    border: none; background: transparent; padding: 8px 16px; font-size: 14px;
    cursor: pointer; color: light-dark(#5a6375, #b5c0d0); border-bottom: 2px solid transparent; margin-bottom: -1px;
  }
  .tab.active { color: var(--text); font-weight: 600; border-bottom-color: light-dark(#3b6ef6, #6b92ff); }
  .tab-count {
    background: light-dark(#e8ebf0, #353f50); border-radius: 9px; padding: 1px 7px; font-size: 11px;
    margin-left: 4px; color: light-dark(#5a6375, #b5c0d0);
  }
  .toolbar { display: flex; align-items: center; gap: 10px; flex-wrap: wrap; }
  .search {
    flex: 0 1 320px; border: 1px solid light-dark(#c9cfda, #536077); border-radius: 6px;
    padding: 6px 10px; font-size: 13px; background: var(--surface);
  }
  .filter { display: flex; align-items: center; gap: 5px; font-size: 13px; color: light-dark(#5a6375, #b5c0d0); }
  .spacer { flex: 1; }
  .content {
    flex: 1; overflow: auto; background: var(--surface);
    border: 1px solid light-dark(#e3e6ec, #3c4658); border-radius: 8px; padding: 6px 0;
  }
  .splitter {cursor: row-resize; border: none; background: light-dark(#e3e6ec, #3c4658); padding: 0;
    height: 7px; cursor: row-resize; border-radius: 3px;
    background: light-dark(#dfe3ea, #424d60); flex: none;
  }
  .splitter:hover { background: light-dark(#3b6ef6, #365bb7); }
  .test-area {
    flex: 1; flex-direction: column; min-height: 200px; overflow: auto; background: var(--surface);
    border: 1px solid light-dark(#e3e6ec, #3c4658); border-radius: 8px; padding: 10px 12px;
  }
  .btn.active { background: light-dark(#e4edfb, #2d4062); border-color: light-dark(#3b6ef6, #6b92ff); color: light-dark(#2a5aa8, #a2c3ff); }
  .provider { border-bottom: 1px solid light-dark(#f0f2f5, #181d27); padding: 3px 14px; }
  .provider:last-child { border-bottom: none; }
  .provider.disabled { opacity: 0.62; }
  .prov-row { display: flex; align-items: center; gap: 8px; min-height: 24px; }
  .provider-actions { flex: none; line-height: 1; color: var(--text); }
  .prov-check { width: 15px; height: 15px; cursor: pointer; }
  .check-placeholder { width: 15px; flex: none; }
  .expand {
    border: none; background: transparent; cursor: pointer; color: light-dark(#5a6375, #b5c0d0);
    width: 22px; padding: 0; font-size: 12px;
  }
  .prov-name { font-weight: 600; cursor: pointer; }
  .prov-name:hover { color: light-dark(#3b6ef6, #6b92ff); }
  .prov-id { cursor: pointer; }
  .prov-id:hover { color: light-dark(#3b6ef6, #6b92ff); }
  .models-count { font-size: 12px; white-space: nowrap; }
  .model-disable {
    border: 1px solid var(--border); border-radius: 10px; background: var(--surface);
    padding: 1px 8px; color: light-dark(#6b7385, #afbacd); cursor: pointer; font-size: 11px; white-space: nowrap;
  }
  .model-disable:hover { border-color: light-dark(#3b6ef6, #6b92ff); color: light-dark(#3b6ef6, #a2c3ff); }
  .model-disable.disabled { background: light-dark(#e8ebf0, #353f50); color: light-dark(#6b7385, #afbacd); }
  .model-disable:disabled { opacity: 0.5; cursor: not-allowed; }
  .prov-id { max-width: 260px; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .models-count { font-size: 12px; white-space: nowrap; }
  .prov-detail {
    font-size: 12px; margin: 1px 0 1px 45px;
    overflow: hidden; text-overflow: ellipsis; white-space: nowrap;
  }
  .err-text { color: light-dark(#b03030, #ffa1a1); }
  .warn-dot { color: light-dark(#9a6b0f, #f4c76d); cursor: help; font-size: 13px; flex: none; }
  .models { margin: 2px 0 2px 45px; display: flex; flex-direction: column; gap: 0; }
  .model-row {
    display: flex; align-items: center; gap: 8px; padding: 2px 8px;
    border-radius: 5px; cursor: pointer; font-size: 13px;
  }
  .model-row:hover { background: light-dark(#f4f6fa, #293243); }
  .model-row.off { cursor: default; opacity: 0.6; }
  .model-row input { width: 14px; height: 14px; cursor: pointer; }
  .model-spacer { flex: 1; }
  .emu-toggle {
    border: 1px solid var(--border); background: var(--surface); border-radius: 10px;
    padding: 1px 8px; font-size: 11px; color: light-dark(#8a93a5, #a9b5c8); cursor: pointer;
    white-space: nowrap; flex: none;
  }
  .emu-toggle:hover:not(:disabled) { border-color: light-dark(#3b6ef6, #6b92ff); color: light-dark(#3b6ef6, #6b92ff); }
  .emu-toggle.on {
    background: light-dark(#e4edfb, #2d4062); border-color: light-dark(#3b6ef6, #6b92ff); color: light-dark(#2a5aa8, #a2c3ff); font-weight: 600;
  }
  .emu-toggle:disabled { opacity: 0.4; cursor: not-allowed; }
  .model-row { position: relative; }
  .emu-menu {
    position: absolute; right: 4px; top: 100%; z-index: 30;
    background: var(--surface); border: 1px solid var(--border); border-radius: 6px;
    box-shadow: 0 4px 14px rgba(20, 30, 60, 0.14);
    display: flex; flex-direction: column; min-width: 130px; padding: 3px;
  }
  .emu-menu button {
    border: none; background: none; text-align: left;
    padding: 5px 10px; font-size: 12px; color: light-dark(#3c4457, #ccd5e4); cursor: pointer;
    border-radius: 4px; white-space: nowrap;
  }
  .emu-menu button:hover { background: light-dark(#eef3fc, #303d55); color: light-dark(#2a5aa8, #a2c3ff); }
  .emu-menu button.current { color: light-dark(#2a5aa8, #a2c3ff); font-weight: 600; }
  .model-id { font-size: 12.5px; }
  .model-display { font-size: 12px; }
  .empty { text-align: center; color: light-dark(#8a93a5, #a9b5c8); padding: 40px 0; }
  footer {
    display: flex; justify-content: space-between; align-items: center;
    font-size: 13px; color: light-dark(#3c4457, #ccd5e4);
  }
  .foot-status { display: flex; align-items: center; gap: 8px; }
</style>
