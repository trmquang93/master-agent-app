// Loaded into the master's claude by master-agent (--plugin-dir). A cloud worker's pane asks for its session's log by writing
// <socket>.cloud/<session>.want; this answers in <session>.log with what RemoteTrigger's get_run_log returns. No model turn and
// no token is involved. get_run_log is documented for scheduled-task runs only, so every failure is written down, not retried
// loudly: the pane then shows the claude.ai link.
import type { Register } from 'claude-code'

const TICK_MS = 3000
const DEAD_WANT_S = 60
const SESSION = /^session_[A-Za-z0-9]+$/

export const register: Register = (on) => {
  const last: Record<string, number> = {}
  let running = false
  let started = false

  on('session.start', async ($, e, next) => {
    const result = await next(e)
    const sock = await $.env.get('MASTER_AGENT_SOCK')
    if (!sock || started) return result
    started = true
    const dir = sock + '.cloud'
    $.clock.every(TICK_MS, async () => {
      if (running) return
      running = true
      try {
        let names: string[]
        try {
          names = (await $.fs.list(dir)).map(f => f.name)
        } catch {
          return
        }
        const now = (await $.clock.now()) / 1000
        for (const name of names) {
          if (!name.endsWith('.want')) continue
          const sid = name.slice(0, -'.want'.length)
          if (!SESSION.test(sid)) continue
          let want: { ts?: number; every?: number }
          try {
            want = JSON.parse(String(await $.fs.read(dir + '/' + name)))
          } catch {
            continue
          }
          // its pane is gone
          if (now - (want.ts ?? 0) > DEAD_WANT_S) continue
          if (now - (last[sid] ?? 0) < (want.every ?? 30)) continue
          last[sid] = now

          const input = { action: 'get_run_log' as const, session_id: sid }
          let answer: { ok: boolean; summary?: string; error?: string }
          try {
            // never a call that would put a permission question in front of somebody
            const { decision } = await $.tool.check({ tool: 'RemoteTrigger', input })
            if (decision !== 'allow') {
              answer = { ok: false, error: "the master's permission mode would ask before RemoteTrigger" }
            } else {
              const r: any = await $.tool.call({ tool: 'RemoteTrigger', ...input })
              const status = r?.result?.status
              answer =
                status === 200 && typeof r.result.summary === 'string'
                  ? { ok: true, summary: r.result.summary }
                  : { ok: false, error: String(r?.deny ?? (status ? 'HTTP ' + status : (r?.text ?? 'no answer'))).slice(0, 200) }
            }
          } catch (x) {
            answer = { ok: false, error: String(x).slice(0, 200) }
          }
          await $.fs.write(dir + '/' + sid + '.tmp', JSON.stringify({ ts: now, ...answer }))
          await $.fs.rename(dir + '/' + sid + '.tmp', dir + '/' + sid + '.log')
        }
      } finally {
        running = false
      }
    })
    return result
  })
}
