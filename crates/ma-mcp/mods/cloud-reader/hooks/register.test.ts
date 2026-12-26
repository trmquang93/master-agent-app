import { expect, mock, test } from 'claude-code/testing'

const SID = 'session_01TESTabcdefgh12345'

// a window's folder with one pane asking: what stands in for the disk and the tools
function world(on: any, opts: { decision?: string; status?: number; wantAt?: number } = {}) {
  const clock = mock.clock(on, { now: 1_000_000 })
  mock.env(on, { MASTER_AGENT_SOCK: '/s.sock' })
  const files: Record<string, string> = {
    ['/s.sock.cloud/' + SID + '.want']: JSON.stringify({ ts: opts.wantAt ?? 1000, every: 10 }),
  }
  const calls: any[] = []
  on('session.start', (_: any, e: any) => ({ cwd: e.cwd }))
  on('fs.list', () => ({ value: Object.keys(files).map(p => ({ name: p.split('/').pop(), kind: 'file', size: 1 })) }))
  on('fs.read', (_: any, e: any) => ({ value: files[e.path] }))
  on('fs.write', (_: any, e: any) => {
    files[e.path] = e.text
    return { value: undefined }
  })
  on('fs.rename', (_: any, e: any) => {
    files[e.to] = files[e.from]!
    delete files[e.from]
    return { value: undefined }
  })
  on('tool.check', () => ({ decision: opts.decision ?? 'allow' }))
  on('tool.call', (_: any, e: any) => {
    calls.push(e)
    return { result: { status: opts.status ?? 200, json: '{}', summary: 'the log' } }
  })
  return { clock, calls, log: () => JSON.parse(files['/s.sock.cloud/' + SID + '.log'] ?? 'null') }
}

const start = ($: any) => $.session.start({ cwd: '/', surface: 'terminal', isInteractive: true })

test('a wanted log is read once per period and written for the pane', async ($, on) => {
  const w = world(on)
  await start($)
  await w.clock.advance(3000)
  expect(w.calls.length).toBe(1)
  expect(w.calls[0].action).toBe('get_run_log')
  expect(w.calls[0].session_id).toBe(SID)
  expect(w.log().ok).toBe(true)
  expect(w.log().summary).toBe('the log')
  await w.clock.advance(6000)
  expect(w.calls.length).toBe(1)
  await w.clock.advance(6000)
  expect(w.calls.length).toBe(2)
})

test('a mode that would ask is never made to ask', async ($, on) => {
  const w = world(on, { decision: 'ask' })
  await start($)
  await w.clock.advance(3000)
  expect(w.calls.length).toBe(0)
  expect(w.log().ok).toBe(false)
})

test('a refused read is written down', async ($, on) => {
  const w = world(on, { status: 403 })
  await start($)
  await w.clock.advance(3000)
  expect(w.log().ok).toBe(false)
  expect(w.log().error).toBe('HTTP 403')
})

test('a pane that is gone is not read for', async ($, on) => {
  const w = world(on, { wantAt: 1 })
  await start($)
  await w.clock.advance(30000)
  expect(w.calls.length).toBe(0)
})
