<script lang="ts">
  // A form in a window of its own.
  import type { Snippet } from 'svelte';
  import Form from './Form.svelte';
  import Modal from './Modal.svelte';

  interface Props {
    title: string;
    /** What the button does, as a verb. */
    confirm: string;
    /** Something was entered that closing would throw away. */
    dirty: boolean;
    danger?: boolean;
    disabled?: boolean;
    wide?: boolean;
    /** The window closes when this is done, unless it answers `false` because a field needs attention. What it throws is shown. */
    onsubmit: () => Promise<boolean | void>;
    onclose: () => void;
    children: Snippet;
    /** Next to the buttons, for something else that can be done. */
    extra?: Snippet;
  }
  let { title, confirm, dirty, danger = false, disabled = false, wide = false, onsubmit, onclose, children, extra }: Props = $props();
  let window: Modal;
  let busy = $state(false);
</script>

<Modal bind:this={window} {title} dirty={dirty && !busy} {wide} {onclose}>
  <Form label={title} {confirm} {danger} {disabled} bind:busy {onsubmit} ondone={onclose} oncancel={() => window.close()} {children} {extra} />
</Modal>
