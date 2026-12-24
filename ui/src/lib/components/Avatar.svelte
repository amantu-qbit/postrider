<script lang="ts">
  import { hue, initials } from '$lib/util/format';
  let { name, email, size = 36 }: { name: string; email: string; size?: number } = $props();
  const h = $derived(hue(email));
</script>

<span class="avatar" style="--h:{h};--s:{size}px" aria-hidden="true">{initials(name, email)}</span>

<style>
  .avatar {
    display: inline-grid; place-items: center; flex: none; width: var(--s); height: var(--s); border-radius: 50%;
    font-size: calc(var(--s) * 0.38); font-weight: 600; letter-spacing: 0.02em;
    background: oklch(0.88 0.06 var(--h)); color: oklch(0.36 0.09 var(--h));
  }
  :global([data-theme='dark']) .avatar { background: oklch(0.38 0.06 var(--h)); color: oklch(0.9 0.06 var(--h)); }
</style>
