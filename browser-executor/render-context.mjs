import { BrowserRequestError } from './lib.mjs';

// Each admitted offline job owns one disposable context. A disconnected
// client or a stuck Chromium command must not occupy a render slot forever.
export async function renderContext(browser, options, response, render,
  seconds = Number(process.env.BROWSER_RENDER_TIMEOUT_SECONDS || 30)) {
  let context;
  let stopped = false;
  let timer;
  let disconnect;
  const stop = new Promise((_, reject) => {
    disconnect = () => reject(new BrowserRequestError('render_cancelled', 'Client disconnected.', 499));
    response?.once('close', disconnect);
    if (response?.destroyed) disconnect();
    const duration = Number.isFinite(seconds) && seconds >= 0 ? seconds : 30;
    if (duration === 0) return;
    const end = performance.now() + duration * 1000;
    const expire = () => {
      const remaining = end - performance.now();
      if (remaining > 0) timer = setTimeout(expire, Math.min(remaining, 0x7fffffff));
      else reject(new BrowserRequestError('render_timeout', 'Browser rendering timed out.', 504));
    };
    expire();
  });
  const close = async () => {
    const current = context;
    context = undefined;
    await current?.close().catch(() => {});
  };
  const run = async () => {
    const instance = typeof browser === 'function' ? await browser() : browser;
    if (stopped || response?.destroyed) return;
    context = await instance.newContext(options);
    try {
      if (!stopped) return await render(context);
    } finally {
      await close();
    }
  };
  try {
    return await Promise.race([stop, run()]);
  } finally {
    stopped = true;
    clearTimeout(timer);
    response?.off('close', disconnect);
    // A late newContext is closed by run(). Never wait here for a hung close.
    void close();
  }
}
