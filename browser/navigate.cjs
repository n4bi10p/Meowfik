const readline = require('node:readline')
const { chromium } = require('/playwright')
const { randomUUID } = require('node:crypto')

const write = message => process.stdout.write(`${JSON.stringify(message)}\n`)

async function main() {
  const input = readline.createInterface({ input: process.stdin, crlfDelay: Infinity })
  const reader = input[Symbol.asyncIterator]()
  const initial = await reader.next()
  const { url, retain } = JSON.parse(initial.value)
  const origin = new URL(url).origin
  const outstanding = new Map()
  let count = 0
  let command
  let wake
  let ended = false

  async function nextCommand() {
    if (!command && !ended) await new Promise(resolve => { wake = resolve })
    const next = command
    command = undefined
    return next
  }

  const readReplies = async () => {
    for (;;) {
      const line = await reader.next()
      if (line.done) break
      const reply = JSON.parse(line.value)
      if (reply.command) {
        if (command) throw new Error('Overlapping browser commands')
        command = reply.command
        if (wake) wake()
        continue
      }
      const resolve = outstanding.get(reply.id)
      if (resolve) {
        outstanding.delete(reply.id)
        resolve(reply.response)
      }
    }
  }
  void readReplies().catch(() => input.close()).finally(() => {
    ended = true
    for (const resolve of outstanding.values()) resolve(null)
    if (wake) wake()
  })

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
    const document = randomUUID()
    let observation = await observe(page, document)
    write({ observation: { ...observation, outcome: 'snapshot' } })
    while (retain) {
      const command = await nextCommand()
      if (!command) break
      if (page.url() !== url) throw new Error('The approved document changed')
      observation = await observe(page, document)
      const reply = command.action
        ? await clickButton(page, url, document, observation, command.action)
        : { ...observation, outcome: 'snapshot' }
      write({ observation: reply })
    }
    await context.close()
  } finally {
    for (const resolve of outstanding.values()) resolve(null)
    input.close()
    await browser.close()
  }
}

main().catch(error => { console.error(error); process.exitCode = 1 })
