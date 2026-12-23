const { chromium } = require('/playwright')
async function main() {
  const content = []
  let size = 0
  for await (const chunk of process.stdin) {
    size += chunk.length
    if (size > 200000) throw new Error('Preview input size limit')
    content.push(chunk)
  }
  const { html, source, action } = JSON.parse(Buffer.concat(content).toString())
  const document = `${source}\0${html}`
  const browser = await chromium.launch({
    executablePath: process.argv[1],
    chromiumSandbox: true,
    timeout: 5000,
  })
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
      await route.fulfill({ contentType: 'text/html; charset=utf-8', body: html })
    })
    const page = await context.newPage()
    context.on('page', popup => { void popup.close().catch(() => {}) })
    await page.goto(url, { waitUntil: 'load', timeout: 4000 })
    if (page.url() !== url) throw new Error('Unexpected preview page')
    const before = await observe(page, document)
    const report = action
      ? await clickButton(page, url, document, before, action)
      : { ...before, outcome: 'snapshot' }
    process.stdout.write(JSON.stringify({ ...report, source }))
  } finally {
    await browser.close()
  }
}

main().catch(() => { process.exitCode = 1 })
