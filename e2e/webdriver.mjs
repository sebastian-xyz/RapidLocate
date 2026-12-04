// The few W3C WebDriver commands the end-to-end test needs, over plain fetch – no dependency.
// Spec: https://www.w3.org/TR/webdriver2/

const ELEMENT = 'element-6066-11e4-a52e-4f735466cecf';

/** Key values of the W3C WebDriver spec. */
export const KEY = {
  tab: '\uE004',
  enter: '\uE007',
  shift: '\uE008',
  control: '\uE009',
  escape: '\uE00C',
  f1: '\uE031',
};

export class WebDriver {
  /** @param {string} base @param {string} session */
  constructor(base, session) {
    this.base = `${base}/session/${session}`;
  }

  /** Starts the app under WebKitWebDriver (Linux; Windows would go through msedgedriver). */
  static async start(base, binary, args = []) {
    const { sessionId } = await request('POST', `${base}/session`, {
      capabilities: { alwaysMatch: { 'webkitgtk:browserOptions': { binary, args } } },
    });
    return new WebDriver(base, sessionId);
  }

  command(method, path, body) {
    return request(method, `${this.base}${path}`, body);
  }

  async find(xpath) {
    const element = await this.command('POST', '/element', { using: 'xpath', value: xpath });
    return element[ELEMENT];
  }

  async findAll(xpath) {
    const elements = await this.command('POST', '/elements', { using: 'xpath', value: xpath });
    return elements.map((e) => e[ELEMENT]);
  }

  click(element) {
    return this.command('POST', `/element/${element}/click`, {});
  }

  type(element, text) {
    return this.command('POST', `/element/${element}/value`, { text });
  }

  /**
   * Presses keys on whatever has the focus, as a person would: each entry is a key, or keys
   * held together (`[KEY.shift, KEY.tab]`).
   */
  async press(...keys) {
    for (const chord of keys) {
      const held = Array.isArray(chord) ? chord : [chord];
      const actions = [
        ...held.map((value) => ({ type: 'keyDown', value })),
        ...held.toReversed().map((value) => ({ type: 'keyUp', value })),
      ];
      await this.command('POST', '/actions', { actions: [{ type: 'key', id: 'keyboard', actions }] });
    }
  }

  text(element) {
    return this.command('GET', `/element/${element}/text`);
  }

  /** Runs `script` in the page; it may `return` a value or a promise. */
  execute(script, ...args) {
    return this.command('POST', '/execute/sync', { script, args });
  }

  async screenshot() {
    return Buffer.from(await this.command('GET', '/screenshot'), 'base64');
  }

  /** Waits until `check` returns something truthy, and returns it. */
  async waitFor(check, what, timeoutMs = 15000) {
    const end = Date.now() + timeoutMs;
    let lastError;
    while (Date.now() < end) {
      try {
        const value = await check();
        if (value) return value;
      } catch (error) {
        lastError = error;
      }
      await new Promise((resolve) => setTimeout(resolve, 100));
    }
    throw new Error(`Timed out waiting for ${what}${lastError ? `: ${lastError.message}` : ''}`);
  }

  /** Waits for an element and clicks it. */
  async clickWhenReady(xpath) {
    const element = await this.waitFor(() => this.find(xpath), xpath);
    await this.click(element);
  }

  /** Waits until the page shows `text` anywhere. */
  waitForText(text, timeoutMs) {
    return this.waitFor(
      async () => (await this.execute('return document.body.innerText')).includes(text),
      `"${text}"`,
      timeoutMs,
    );
  }

  quit() {
    return this.command('DELETE', '', undefined).catch(() => {});
  }
}

/** XPath string literal for any text, quotes included. */
export function literal(text) {
  if (!text.includes("'")) return `'${text}'`;
  return `concat('${text.split("'").join(`', "'", '`)}')`;
}

async function request(method, url, body) {
  const response = await fetch(url, {
    method,
    headers: body === undefined ? {} : { 'content-type': 'application/json' },
    body: body === undefined ? undefined : JSON.stringify(body),
  });
  const json = await response.json();
  if (!response.ok) throw new Error(`${method} ${url}: ${json.value?.error} – ${json.value?.message}`);
  return json.value;
}
