import { t } from '$lib/i18n/i18n.svelte';
import { rpc, type Rule } from '$lib/ipc/client';
import { halfway, toasts } from './ui.svelte';
import { begin } from './undo';

/** A query on its way from the search form or a message to the filter editor in the settings. */
export const drafted = $state<{ query: string | null }>({ query: null });

/** A filter on its way through the mail that is already here. The work goes on when the page is left. */
class Applying {
  /** The number of the filter. */
  running = $state<number | null>(null);
  /** Goes up when one is through: what there is to say about it can have changed. */
  rounds = $state(0);

  async start(rule: Rule): Promise<void> {
    if (this.running !== null) return;
    this.running = rule.id;
    const doing = begin();
    try {
      const { undo, count, error } = await rpc('rules.run', { rule_id: rule.id });
      if (count === 0) toasts.show(t('filters.noConversationThatIsAlreadyHere'));
      else doing.report(t('filters.filterAppliedToCountConversations', { count }), [undo]);
      halfway(error);
    } catch (e) {
      toasts.error(e);
    }
    doing.end();
    this.running = null;
    this.rounds++;
  }
}
export const applying = new Applying();
