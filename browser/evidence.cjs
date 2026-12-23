const { createHash } = require('node:crypto')

async function observe(page, document, timeout = 1200) {
  const raw = await page.locator('body').ariaSnapshot({ timeout })
  const snapshot = createHash('sha256').update(document).update('\0').update(raw).digest('hex')
  const bytes = Buffer.from(raw)
  const text = bytes.length <= 8000 ? raw : `${bytes.subarray(0, 7950).toString()}\n[Snapshot truncated]`
  return { snapshot, text: text || '(No visible accessible content)' }
}

async function clickButton(page, url, document, before, action) {
  if (before.snapshot !== action.snapshot) return { ...before, outcome: 'stale' }
  const target = page.getByRole('button', { name: action.button, exact: true })
  const heading = page.getByRole('heading', { name: action.heading, exact: true })
  const anyVisible = async locator => (await locator.filter({ visible: true }).count()) > 0
  if (await anyVisible(heading)) return { ...before, outcome: 'already_visible' }
  if (await target.count() !== 1) return { ...before, outcome: 'not_actionable' }
  try {
    await target.click({ trial: true, timeout: 1000 })
  } catch {
    return { ...before, outcome: 'not_actionable' }
  }
  const latest = await observe(page, document)
  if (page.url() !== url || latest.snapshot !== before.snapshot || await anyVisible(heading)) {
    return { ...latest, outcome: 'stale' }
  }
  try {
    await target.click({ timeout: 1200 })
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
  const verified = page.url() === url && after.snapshot !== before.snapshot && await heading.count() === 1 && await anyVisible(heading)
  return { ...after, outcome: verified ? 'verified' : 'unmet' }
}
