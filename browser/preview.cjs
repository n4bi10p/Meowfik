const { chromium } = require('/playwright')

async function main() {
  const content = []
  let size = 0
  for await (const chunk of process.stdin) {
    size += chunk.length
    if (size > 32768) throw new Error('HTML size limit')
    content.push(chunk)
  }
  const browser = await chromium.launch({ executablePath: process.argv[1], chromiumSandbox: true, timeout: 5000 })
  try {
    const context = await browser.newContext({ serviceWorkers: 'block', acceptDownloads: false })
    const url = 'http://preview.invalid/'
    let opened = false
    await context.route('**/*', async route => {
      const request = route.request()
      if (opened || request.url() !== url || request.method() !== 'GET' || !request.isNavigationRequest()) {
        await route.abort()
        return
      }
      opened = true
      await route.fulfill({ contentType: 'text/html; charset=utf-8', body: Buffer.concat(content) })
    })
    const page = await context.newPage()
    context.on('page', popup => { void popup.close().catch(() => {}) })
    await page.goto(url, { waitUntil: 'load', timeout: 4000 })
    if (page.url() !== url) throw new Error('Unexpected preview page')
    const snapshot = await page.locator('body').ariaSnapshot({ timeout: 2000 })
    const bytes = Buffer.from(snapshot)
    const text = bytes.length <= 8000 ? snapshot : `${bytes.subarray(0, 7950).toString()}\n[Snapshot truncated]`
    process.stdout.write(text || '(No visible accessible content)')
  } finally {
    await browser.close()
  }
}

main().catch(() => { process.exitCode = 1 })
