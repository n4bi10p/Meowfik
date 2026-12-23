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
  let nextRequest = 0
  let documentRequests = 0
  let expectedDocument = url
  let documentRequested = false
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
    const page = await context.newPage()
    await context.route('**/*', async route => {
      const request = route.request()
      const target = request.url()
      if (documentRequests >= 48 || request.method() !== 'GET' || new URL(target).origin !== origin) {
        await route.abort()
        return
      }
      if (request.isNavigationRequest()) {
        let mainFrame = false
        try { mainFrame = request.frame() === page.mainFrame() } catch {}
        if (!mainFrame || target !== expectedDocument || documentRequested) {
          await route.abort()
          return
        }
        documentRequested = true
      }
      documentRequests += 1
      const id = ++nextRequest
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
    context.on('page', popup => { void popup.close().catch(() => {}) })
    await page.goto(url, { waitUntil: 'load', timeout: 6500 })
    if (page.url() !== url) throw new Error('Unexpected browser document')
    let document = randomUUID()
    let observation = await observe(page, document)
    write({ observation: { ...observation, outcome: 'snapshot', url: page.url() } })
    while (retain) {
      const command = await nextCommand()
      if (!command) break
      if (page.url() !== expectedDocument) throw new Error('The approved document changed')
      if (command.method !== 'frame') observation = await observe(page, document)
      let reply
      switch (command.method) {
        case 'snapshot':
          reply = { ...observation, outcome: 'snapshot' }
          break
        case 'frame': {
          const viewport = page.viewportSize()
          reply = { snapshot: observation.snapshot, text: '', outcome: 'snapshot' }
          if (viewport && viewport.width <= 1280 && viewport.height <= 720) {
            for (const quality of [55, 30, 12]) {
              const jpeg = await page.screenshot({ type: 'jpeg', quality, scale: 'css', caret: 'initial', timeout: 1400 }).catch(() => null)
              if (!jpeg) break
              if (jpeg.length > 160 * 1024) continue
              reply.frame = { width: viewport.width, height: viewport.height, jpeg: jpeg.toString('base64') }
              break
            }
          }
          break
        }
        case 'click':
          reply = await clickButton(page, expectedDocument, document, observation, command.action)
          break
        case 'check_link':
        case 'follow_link': {
          const action = command.action
          reply = await checkLink(page, expectedDocument, document, observation, action)
          if (command.method === 'follow_link' && reply.outcome === 'verified') {
            expectedDocument = action.url
            documentRequested = false
            documentRequests = 0
            write({ navigation: expectedDocument })
            const response = await page.goto(expectedDocument, { waitUntil: 'domcontentloaded', timeout: 4700 })
            if (!response?.ok() || page.url() !== expectedDocument) throw new Error('Link document did not load')
            document = randomUUID()
            reply = { ...await observe(page, document), outcome: 'verified' }
          }
          break
        }
        default: throw new Error('Unknown browser command')
      }
      write({ observation: { ...reply, url: page.url() } })
    }
    await context.close()
  } finally {
    for (const resolve of outstanding.values()) resolve(null)
    input.close()
    await browser.close()
  }
}

async function checkLink(page, source, document, before, action) {
  if (before.snapshot !== action.snapshot) return { ...before, outcome: 'stale' }
  const target = page.getByRole('link', { name: action.link, exact: true }).filter({ visible: true })
  if (await target.count() !== 1) return { ...before, outcome: 'not_actionable' }
  let destination
  try {
    destination = await target.evaluate(anchor => {
      if (anchor.localName === 'a' && anchor.hasAttribute('href') && !anchor.hasAttribute('download')) {
        return anchor.href
      }
      return null
    }, undefined, { timeout: 800 })
  } catch {
    return { ...before, outcome: 'not_actionable' }
  }
  if (!destination || destination !== action.url || destination === source || new URL(destination).origin !== new URL(source).origin) {
    return { ...before, outcome: 'not_actionable' }
  }
  const after = await observe(page, document)
  return { ...after, outcome: page.url() === source && after.snapshot === before.snapshot ? 'verified' : 'stale' }
}

main().catch(error => { console.error(error); process.exitCode = 1 })
