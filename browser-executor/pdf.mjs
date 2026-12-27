import { BrowserRequestError } from './lib.mjs';
import { renderContext } from './render-context.mjs';

/** Print a disposable, offline page; no document JavaScript or session state is allowed. */
export async function renderStaticPdf(browser, html, { firstPageOnly = false } = {}, response) {
  if (typeof html !== 'string' || !html.trim()) {
    throw new BrowserRequestError('invalid_pdf_html', 'The document is empty.', 422);
  }
  return renderContext(browser, {
    javaScriptEnabled: false, offline: true, serviceWorkers: 'block', acceptDownloads: false,
    viewport: { width: 794, height: 1123 },
  }, response, async context => {
    await context.route('**/*', route => route.abort('blockedbyclient'));
    const page = await context.newPage();
    await page.setContent(html, { waitUntil: 'load', timeout: 0 });
    await page.evaluate(async () => {
      await Promise.allSettled([...document.images].map(image => image.decode()));
      await document.fonts.ready;
    });
    const pdf = await page.pdf({
      timeout: 0, format: 'A4', margin: { top: '10mm', right: '10mm', bottom: '10mm', left: '10mm' },
      preferCSSPageSize: true, printBackground: true, tagged: true, outline: true,
      pageRanges: firstPageOnly ? '1' : undefined,
    });
    return pdf;
  });
}
