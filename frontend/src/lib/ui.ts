import type { Messages } from '../i18n';

/** Localised `ui` strings for client scripts, emitted by BaseLayout. */
export const ui: Messages['ui'] = JSON.parse(document.getElementById('ui-messages')?.textContent ?? '{}');
