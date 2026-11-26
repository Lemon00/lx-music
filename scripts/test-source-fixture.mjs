// Offline checks for the bundled source: requests are replaced with fixtures.
import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import { createContext, runInContext } from 'node:vm'

const source = readFileSync(new URL('../墨澜聚合音源_lyric_v2.1.0.js', import.meta.url), 'utf8')
let response = { statusCode: 200, body: '{"ok":true}' }
let requests = 0
const context = createContext({
  Buffer,
  console: { log() {} },
  lx: {
    EVENT_NAMES: { request: 'request', inited: 'inited' },
    request(_url, _options, callback) { requests++; callback(null, response) },
    on() {}, send() {}, utils: {}, version: '2.0.0',
    currentScriptInfo: { rawScript: source },
  },
})
runInContext(source, context, { timeout: 1000 })
assert.equal(requests, 0, 'loading the source must not make requests')
assert.equal((await runInContext("httpFetch('fixture')", context)).body.ok, true)
response = { statusCode: 503, body: '{"url":"https://invalid.example/track"}' }
await assert.rejects(runInContext("httpFetch('fixture')", context), /HTTP 503/)
response = null
await assert.rejects(runInContext("httpFetch('fixture')", context), /无响应/)
assert.equal(runInContext("getIntvMs({interval: '03:04'})", context), 184000)
assert.equal(runInContext("getIntvMs({duration_ms: 1200, interval: '03:04'})", context), 1200)
for (const interval of ['Infinity', '-1', '1e300', '1:2:3:4']) {
  context.interval = interval
  assert.equal(runInContext('getIntvMs({interval})', context), 0)
}
runInContext(`
  globalThis.attempts = 0
  TX_BACKENDS.splice(0, TX_BACKENDS.length,
    {name: 'object', fetch: async () => { attempts++; return {url: 'https://invalid.example'} }},
    {name: 'file', fetch: async () => { attempts++; return 'file:///tmp/test' }},
    {name: 'valid', fetch: async () => { attempts++; return ' https://valid.example/track ' }})
`, context)
assert.equal(await runInContext("handleGetMusicUrl('tx', {id: 'fixture'}, '128k')", context), 'https://valid.example/track')
assert.equal(context.attempts, 3)
console.log('Bundled source fixtures: all checks passed (no network)')
