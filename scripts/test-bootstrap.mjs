/* Runs bootstrap.js inside a bare vm context (no Buffer/console, like QuickJS)
 * with the __host_* bridge implemented on top of Node, then checks the shim
 * against Node's real Buffer and drives a full request round trip. */
import { createContext, runInContext } from 'node:vm'
import { createServer } from 'node:http'
import { readFileSync } from 'node:fs'
import { createHash, createCipheriv, randomBytes, publicEncrypt, constants } from 'node:crypto'
import zlib from 'node:zlib'
import { fileURLToPath } from 'node:url'
import path from 'node:path'

const here = path.dirname(fileURLToPath(import.meta.url))
const bootstrap = readFileSync(path.join(here, '..', 'crates', 'lx-music-core', 'src', 'source', 'bootstrap.js'), 'utf8')

/* Local echo server so the http bridge is exercised without leaving the machine. */
const server = createServer((req, res) => {
  const url = new URL(req.url, 'http://127.0.0.1')
  const body = []
  req.on('data', (chunk) => body.push(chunk))
  req.on('end', () => {
    res.setHeader('content-type', 'application/json')
    res.setHeader('x-echo-method', req.method)
    res.end(JSON.stringify({
      args: Object.fromEntries(url.searchParams),
      method: req.method,
      headers: req.headers,
      body: Buffer.concat(body).toString(),
    }))
  })
})
await new Promise((resolve) => server.listen(0, '127.0.0.1', resolve))
const origin = `http://127.0.0.1:${server.address().port}`

const logs = []
const pendingHttp = new Map()
let failures = 0

const ok = (data) => JSON.stringify({ ok: true, data })
const fail = (err) => JSON.stringify({ ok: false, err: String(err && err.message ? err.message : err) })

const ctx = createContext({
  __host_log: (level, msg) => { logs.push(`[${level}] ${msg}`) },
  __host_http: (id, spec) => { pendingHttp.set(id, JSON.parse(spec)) },
  __host_http_abort: (id) => { pendingHttp.delete(id) },
  __host_hash: (algo, b64) => {
    try { return ok(createHash(algo).update(Buffer.from(b64, 'base64')).digest('hex')) } catch (e) { return fail(e) }
  },
  __host_aes_encrypt: (data, mode, key, iv) => {
    try {
      const cipher = createCipheriv(mode, Buffer.from(key, 'base64'), Buffer.from(iv, 'base64'))
      return ok(Buffer.concat([cipher.update(Buffer.from(data, 'base64')), cipher.final()]).toString('base64'))
    } catch (e) { return fail(e) }
  },
  __host_rsa_encrypt: (data, key) => {
    try {
      let buf = Buffer.from(data, 'base64')
      buf = Buffer.concat([Buffer.alloc(128 - buf.length), buf])
      return ok(publicEncrypt({ key, padding: constants.RSA_NO_PADDING }, buf).toString('base64'))
    } catch (e) { return fail(e) }
  },
  __host_random_bytes: (size) => ok(randomBytes(size).toString('base64')),
  __host_zlib: (op, b64) => {
    const input = Buffer.from(b64, 'base64')
    const fns = {
      inflate: zlib.inflateSync,
      deflate: zlib.deflateSync,
      gunzip: zlib.gunzipSync,
      gzip: zlib.gzipSync,
      'inflate-raw': zlib.inflateRawSync,
      'deflate-raw': zlib.deflateRawSync,
    }
    try { return ok(fns[op](input).toString('base64')) } catch (e) { return fail(e) }
  },
})

runInContext(bootstrap, ctx, { filename: 'bootstrap.js' })

const check = (name, actual, expected) => {
  const a = String(actual)
  const e = String(expected)
  if (a === e) {
    console.log(`ok   ${name}`)
  } else {
    failures++
    console.log(`FAIL ${name}\n  actual:   ${a}\n  expected: ${e}`)
  }
}

/* ---- Buffer shim vs node Buffer ---- */
const sample = '中文 abc \u00e9 \ud83d\ude00 end'
const run = (expr) => runInContext(expr, ctx)
check('utf8 -> hex', run(`Buffer.from(${JSON.stringify(sample)}).toString('hex')`), Buffer.from(sample).toString('hex'))
check('utf8 -> base64', run(`Buffer.from(${JSON.stringify(sample)}).toString('base64')`), Buffer.from(sample).toString('base64'))
check('utf8 roundtrip', run(`Buffer.from(Buffer.from(${JSON.stringify(sample)}).toString('base64'), 'base64').toString('utf8')`), sample)
check('hex decode', run(`Buffer.from('48656c6c6f', 'hex').toString()`), 'Hello')
check('latin1', run(`Buffer.from([228,184,173]).toString('binary')`), Buffer.from([228, 184, 173]).toString('binary'))
check('base64url', run(`Buffer.from([251,255,190]).toString('base64url')`), Buffer.from([251, 255, 190]).toString('base64url'))
check('concat + slice', run(`Buffer.concat([Buffer.from('ab'), Buffer.from('cd')]).slice(1, 3).toString()`), 'bc')
check('alloc fill', run(`Buffer.alloc(4, 7).toString('hex')`), Buffer.alloc(4, 7).toString('hex'))
check('byteLength', run(`Buffer.byteLength(${JSON.stringify(sample)})`), Buffer.byteLength(sample))
check('isBuffer', run(`Buffer.isBuffer(Buffer.from('x'))`), 'true')
check('subarray keeps shim', run(`Buffer.from('abcd').subarray(1).toString('hex')`), Buffer.from('abcd').subarray(1).toString('hex'))
check('json shape', run(`JSON.stringify(Buffer.from([1,2]))`), JSON.stringify(Buffer.from([1, 2])))
check('write', run(`(() => { const b = Buffer.alloc(4); b.write('hi'); return b.toString('hex') })()`), (() => { const b = Buffer.alloc(4); b.write('hi'); return b.toString('hex') })())
check('utf16le', run(`Buffer.from('ab', 'utf16le').toString('hex')`), Buffer.from('ab', 'utf16le').toString('hex'))
for (const bytes of [[0xff], [0xe2, 0x82], [0xe2, 0x28, 0xa1], [0xed, 0xa0, 0x80], [0xf4, 0x90, 0x80, 0x80]]) {
  check(`malformed utf8 ${bytes}`, run(`Buffer.from(${JSON.stringify(bytes)}).toString()`), Buffer.from(bytes).toString())
}
for (const text of ['\ud800', '\udc00', 'a\ud800b']) {
  check('unpaired surrogate', run(`Buffer.from(${JSON.stringify(text)}).toString('hex')`), Buffer.from(text).toString('hex'))
}
check('slice shares storage', run(`(() => { const b = Buffer.from('ab'); b.slice(1)[0] = 99; return b.toString() })()`), 'ac')
check('Buffer.from copies Buffer storage', run(`(() => { const b = Buffer.from('ab'); Buffer.from(b)[0] = 99; return b.toString() })()`), 'ab')
check('concat pads explicit length', run(`Buffer.concat([Buffer.from('a')], 3).toString('hex')`), '610000')
check('write clamps to capacity', run(`(() => { const b = Buffer.alloc(2); return b.write('abcd', 1, 4) })()`), 1)
check('plain Uint8Array is not Buffer', run(`Buffer.isBuffer(new Uint8Array(2))`), false)

/* ---- crypto/zlib bridges ---- */
check('md5', run(`lx.utils.crypto.md5('hello')`), createHash('md5').update('hello').digest('hex'))
check('aes-128-cbc', run(`lx.utils.crypto.aesEncrypt(Buffer.from('secret payload'), 'aes-128-cbc', Buffer.from('0123456789abcdef'), Buffer.from('fedcba9876543210')).toString('base64')`),
  (() => {
    const c = createCipheriv('aes-128-cbc', Buffer.from('0123456789abcdef'), Buffer.from('fedcba9876543210'))
    return Buffer.concat([c.update(Buffer.from('secret payload')), c.final()]).toString('base64')
  })())
check('aes-128-ecb', run(`lx.utils.crypto.aesEncrypt(Buffer.from('secret payload'), 'aes-128-ecb', Buffer.from('0123456789abcdef'), Buffer.alloc(0)).toString('hex')`),
  (() => {
    const c = createCipheriv('aes-128-ecb', Buffer.from('0123456789abcdef'), null)
    return Buffer.concat([c.update(Buffer.from('secret payload')), c.final()]).toString('hex')
  })())
check('randomBytes length', run(`lx.utils.crypto.randomBytes(8).length`), 8)
check('bufToString', run(`lx.utils.buffer.bufToString(Buffer.from('hello').toString('binary'), 'hex')`), Buffer.from('hello').toString('hex'))

/* ---- timers + zlib promise ---- */
const drain = async () => {
  for (let i = 0; i < 200; i++) {
    runInContext('__lx.tick()', ctx)
    await new Promise((r) => setImmediate(r))
    if (pendingHttp.size) await deliverHttp()
  }
}

const deliverHttp = async () => {
  for (const [id, spec] of [...pendingHttp.entries()]) {
    pendingHttp.delete(id)
    try {
      const res = await fetch(spec.url, {
        method: spec.method,
        headers: spec.headers,
        body: spec.body == null ? undefined : (spec.bodyIsBase64 ? Buffer.from(spec.body, 'base64') : spec.body),
        redirect: spec.follow > 0 ? 'follow' : 'manual',
      })
      const bytes = new Uint8Array(await res.arrayBuffer())
      const headers = {}
      res.headers.forEach((v, k) => { headers[k] = v })
      runInContext('__lx.httpDone', ctx)
      ctx.__lx.httpDone(id, null, res.status, res.statusText, JSON.stringify(headers), bytes)
    } catch (e) {
      ctx.__lx.httpDone(id, String(e.message || e), 0, '', '{}', new Uint8Array(0))
    }
  }
}

/* ---- fake user script exercising the documented API ---- */
const userScript = `
/**
 * @name probe source
 * @description probe
 * @version 1.2.3
 * @author tester
 */
const { EVENT_NAMES, request, on, send, utils } = window.lx

const httpRequest = (url, options) => new Promise((resolve, reject) => {
  request(url, options, (err, resp) => {
    if (err) return reject(err)
    resolve(resp)
  })
})

on(EVENT_NAMES.request, ({ source, action, info }) => {
  switch (action) {
    case 'musicUrl':
      return httpRequest('__ORIGIN__/get?id=' + info.musicInfo.songmid, { method: 'post', headers: { 'X-Probe': '1' }, form: { a: '1' } })
        .then(resp => {
          if (resp.statusCode !== 200) throw new Error('bad status ' + resp.statusCode)
          if (resp.body.method !== 'POST') throw new Error('bad method ' + resp.body.method)
          if (resp.body.body !== 'a=1') throw new Error('bad form body ' + resp.body.body)
          if (resp.body.headers['x-probe'] !== '1') throw new Error('missing header')
          if (resp.headers['x-echo-method'] !== 'POST') throw new Error('missing response header')
          return 'https://example.com/' + source + '/' + info.type + '/' + utils.crypto.md5(String(resp.body.args.id)) + '.mp3'
        })
    case 'lyric':
      return new Promise(resolve => setTimeout(() => resolve({ lyric: '[00:00.00]hello', tlyric: null }), 30))
    case 'pic':
      return Promise.resolve('https://example.com/pic.jpg')
  }
  return Promise.reject(new Error('unsupported action'))
})

send(EVENT_NAMES.inited, {
  status: true,
  openDevTools: false,
  sources: {
    kw: { name: 'kw', type: 'music', actions: ['musicUrl'], qualitys: ['128k', '320k', 'flac'] },
    local: { name: 'local', type: 'music', actions: ['musicUrl', 'lyric', 'pic'], qualitys: [] },
    bad: { name: 'nope', type: 'music', actions: ['musicUrl'], qualitys: ['128k'] },
  },
})
`

const script = userScript.replace('__ORIGIN__', origin)
runInContext(`__lx.setScriptInfo(${JSON.stringify(JSON.stringify({ name: 'probe source', version: '1.2.3', rawScript: script }))})`, ctx)
runInContext(script, ctx, { filename: 'user-api.js' })

const state = JSON.parse(runInContext('__lx.state()', ctx))
check('inited', state.inited, 'true')
check('handler registered', state.hasHandler, 'true')
check('sources filtered', Object.keys(state.init.sources).sort().join(','), 'kw,local')
check('kw actions', state.init.sources.kw.actions.join(','), 'musicUrl')
check('local actions', state.init.sources.local.actions.join(','), 'musicUrl,lyric,pic')
check('script info', runInContext('lx.currentScriptInfo.version', ctx), '1.2.3')

const dispatch = async (id, source, action, info) => {
  ctx.__lx.dispatch(id, source, action, JSON.stringify(info))
  for (let i = 0; i < 400; i++) {
    runInContext('__lx.tick()', ctx)
    if (pendingHttp.size) await deliverHttp()
    await new Promise((r) => setTimeout(r, 2))
    const raw = ctx.__lx.take(id)
    if (raw) return JSON.parse(raw)
  }
  return { ok: false, err: 'timeout' }
}

const info = { type: '320k', musicInfo: { songmid: 'abc123', name: 'n', singer: 's' } }
const urlRes = await dispatch('r1', 'kw', 'musicUrl', info)
check('musicUrl ok', urlRes.ok, 'true')
check('musicUrl value', urlRes.value, `https://example.com/kw/320k/${createHash('md5').update('abc123').digest('hex')}.mp3`)

const lyricRes = await dispatch('r2', 'local', 'lyric', info)
check('lyric via setTimeout', lyricRes.ok && lyricRes.value.lyric, '[00:00.00]hello')

const picRes = await dispatch('r3', 'local', 'pic', info)
check('pic', picRes.value, 'https://example.com/pic.jpg')

const badRes = await dispatch('r4', 'kw', 'unknown', info)
check('unknown action rejects', badRes.ok, 'false')

await drain()
server.close()
if (logs.length) console.log('logs:', logs)
console.log(failures ? `\n${failures} check(s) failed` : '\nall checks passed')
process.exit(failures ? 1 : 0)
