<script lang="ts">
  import { onMount } from 'svelte';

  let { x, y, blocked, onChoose, onClose }: {
    x: number;
    y: number;
    blocked: string | null;
    onChoose: () => void;
    onClose: (restoreFocus: boolean) => void;
  } = $props();
  let menu: HTMLDivElement;
  let item: HTMLButtonElement;
  let left = $state(0);
  let top = $state(0);

  onMount(() => {
    left = Math.max(4, Math.min(x, window.innerWidth - menu.offsetWidth - 4));
    top = Math.max(4, Math.min(y, window.innerHeight - menu.offsetHeight - 4));
    item.focus();
  });
</script>

<svelte:window
  onpointerdown={(event) => { if (!menu.contains(event.target as Node)) onClose(false); }}
  onresize={() => onClose(true)}
/>

<div id="provider-copy-menu" class="menu" role="menu" aria-label="供应商操作" bind:this={menu}
  style:left={`${left}px`} style:top={`${top}px`}>
  <button type="button" role="menuitem" aria-disabled={blocked !== null} bind:this={item}
    onclick={() => { if (blocked === null) onChoose(); }}
    onkeydown={(event) => {
      if (event.key === 'Escape' || event.key === 'Tab') {
        if (event.key === 'Escape') event.preventDefault();
        onClose(true);
      }
    }}>
    复制供应商到其他客户端…
    {#if blocked}<small>{blocked}</small>{/if}
  </button>
</div>

<style>
  .menu {
    position: fixed; z-index: 1000; padding: 4px;
    max-width: calc(100vw - 8px); box-sizing: border-box;
    color: var(--text); background: var(--surface); border: 1px solid var(--border);
    border-radius: 6px; box-shadow: 0 6px 20px rgb(0 0 0 / 22%);
  }
  button {
    display: block; width: 100%; padding: 6px 10px; color: inherit; font: inherit;
    background: transparent; border: none; border-radius: 4px; text-align: left; cursor: pointer;
  }
  button:hover, button:focus-visible { background: var(--surface-hover); }
  button[aria-disabled='true'] { cursor: not-allowed; }
  small { display: block; margin-top: 3px; color: light-dark(#5a6375, #b5c0d0); }
</style>
