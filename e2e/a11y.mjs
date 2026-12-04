// Accessibility checks with axe-core: the rules of WCAG 2.2
// levels A and AA plus axe's best practices, run on the real app through WebDriver.

import { readFileSync } from 'node:fs';
import { createRequire } from 'node:module';

const AXE = readFileSync(createRequire(import.meta.url).resolve('axe-core/axe.min.js'), 'utf8');
const TAGS = ['wcag2a', 'wcag2aa', 'wcag21a', 'wcag21aa', 'wcag22a', 'wcag22aa', 'best-practice'];

/**
 * Violations on the current screen, as `{ id, impact, help, targets }`. axe is evaluated
 * through WebDriver: the app's CSP allows no injected script elements.
 */
export async function audit(wd) {
  return wd.execute(`
    if (!window.axe) {
      ${AXE}
    }
    const result = await window.axe.run(document, {
      runOnly: { type: 'tag', values: ${JSON.stringify(TAGS)} },
      resultTypes: ['violations'],
    });
    return result.violations.map((v) => ({
      id: v.id,
      impact: v.impact,
      help: v.help,
      targets: v.nodes.slice(0, 5).map((n) => n.target.join(' ') + ' – ' + (n.failureSummary ?? '').split('\\n').slice(1, 3).join(' ')),
    }));`);
}
