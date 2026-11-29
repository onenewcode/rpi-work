'use strict';
// Optional real-node browser leg of portal-install-workflow.py. No API mocks.
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const { chromium } = require('../support/browser.cjs');

(async () => {
  const info = JSON.parse(fs.readFileSync(process.env.WORK_PORTAL_BROWSER_CONTEXT, 'utf8'));
  fs.mkdirSync(info.output, { recursive: true });
  const browser = await chromium.launch({ headless: true, executablePath: process.env.CHROME_PATH });
  const page = await browser.newPage({ viewport: { width: 1440, height: 1000 }, reducedMotion: 'reduce' });
  page.setDefaultTimeout(30000);
  const errors = [], checks = [];
  const pass = text => { checks.push(text); console.log('PASS', text); };
  page.on('pageerror', error => errors.push(error.message));
  try {
    const login = await page.request.post(info.url + '/api/v1/auth', {
      headers: { 'x-rpi-web': '1' }, data: { password: 'portal-loopback-only' },
    });
    assert.equal(login.status(), 200);
    await page.goto(info.url, { timeout: 90000 });
    await page.locator('.primary-nav').getByRole('button', { name: '资源中心', exact: true }).click();
    const panel = page.getByRole('region', { name: '在线目录', exact: true });
    await panel.waitFor();
    await panel.getByLabel('搜索在线目录', { exact: true }).fill('rpi-todo');
    const [response] = await Promise.all([
      page.waitForResponse(r => new URL(r.url()).pathname === '/api/v1/portal/packages' && new URL(r.url()).searchParams.get('q') === 'rpi-todo'),
      panel.getByRole('button', { name: '筛选', exact: true }).click(),
    ]);
    assert.equal(response.status(), 200);
    const catalog = await response.json();
    await panel.locator('.portal-catalog-card').first().waitFor();
    assert.equal(await panel.locator('.portal-catalog-card').count(), catalog.items.length);
    assert.equal(await panel.locator('code').count(), 0, 'no catalog shell command in UI');
    pass('formal WASM uses the real authenticated catalog/filter endpoint and renders all results');
    await panel.getByRole('button', { name: '安装到节点', exact: true }).first().click();
    const dialog = page.getByRole('dialog', { name: '安装在线扩展', exact: true });
    const confirm = dialog.getByRole('button', { name: '确认下载并安装', exact: true });
    assert.equal(await confirm.isDisabled(), true);
    assert((await dialog.innerText()).includes(catalog.items[0].version));
    assert((await dialog.innerText()).includes('rpi-todo'));
    await dialog.getByRole('checkbox').check();
    assert.equal(await confirm.isEnabled(), true);
    await dialog.locator('label').filter({ hasText: '此节点全局' }).getByRole('radio').check();
    assert.equal(await confirm.isDisabled(), true, 'scope changes require renewed explicit trust');
    await dialog.getByRole('button', { name: '关闭', exact: true }).last().click();
    pass('install identity is visible; explicit trust and scope-change reauthorization gate native mutation');
    await panel.getByLabel('在线目录语言', { exact: true }).selectOption('en');
    await page.waitForFunction(() => document.querySelector('.portal-catalog-card p')?.textContent?.match(/[A-Za-z]{4}/));
    await panel.scrollIntoViewIfNeeded();
    await page.screenshot({ path: path.join(info.output, 'portal-desktop.png') });
    await page.setViewportSize({ width: 390, height: 844 });
    await panel.scrollIntoViewIfNeeded();
    await page.screenshot({ path: path.join(info.output, 'portal-mobile.png') });
    const geometry = await page.evaluate(() => ({
      document: document.documentElement.scrollWidth - innerWidth,
      panel: document.querySelector('.portal-catalog').scrollWidth - document.querySelector('.portal-catalog').clientWidth,
    }));
    assert(geometry.document <= 1 && geometry.panel <= 1, JSON.stringify(geometry));
    assert.deepEqual(errors, []);
    pass('language switching and 390px responsive layout have no overflow or application JS errors');
  } finally {
    fs.writeFileSync(path.join(info.output, 'report.json'), JSON.stringify({ checks, errors }, null, 2));
    await browser.close();
  }
})().catch(error => { console.error(error); process.exitCode = 1; });
