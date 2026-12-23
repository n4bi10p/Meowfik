const { createHash } = require('node:crypto')

async function observe(page, document, timeout = 1200) {
  const raw = await page.locator('body').ariaSnapshot({ timeout })
  const snapshot = createHash('sha256').update(document).update('\0').update(raw).digest('hex')
  const bytes = Buffer.from(raw)
  const text = bytes.length <= 8000 ? raw : `${bytes.subarray(0, 7950).toString()}\n[Snapshot truncated]`
  return { snapshot, text: text || '(No visible accessible content)' }
}

const visible = locator => locator.filter({ visible: true })

async function findButton(page, action) {
  let scope = page
  if (action.row !== undefined) {
    const name = { name: action.row, exact: true }
    const cell = page.getByRole('cell', name).or(page.getByRole('rowheader', name))
      .or(page.getByRole('gridcell', name))
    scope = visible(page.getByRole('row').filter({ has: visible(cell) }))
    if (await scope.count() !== 1) return null
  }
  const target = visible(scope.getByRole('button', { name: action.button, exact: true }))
  return await target.count() === 1 ? target : null
}

async function inspectButton(page, before, action) {
  if (before.snapshot !== action.snapshot) return { outcome: 'stale' }
  const heading = page.getByRole('heading', { name: action.heading, exact: true })
  if (await visible(heading).count()) return { outcome: 'already_visible' }
  const target = await findButton(page, action)
  return target ? { outcome: 'snapshot', heading, target } : { outcome: 'not_actionable' }
}

async function clickButton(page, url, document, before, action) {
  const { outcome, heading, target } = await inspectButton(page, before, action)
  if (!target) return { ...before, outcome }
  let selected
  try {
    try {
      selected = await target.elementHandle({ timeout: 500 })
      await selected.click({ trial: true, timeout: 1000 })
    } catch {
      return { ...before, outcome: 'not_actionable' }
    }
    const latest = await observe(page, document)
    if (page.url() !== url || latest.snapshot !== before.snapshot || await visible(heading).count()) {
      return { ...latest, outcome: 'stale' }
    }
    const current = await findButton(page, action)
    const same = await current?.evaluate((node, expected) => node === expected, selected, { timeout: 500 })
      .catch(() => false)
    if (!same) return { ...latest, outcome: 'stale' }
    try {
      // Dispatch to the observed element so a re-render cannot substitute another match.
      await selected.click({ timeout: 1200 })
    } catch {
      return { ...latest, outcome: 'unknown' }
    }
    try {
      await heading.waitFor({ state: 'visible', timeout: 1200 })
    } catch {
      const observed = page.url() === url ? await observe(page, document).catch(() => null) : null
      return { ...(observed || latest), outcome: 'unmet' }
    }
    if (page.url() !== url) return { ...latest, outcome: 'unmet' }
    const after = await observe(page, document)
    const verified = page.url() === url && after.snapshot !== before.snapshot && await heading.count() === 1 && await visible(heading).count() === 1
    return { ...after, outcome: verified ? 'verified' : 'unmet' }
  } finally {
    await selected?.dispose().catch(() => {})
  }
}
