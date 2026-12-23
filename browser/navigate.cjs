const readline = require('node:readline')
const { chromium, errors } = require('/playwright')
const { randomUUID } = require('node:crypto')

const write = message => process.stdout.write(`${JSON.stringify(message)}\n`)
const READ_OBSERVATION_TIMEOUT = 2500
let stage = 'startup'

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
    stage = 'document'
    const response = await page.goto(url, { waitUntil: 'domcontentloaded', timeout: 6500 })
    if (!response?.ok() || page.url() !== url) throw new Error('Unexpected browser document')
    let document = randomUUID()
    stage = 'observation'
    let observation = await observe(page, document, READ_OBSERVATION_TIMEOUT)
    let viewportSession
    write({ observation: { ...observation, outcome: 'snapshot', url: page.url() } })
    while (retain) {
      stage = 'session'
      const command = await nextCommand()
      if (!command) break
      if (page.url() !== expectedDocument) throw new Error('The approved document changed')
      if (command.method === 'snapshot') {
        stage = 'observation'
        observation = await observe(page, document, READ_OBSERVATION_TIMEOUT)
      } else if (command.method !== 'frame' && command.method !== 'scroll') {
        observation = await observe(page, document)
      }
      let reply
      switch (command.method) {
        case 'snapshot':
          reply = { ...observation, outcome: 'snapshot' }
          break
        case 'frame': {
          viewportSession ??= await context.newCDPSession(page).catch(() => null)
          reply = { snapshot: observation.snapshot, text: '', outcome: 'snapshot', ...await captureViewport(page, viewportSession) }
          break
        }
        case 'scroll': {
          const movement = await scrollDocument(viewportSession, expectedDocument, command.before, command.direction)
          reply = { snapshot: observation.snapshot, text: '', outcome: 'snapshot', movement,
            ...await captureViewport(page, viewportSession) }
          break
        }
        case 'check_click':
          reply = { ...observation, outcome: (await inspectButton(page, observation, command.action)).outcome }
          break
        case 'click':
          reply = await clickButton(page, expectedDocument, document, observation, command.action)
          break
        case 'check_link':
        case 'follow_link': {
          const action = command.action
          reply = await checkLink(page, expectedDocument, document, observation, action)
          if (command.method === 'follow_link' && reply.outcome === 'verified') {
            stage = 'document'
            expectedDocument = action.url
            documentRequested = false
            documentRequests = 0
            write({ navigation: expectedDocument })
            const response = await page.goto(expectedDocument, { waitUntil: 'domcontentloaded', timeout: 4700 })
            if (!response?.ok() || page.url() !== expectedDocument) throw new Error('Link document did not load')
            document = randomUUID()
            stage = 'observation'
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

async function layoutPosition(session) {
  if (!session) return null
  const { cssLayoutViewport } = await session.send('Page.getLayoutMetrics').catch(() => ({}))
  const y = Math.round(cssLayoutViewport?.pageY)
  const height = cssLayoutViewport?.clientHeight
  if (!Number.isSafeInteger(y) || y < 0 || !Number.isSafeInteger(height) || height < 1 || height > 720) return null
  return { y, height }
}

async function captureViewport(page, session) {
  const viewport = page.viewportSize()
  if (!viewport || viewport.width > 1280 || viewport.height > 720) return {}
  const before = await layoutPosition(session)
  for (const quality of [55, 30, 12]) {
    const jpeg = await page.screenshot({ type: 'jpeg', quality, scale: 'css', caret: 'initial', timeout: 1100 }).catch(() => null)
    if (!jpeg) return {}
    if (jpeg.length > 160 * 1024) continue
    const after = await layoutPosition(session)
    const result = { frame: { width: viewport.width, height: viewport.height, jpeg: jpeg.toString('base64') } }
    if (before && before.y === after?.y && before.height === after.height) result.scroll_y = after.y
    return result
  }
  return {}
}

async function scrollDocument(session, documentUrl, expectedY, direction) {
  if (direction !== 'up' && direction !== 'down') throw new Error('Invalid scroll direction')
  const current = await layoutPosition(session)
  if (!current || current.y !== expectedY) return { outcome: 'stale', before: current?.y }
  const before = current.y
  const delta = Math.max(1, Math.floor(current.height * 3 / 4)) * (direction === 'up' ? -1 : 1)
  try {
    const { frameTree } = await session.send('Page.getFrameTree')
    const { executionContextId } = await session.send('Page.createIsolatedWorld', {
      frameId: frameTree.frame.id, worldName: 'meowfik-scroll',
    })
    // The isolated world uses native DOM methods rather than page-defined functions.
    const dispatched = await session.send('Runtime.evaluate', {
      contextId: executionContextId,
      expression: `(() => { const root = document.scrollingElement;
        if (!root || document.URL !== ${JSON.stringify(documentUrl)} || Math.round(root.scrollTop) !== ${before}) return false;
        root.scrollBy({ top: ${delta}, behavior: 'instant' }); return true; })()`,
      returnByValue: true, timeout: 1200,
    })
    if (dispatched.result.value === false && !dispatched.exceptionDetails) return { outcome: 'stale', before }
    if (dispatched.result.value !== true || dispatched.exceptionDetails) return { outcome: 'unverified', before }
  } catch {
    return { outcome: 'unverified', before }
  }
  const after = (await layoutPosition(session))?.y
  const change = (after - before) * Math.sign(delta)
  const outcome = change === 0 ? 'unchanged' : change > 0 ? 'moved' : 'unverified'
  return { outcome, before, after }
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

main().catch(error => {
  const failure = stage === 'observation' && error instanceof errors.TimeoutError ? 'observation_timeout' : stage
  write({ failure })
  console.error(error)
  process.exitCode = 1
})
