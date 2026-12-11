<script lang="ts" module>
  import type { TargetSourceRef } from '../lib/testRunner';

  export type CopyMenu = { x: number; y: number; sources: TargetSourceRef[] };

  export function modelMenu(event: MouseEvent, sources: TargetSourceRef[]): CopyMenu {
    event.preventDefault();
    const unique = [...new Map(sources.filter((source) => source.clientModel)
      .map((source) => [source.clientModel, source])).values()];
    return { x: event.clientX, y: event.clientY, sources: unique };
  }
</script>

<script lang="ts">
  import { tick } from 'svelte';

  let { menu, onClose }: { menu: CopyMenu; onClose: () => void } = $props();
  let panel: HTMLDivElement;
  let position = $state({ left: 0, top: 0 });
  let message = $state('');
  let timer: ReturnType<typeof setTimeout> | undefined;

  $effect(() => {
    const { x, y } = menu;
    message = '';
    clearTimeout(timer);
    void tick().then(() => {
      if (!panel?.isConnected) return;
      position = {
        left: Math.max(4, Math.min(x, window.innerWidth - panel.offsetWidth - 4)),
        top: Math.max(4, Math.min(y, window.innerHeight - panel.offsetHeight - 4)),
      };
      (panel.querySelector('button') ?? panel).focus();
    });
    return () => clearTimeout(timer);
  });

  async function copy(text: string) {
    try {
      await navigator.clipboard.writeText(text);
      message = '已复制';
      timer = setTimeout(onClose, 750);
    } catch {
      message = '复制失败，可选中下方模型全称手动复制';
    }
  }
</script>

<svelte:window
  onpointerdown={(event) => { if (!panel?.contains(event.target as Node)) onClose(); }}
  onresize={onClose}
  onkeydown={(event) => { if (event.key === 'Escape') { event.preventDefault(); onClose(); } }}
/>

<div class="copy-menu" role="group" aria-label="模型全称" tabindex="-1" bind:this={panel}
  style:left={`${position.left}px`} style:top={`${position.top}px`}>
  {#each menu.sources as source (source.clientModel)}
    <button type="button" onclick={() => copy(source.clientModel!)} title={source.clientModel ?? ''}>
      复制模型全称{menu.sources.length > 1 ? ` · ${source.providerName}` : ''}
    </button>
  {:else}
    <div class="notice">没有可复制的客户端模型全称</div>
  {/each}
  {#if message}
    <div class="notice" role="status">{message}</div>
    {#if message !== '已复制'}
      {#each menu.sources as source (source.clientModel)}
        <input readonly value={source.clientModel} aria-label="模型全称" />
      {/each}
    {/if}
  {/if}
</div>

<style>
  .copy-menu {
    position: fixed;
    z-index: 1000;
    min-width: 160px;
    max-width: min(420px, calc(100vw - 8px));
    max-height: calc(100vh - 8px);
    overflow: auto;
    padding: 4px;
    color: var(--text);
    background: var(--surface);
    border: 1px solid var(--border);
    border-radius: 6px;
    box-shadow: 0 6px 20px rgb(0 0 0 / 22%);
  }
  button {
    display: block;
    width: 100%;
    padding: 6px 10px;
    color: inherit;
    background: transparent;
    border: none;
    border-radius: 4px;
    text-align: left;
    cursor: pointer;
  }
  button:hover, button:focus-visible { background: var(--surface-hover); }
  .notice { padding: 6px 10px; font-size: 12px; }
  input { box-sizing: border-box; width: 100%; }
</style>
