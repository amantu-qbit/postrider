<script lang="ts">
  import { t } from '$lib/i18n/i18n.svelte';
  // A message to start others from.
  import Field from '$lib/components/form/Field.svelte';
  import FormDialog from '$lib/components/form/FormDialog.svelte';
  import RichField from '$lib/components/form/RichField.svelte';
  import type { Template } from '$lib/ipc/client';
  import { app } from '$lib/state/app.svelte';
  import { saveTemplate } from '$lib/state/templates';
  import { untrack } from 'svelte';

  /** `null` for a new one. */
  let { template, onclose }: { template: Template | null; onclose: () => void } = $props();

  const old = untrack(() => template);
  let name = $state(old?.name ?? '');
  let subject = $state(old?.subject ?? '');
  let html = $state(old?.html ?? '');
  const result = $derived<Template>({ id: old?.id ?? 0, name: name.trim(), subject: subject.trim(), html });
  const initial = untrack(() => JSON.stringify(result));
  const dirty = $derived(JSON.stringify(result) !== initial);

  let tried = $state(false);
  // It is found by its name, in the menu and in the command palette.
  const wrong = $derived(name.trim() === '' ? t('writing.giveItAName') : app.templates.some((t) => t.id !== old?.id && t.name.toLowerCase() === name.trim().toLowerCase()) ? t('writing.anotherTemplateHasThisName') : null);
  async function save(): Promise<boolean> {
    tried = true;
    if (wrong) return false;
    if (dirty) await saveTemplate(result);
    return true;
  }
</script>

<FormDialog title={old ? t('writing.editTemplate') : t('writing.newTemplate')} confirm={t('common.save')} {dirty} wide onsubmit={save} {onclose}>
  <Field label={t('common.name')} bind:value={name} autofocus hint={t('writing.onlyYouSeeIt')} error={tried ? wrong : null} />
  <Field label={t('common.subject')} bind:value={subject} />
  <RichField label={t('writing.text')} html={old?.html ?? ''} onchange={(h) => (html = h)} />
</FormDialog>
