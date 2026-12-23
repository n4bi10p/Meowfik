const readline = require('node:readline')
const { chromium } = require('/playwright')

const write = message => process.stdout.write(`${JSON.stringify(message)}\n`)

async function main() {
  const input = readline.createInterface({ input: process.stdin, crlfDelay: Infinity })
  const reader = input[Symbol.asyncIterator]()
  const initial = await reader.next()
  const { url } = JSON.parse(initial.value)
  const origin = new URL(url).origin
  const outstanding = new Map()
  let count = 0

  const readReplies = async () => {
    for (;;) {
      const line = await reader.next()
      if (line.done) return
      const reply = JSON.parse(line.value)
      const resolve = outstanding.get(reply.id)
      if (resolve) {
        outstanding.delete(reply.id)
        resolve(reply.response)
      }
    }
  }
  void readReplies().catch(() => input.close())

  const browser = await chromium.launch({
    executablePath: process.argv[1],
    chromiumSandbox: true,
    timeout: 4500,
  })
  try {
    const context = await browser.newContext({ serviceWorkers: 'block', acceptDownloads: false })
    await context.route('**/*', async route => {
      const request = route.request()
      const target = request.url()
      if (count >= 48 || request.method() !== 'GET' || new URL(target).origin !== origin) {
        await route.abort()
        return
      }
      const id = ++count
      const response = await new Promise(resolve => {
        outstanding.set(id, resolve)
        write({ request: { id, url: target, kind: request.resourceType(), method: request.method() } })
      })
      if (!response) {
        await route.abort().catch(() => {})
        return
      }
      await route.fulfill({ status: 200, headers: response.headers, body: Buffer.from(response.bytes, 'base64') })
        .catch(() => {})
    })
    const page = await context.newPage()
    context.on('page', popup => { void popup.close().catch(() => {}) })
    await page.goto(url, { waitUntil: 'load', timeout: 6500 })
    if (page.url() !== url) throw new Error('Unexpected browser document')
    const accessible = await page.locator('body').ariaSnapshot({ timeout: 1500 })
    const bytes = Buffer.from(accessible)
    const text = bytes.length <= 8000
      ? accessible
      : `${bytes.subarray(0, 7950).toString()}\n[Snapshot truncated]`
    await context.close()
    write({ snapshot: text || '(No visible accessible content)' })
  } finally {
    for (const resolve of outstanding.values()) resolve(null)
    input.close()
    await browser.close()
  }
}

main().catch(error => { console.error(error); process.exitCode = 1 })
