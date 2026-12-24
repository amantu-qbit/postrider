// Texts to start a message from. No event tells that they have changed, so the answers are taken over.
import { rpc, type Template } from '$lib/ipc/client';
import { app } from './app.svelte';

const others = (id: number) => app.templates.filter((t) => t.id !== id);
const put = (t: Template) => { app.templates = [...others(t.id), t].sort((a, b) => a.name.localeCompare(b.name)); };

export async function saveTemplate(t: Template): Promise<Template> {
  const saved = await rpc('templates.save', t);
  put(saved);
  return saved;
}
/** It is gone at once, and comes back if it could not be deleted. */
export async function deleteTemplate(t: Template): Promise<void> {
  app.templates = others(t.id);
  try {
    await rpc('templates.delete', { template_id: t.id });
    // An event that was asked for before that can have brought it back.
    app.templates = others(t.id);
  } catch (e) {
    put(t);
    throw e;
  }
}
