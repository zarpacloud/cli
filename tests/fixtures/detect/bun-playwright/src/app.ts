import { chromium } from 'playwright';

Bun.serve({
  port: Number(Bun.env.PORT ?? 3000),
  async fetch() {
    const browser = await chromium.launch({ executablePath: process.env.ZARPA_CHROMIUM_PATH });
    const page = await browser.newPage();
    const pdf = await page.pdf();
    await browser.close();
    return new Response(pdf, { headers: { 'content-type': 'application/pdf' } });
  },
});
