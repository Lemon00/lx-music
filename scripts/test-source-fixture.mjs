// Optional offline checks for 墨澜聚合音源_lyric_v2.1.0.js supplied by the caller.
// Requests are replaced with fixtures; the source is not bundled with this repo.
import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import { createContext, runInContext } from 'node:vm'

if (!process.argv[2]) {
  throw new Error('Usage: node scripts/test-source-fixture.mjs <path-to-墨澜聚合音源_lyric_v2.1.0.js>')
}
const source = readFileSync(process.argv[2], 'utf8')
let response = { statusCode: 200, body: '{"ok":true}' }
let requestError = null
let requests = 0
const context = createContext({
  Buffer,
  console: { log() {} },
  lx: {
    EVENT_NAMES: { request: 'request', inited: 'inited' },
    request(_url, _options, callback) {
      requests++
      queueMicrotask(() => callback(requestError, response))
    },
    on() {}, send() {}, utils: {}, version: '2.0.0',
    currentScriptInfo: { rawScript: source },
  },
})
runInContext(source, context, { timeout: 1000 })
assert.equal(requests, 0, 'loading the source must not make requests')
assert.equal((await runInContext("httpFetch('fixture')", context)).body.ok, true)
for (const statusCode of [503, 404, 302, 0, undefined, NaN]) {
  response = { statusCode, body: '{"url":"https://invalid.example/track"}' }
  await assert.rejects(runInContext("httpFetch('fixture')", context),
    statusCode === 503 ? /HTTP 503/ : /HTTP /)
}
response = null
await assert.rejects(runInContext("httpFetch('fixture')", context), /无响应/)
requestError = new Error('fixture transport failure')
await assert.rejects(runInContext("httpFetch('fixture')", context), error => error === requestError)
requestError = null
response = { statusCode: 204, body: '' }
assert.equal((await runInContext("httpFetch('fixture')", context)).body, '')
response = { statusCode: 206, body: { ok: true }, headers: { fixture: 'header' } }
const partial = await runInContext("httpFetch('fixture')", context)
assert.equal(partial.statusCode, 206)
assert.equal(partial.body.ok, true)
assert.equal(partial.headers.fixture, 'header')
assert.equal(runInContext("getIntvMs({interval: '03:04'})", context), 184000)
assert.equal(runInContext("getIntvMs({duration_ms: 1200, interval: '03:04'})", context), 1200)
assert.equal(runInContext("getIntvMs({duration_ms: 0, interval: '03:04'})", context), 0)
assert.equal(runInContext("getIntvMs({_interval: '1:02:03'})", context), 3723000)
assert.equal(runInContext('getIntvMs({interval: 1.25})', context), 1250)
for (const interval of ['Infinity', '-1', '1e300', '1:2:3:4', '1::2', '', {}, Infinity, -1, 1e300]) {
  context.interval = interval
  assert.equal(runInContext('getIntvMs({interval})', context), 0)
}
for (const duration_ms of [NaN, Infinity, -1, 1e300]) {
  context.duration_ms = duration_ms
  assert.equal(runInContext('getIntvMs({duration_ms})', context), 0)
}
runInContext(`
  globalThis.attempts = 0
  TX_BACKENDS.splice(0, TX_BACKENDS.length,
    {name: 'object', fetch: async () => { attempts++; return {url: 'https://invalid.example'} }},
    {name: 'file', fetch: async () => { attempts++; return 'file:///tmp/test' }},
    {name: 'empty host', fetch: async () => { attempts++; return 'https://' }},
    {name: 'whitespace', fetch: async () => { attempts++; return 'https://invalid.example/with space' }},
    {name: 'valid', fetch: async () => { attempts++; return ' https://valid.example/track ' }})
`, context)
assert.equal(await runInContext("handleGetMusicUrl('tx', {id: 'fixture'}, '128k')", context), 'https://valid.example/track')
assert.equal(context.attempts, 5)
response = { statusCode: 503, body: '{"url":"https://invalid.example/track"}' }
runInContext(`
  TX_BACKENDS.splice(0, TX_BACKENDS.length,
    {name: 'unavailable', fetch: async () => (await httpFetch('fixture')).body.url},
    {name: 'fallback', fetch: async () => 'http://valid.example/fallback'})
`, context)
assert.equal(await runInContext("handleGetMusicUrl('tx', {id: 'fixture'}, '128k')", context), 'http://valid.example/fallback')
runInContext('TX_BACKENDS.pop()', context)
await assert.rejects(runInContext("handleGetMusicUrl('tx', {id: 'fixture'}, '128k')", context), /unavailable: HTTP 503/)
console.log('Bundled source fixtures: all checks passed (no network)')
