/* Runtime shim that reproduces the lx-music-desktop user-api renderer environment
 * (see src/main/modules/userApi/renderer/preload.js in the desktop project) on top
 * of a bare QuickJS context. Host side provides the __host_* functions. */
;(function () {
  'use strict'
  var G = globalThis
  G.window = G
  G.self = G

  /* ---------------- codecs ---------------- */
  var B64C = 'ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/'
  var B64R = new Int16Array(256).fill(-1)
  for (var bi = 0; bi < 64; bi++) B64R[B64C.charCodeAt(bi)] = bi
  B64R[45] = 62
  B64R[95] = 63

  var utf8Encode = function (str) {
    var out = []
    for (var i = 0; i < str.length; i++) {
      var c = str.charCodeAt(i)
      if (c < 0x80) {
        out.push(c)
      } else if (c < 0x800) {
        out.push(0xc0 | (c >> 6), 0x80 | (c & 0x3f))
      } else if (c >= 0xd800 && c <= 0xdbff && i + 1 < str.length) {
        var c2 = str.charCodeAt(i + 1)
        if (c2 >= 0xdc00 && c2 <= 0xdfff) {
          var cp = 0x10000 + ((c & 0x3ff) << 10) + (c2 & 0x3ff)
          out.push(0xf0 | (cp >> 18), 0x80 | ((cp >> 12) & 0x3f), 0x80 | ((cp >> 6) & 0x3f), 0x80 | (cp & 0x3f))
          i++
        } else {
          out.push(0xef, 0xbf, 0xbd)
        }
      } else if (c >= 0xd800 && c <= 0xdfff) {
        out.push(0xef, 0xbf, 0xbd)
      } else {
        out.push(0xe0 | (c >> 12), 0x80 | ((c >> 6) & 0x3f), 0x80 | (c & 0x3f))
      }
    }
    return new Uint8Array(out)
  }

  var utf8Decode = function (b) {
    var out = ''
    var i = 0
    while (i < b.length) {
      var c = b[i++]
      if (c < 0x80) {
        out += String.fromCharCode(c)
      } else {
        var need = c >= 0xc2 && c <= 0xdf ? 1 : c >= 0xe0 && c <= 0xef ? 2 : c >= 0xf0 && c <= 0xf4 ? 3 : 0
        if (!need) { out += '\ufffd'; continue }
        var cp = c & (need === 1 ? 0x1f : need === 2 ? 0x0f : 0x07)
        var valid = true
        for (var j = 0; j < need; j++) {
          var next = b[i]
          var low = j === 0 && c === 0xe0 ? 0xa0 : j === 0 && c === 0xf0 ? 0x90 : 0x80
          var high = j === 0 && c === 0xed ? 0x9f : j === 0 && c === 0xf4 ? 0x8f : 0xbf
          if (i >= b.length || next < low || next > high) { valid = false; break }
          cp = (cp << 6) | (next & 0x3f)
          i++
        }
        if (!valid) out += '\ufffd'
        else if (cp < 0x10000) out += String.fromCharCode(cp)
        else {
          cp -= 0x10000
          out += String.fromCharCode(0xd800 + (cp >> 10), 0xdc00 + (cp & 0x3ff))
        }
      }
    }
    return out
  }

  var base64Encode = function (bytes, urlSafe) {
    var out = ''
    var i = 0
    for (; i + 2 < bytes.length; i += 3) {
      var n = (bytes[i] << 16) | (bytes[i + 1] << 8) | bytes[i + 2]
      out += B64C[(n >> 18) & 63] + B64C[(n >> 12) & 63] + B64C[(n >> 6) & 63] + B64C[n & 63]
    }
    var rest = bytes.length - i
    if (rest === 1) {
      var a = bytes[i] << 16
      out += B64C[(a >> 18) & 63] + B64C[(a >> 12) & 63] + (urlSafe ? '' : '==')
    } else if (rest === 2) {
      var b = (bytes[i] << 16) | (bytes[i + 1] << 8)
      out += B64C[(b >> 18) & 63] + B64C[(b >> 12) & 63] + B64C[(b >> 6) & 63] + (urlSafe ? '' : '=')
    }
    if (urlSafe) out = out.replace(/\+/g, '-').replace(/\//g, '_')
    return out
  }

  var base64Decode = function (str) {
    str = String(str).replace(/[^A-Za-z0-9+/\-_]/g, '')
    var out = new Uint8Array(((str.length * 3) / 4) | 0)
    var p = 0
    var buf = 0
    var bits = 0
    for (var i = 0; i < str.length; i++) {
      var v = B64R[str.charCodeAt(i)]
      if (v < 0) continue
      buf = (buf << 6) | v
      bits += 6
      if (bits >= 8) {
        bits -= 8
        out[p++] = (buf >> bits) & 0xff
      }
    }
    return out.subarray(0, p)
  }

  var hexEncode = function (bytes) {
    var out = ''
    for (var i = 0; i < bytes.length; i++) {
      var h = bytes[i].toString(16)
      out += h.length === 1 ? '0' + h : h
    }
    return out
  }

  var hexDecode = function (str) {
    str = String(str).replace(/[^0-9a-fA-F]/g, '')
    if (str.length & 1) str = str.slice(0, -1)
    var out = new Uint8Array(str.length / 2)
    for (var i = 0; i < out.length; i++) out[i] = parseInt(str.substr(i * 2, 2), 16)
    return out
  }

  var latin1Encode = function (str) {
    var out = new Uint8Array(str.length)
    for (var i = 0; i < str.length; i++) out[i] = str.charCodeAt(i) & 0xff
    return out
  }

  var latin1Decode = function (bytes) {
    var out = ''
    for (var i = 0; i < bytes.length; i += 4096) {
      out += String.fromCharCode.apply(null, Array.prototype.slice.call(bytes.subarray(i, i + 4096)))
    }
    return out
  }

  var utf16leEncode = function (str) {
    var out = new Uint8Array(str.length * 2)
    for (var i = 0; i < str.length; i++) {
      var c = str.charCodeAt(i)
      out[i * 2] = c & 0xff
      out[i * 2 + 1] = (c >> 8) & 0xff
    }
    return out
  }

  var utf16leDecode = function (bytes) {
    var out = ''
    for (var i = 0; i + 1 < bytes.length; i += 2) out += String.fromCharCode(bytes[i] | (bytes[i + 1] << 8))
    return out
  }

  var normEnc = function (enc) {
    if (!enc) return 'utf8'
    enc = String(enc).toLowerCase()
    if (enc === 'utf-8') return 'utf8'
    if (enc === 'binary' || enc === 'ascii') return 'latin1'
    if (enc === 'ucs2' || enc === 'ucs-2' || enc === 'utf-16le') return 'utf16le'
    return enc
  }

  var encodeStr = function (str, enc) {
    switch (normEnc(enc)) {
      case 'hex': return hexDecode(str)
      case 'base64':
      case 'base64url': return base64Decode(str)
      case 'latin1': return latin1Encode(str)
      case 'utf16le': return utf16leEncode(str)
      default: return utf8Encode(str)
    }
  }

  var decodeBytes = function (bytes, enc) {
    switch (normEnc(enc)) {
      case 'hex': return hexEncode(bytes)
      case 'base64': return base64Encode(bytes, false)
      case 'base64url': return base64Encode(bytes, true)
      case 'latin1': return latin1Decode(bytes)
      case 'utf16le': return utf16leDecode(bytes)
      default: return utf8Decode(bytes)
    }
  }

  /* ---------------- Buffer ---------------- */
  var Buffer = function Buffer (arg, encOrOffset, length) {
    if (typeof arg === 'string') return Buffer.from(arg, encOrOffset)
    if (typeof arg === 'number') return Buffer.alloc(arg)
    return Buffer.from(arg, encOrOffset, length)
  }

  var wrap = function (u8) {
    Object.setPrototypeOf(u8, Buffer.prototype)
    return u8
  }

  Buffer.prototype = Object.create(Uint8Array.prototype)
  Buffer.prototype.constructor = Buffer

  Buffer.prototype.toString = function (enc, start, end) {
    var view = this
    if (start != null || end != null) view = this.subarray(start || 0, end == null ? this.length : end)
    return decodeBytes(view, enc)
  }
  Buffer.prototype.slice = function (start, end) {
    return wrap(Uint8Array.prototype.subarray.call(this, start, end))
  }
  Buffer.prototype.subarray = function (start, end) {
    return wrap(Uint8Array.prototype.subarray.call(this, start, end))
  }
  Buffer.prototype.toJSON = function () {
    return { type: 'Buffer', data: Array.prototype.slice.call(this) }
  }
  Buffer.prototype.equals = function (other) {
    if (!other || other.length !== this.length) return false
    for (var i = 0; i < this.length; i++) if (this[i] !== other[i]) return false
    return true
  }
  Buffer.prototype.write = function (str, offset, length, enc) {
    if (typeof offset === 'string') { enc = offset; offset = 0 }
    if (typeof length === 'string') { enc = length; length = undefined }
    offset = offset || 0
    var src = encodeStr(str, enc)
    if (!Number.isInteger(offset) || offset < 0 || offset > this.length) throw new RangeError('Buffer.write: invalid offset')
    if (length != null && (!Number.isInteger(length) || length < 0)) throw new RangeError('Buffer.write: invalid length')
    var n = Math.min(src.length, this.length - offset, length == null ? this.length : length)
    for (var i = 0; i < n; i++) this[offset + i] = src[i]
    return n
  }

  Buffer.from = function (value, enc, length) {
    if (typeof value === 'string') return wrap(encodeStr(value, enc).slice())
    if (value == null) throw new TypeError('Buffer.from: invalid value')
    if (value instanceof ArrayBuffer) {
      var off = typeof enc === 'number' ? enc : 0
      var len = typeof length === 'number' ? length : value.byteLength - off
      return wrap(new Uint8Array(value, off, len))
    }
    if (typeof value.length === 'number' || typeof value.byteLength === 'number') {
      var u8 = value instanceof Uint8Array ? value : new Uint8Array(value)
      return wrap(Uint8Array.prototype.slice.call(u8))
    }
    if (value.type === 'Buffer' && Array.isArray(value.data)) return wrap(new Uint8Array(value.data))
    throw new TypeError('Buffer.from: unsupported value')
  }
  Buffer.alloc = function (size, fill) {
    var u8 = new Uint8Array(size | 0)
    if (fill != null) {
      if (typeof fill === 'number') u8.fill(fill & 0xff)
      else {
        var src = typeof fill === 'string' ? encodeStr(fill) : fill
        for (var i = 0; i < u8.length && src.length; i++) u8[i] = src[i % src.length]
      }
    }
    return wrap(u8)
  }
  Buffer.allocUnsafe = Buffer.alloc
  Buffer.isBuffer = function (v) { return v != null && Buffer.prototype.isPrototypeOf(v) }
  Buffer.byteLength = function (v, enc) {
    if (typeof v === 'string') return encodeStr(v, enc).length
    return v ? v.length : 0
  }
  Buffer.concat = function (list, total) {
    var len = 0
    var i
    for (i = 0; i < list.length; i++) len += list[i] ? list[i].length : 0
    if (typeof total === 'number') {
      if (!Number.isInteger(total) || total < 0) throw new RangeError('Buffer.concat: invalid length')
      len = total
    }
    var out = new Uint8Array(len)
    var p = 0
    for (i = 0; i < list.length; i++) {
      var cur = list[i]
      if (!cur) continue
      for (var j = 0; j < cur.length && p < len; j++) out[p++] = cur[j]
    }
    return wrap(out)
  }
  G.Buffer = Buffer

  /* Host bridges answer with {"ok":true,"data":...} so failures can be thrown here. */
  var unwrap = function (raw) {
    var r = JSON.parse(raw)
    if (!r.ok) throw new Error(r.err || 'host call failed')
    return r.data
  }

  var toBytes = function (v, enc) {
    if (v == null) return new Uint8Array(0)
    if (v instanceof Uint8Array) return v
    if (typeof v === 'string') return encodeStr(v, enc)
    return Buffer.from(v)
  }
  var b64 = function (v, enc) { return base64Encode(toBytes(v, enc), false) }

  if (typeof G.TextEncoder !== 'function') {
    G.TextEncoder = function TextEncoder () {}
    G.TextEncoder.prototype.encode = function (str) { return utf8Encode(String(str)) }
    G.TextDecoder = function TextDecoder (enc) { this.encoding = enc || 'utf-8' }
    G.TextDecoder.prototype.decode = function (bytes) { return decodeBytes(toBytes(bytes), this.encoding) }
  }
  if (typeof G.btoa !== 'function') {
    G.btoa = function (str) { return base64Encode(latin1Encode(String(str)), false) }
    G.atob = function (str) { return latin1Decode(base64Decode(String(str))) }
  }

  /* ---------------- console ---------------- */
  var fmt = function (args) {
    var parts = []
    for (var i = 0; i < args.length; i++) {
      var a = args[i]
      if (typeof a === 'string') parts.push(a)
      else if (a instanceof Error) parts.push(a.message + (a.stack ? '\n' + a.stack : ''))
      else {
        try { parts.push(JSON.stringify(a)) } catch (_) { parts.push(String(a)) }
      }
    }
    return parts.join(' ')
  }
  G.console = {
    log: function () { __host_log('log', fmt(arguments)) },
    info: function () { __host_log('log', fmt(arguments)) },
    warn: function () { __host_log('warn', fmt(arguments)) },
    error: function () { __host_log('error', fmt(arguments)) },
    debug: function () { __host_log('log', fmt(arguments)) },
  }

  /* ---------------- internal state ---------------- */
  var lxi = {
    reqSeq: 0,
    httpCalls: {},
    results: {},
    activeRequests: {},
    handlers: { request: null },
    init: null,
    initError: null,
    updateAlert: null,
    timers: {},
    timerSeq: 0,
  }
  G.__lx = lxi

  /* ---------------- timers ---------------- */
  G.setTimeout = function (fn, delay) {
    var id = ++lxi.timerSeq
    var extra = Array.prototype.slice.call(arguments, 2)
    lxi.timers[id] = { fn: fn, at: Date.now() + (delay > 0 ? delay : 0), args: extra, repeat: 0 }
    return id
  }
  G.setInterval = function (fn, delay) {
    var id = ++lxi.timerSeq
    var period = delay > 0 ? delay : 1
    lxi.timers[id] = { fn: fn, at: Date.now() + period, args: [], repeat: period }
    return id
  }
  G.clearTimeout = function (id) { delete lxi.timers[id] }
  G.clearInterval = G.clearTimeout
  G.setImmediate = function (fn) { return G.setTimeout(fn, 0) }
  G.queueMicrotask = function (fn) { Promise.resolve().then(fn) }

  lxi.tick = function () {
    var now = Date.now()
    var ids = Object.keys(lxi.timers)
    for (var i = 0; i < ids.length; i++) {
      var t = lxi.timers[ids[i]]
      if (!t || t.at > now) continue
      if (t.repeat) t.at = now + t.repeat
      else delete lxi.timers[ids[i]]
      try {
        t.fn.apply(null, t.args)
      } catch (err) {
        __host_log('error', 'timer error: ' + (err && err.message ? err.message : String(err)))
      }
    }
    return Object.keys(lxi.timers).length
  }

  lxi.nextDelay = function () {
    var delay = -1
    var now = Date.now()
    Object.keys(lxi.timers).forEach(function (id) {
      var remaining = Math.max(0, lxi.timers[id].at - now)
      delay = delay < 0 ? remaining : Math.min(delay, remaining)
    })
    return delay
  }

  /* ---------------- http ---------------- */
  var normalizeRequest = function (url, options) {
    options = options || {}
    var method = String(options.method || 'get').toUpperCase()
    var headers = {}
    if (options.headers) {
      for (var k in options.headers) {
        if (options.headers[k] == null) continue
        headers[k] = String(options.headers[k])
      }
    }
    var spec = {
      url: String(url),
      method: method,
      headers: headers,
      timeout: typeof options.timeout === 'number' && options.timeout > 0 ? Math.min(options.timeout, 60000) : 60000,
      follow: typeof options.follow_max === 'number' ? options.follow_max : (options.follow ? 5 : 0),
      body: null,
      bodyIsBase64: false,
    }
    var hasHeader = function (name) {
      for (var h in headers) if (h.toLowerCase() === name) return true
      return false
    }
    var payload = null
    if (options.body != null) payload = options.body
    else if (options.form != null) payload = { __form: options.form }
    else if (options.formData != null) payload = { __form: options.formData }

    if (payload != null) {
      if (payload.__form != null) {
        var form = payload.__form
        var pairs = []
        for (var fk in form) pairs.push(encodeURIComponent(fk) + '=' + encodeURIComponent(form[fk] == null ? '' : form[fk]))
        spec.body = pairs.join('&')
        if (!hasHeader('content-type')) headers['Content-Type'] = 'application/x-www-form-urlencoded'
      } else if (typeof payload === 'string') {
        spec.body = payload
      } else if (payload instanceof Uint8Array) {
        spec.body = base64Encode(payload, false)
        spec.bodyIsBase64 = true
      } else {
        spec.body = JSON.stringify(payload)
        if (!hasHeader('content-type')) headers['Content-Type'] = 'application/json'
      }
    }
    return spec
  }

  var lxRequest = function (url, options, callback) {
    var self = this
    if (typeof options === 'function') { callback = options; options = {} }
    var id = 'h' + ++lxi.reqSeq
    lxi.httpCalls[id] = { callback: callback, self: self }
    var spec
    try {
      spec = normalizeRequest(url, options)
    } catch (err) {
      delete lxi.httpCalls[id]
      var e = err instanceof Error ? err : new Error(String(err))
      Promise.resolve().then(function () { if (callback) callback.call(self, e, null, null) })
      return function () {}
    }
    __host_http(id, JSON.stringify(spec))
    return function () {
      if (!lxi.httpCalls[id]) return
      delete lxi.httpCalls[id]
      __host_http_abort(id)
    }
  }

  lxi.httpDone = function (id, err, status, statusText, headersJson, bytes) {
    var call = lxi.httpCalls[id]
    if (!call) return
    delete lxi.httpCalls[id]
    if (!call.callback) return
    try {
      if (err) {
        call.callback.call(call.self, new Error(err), null, null)
        return
      }
      var raw = Buffer.from(bytes)
      var body = raw.toString('utf8')
      try { body = JSON.parse(body) } catch (_) {}
      var headers = {}
      try { headers = JSON.parse(headersJson) } catch (_) {}
      var resp = {
        statusCode: status,
        statusMessage: statusText,
        headers: headers,
        bytes: raw.length,
        raw: raw,
        body: body,
      }
      call.callback.call(call.self, null, resp, body)
    } catch (err2) {
      __host_log('error', 'request callback error: ' + (err2 && err2.message ? err2.message : String(err2)))
    }
  }

  /* ---------------- lx api ---------------- */
  var EVENT_NAMES = { request: 'request', inited: 'inited', updateAlert: 'updateAlert' }
  var ALL_SOURCES = ['kw', 'kg', 'tx', 'wy', 'mg', 'local']
  var SUPPORT_QUALITYS = {
    kw: ['128k', '320k', 'flac', 'flac24bit'],
    kg: ['128k', '320k', 'flac', 'flac24bit'],
    tx: ['128k', '320k', 'flac', 'flac24bit'],
    wy: ['128k', '320k', 'flac', 'flac24bit'],
    mg: ['128k', '320k', 'flac', 'flac24bit'],
    local: [],
  }
  var SUPPORT_ACTIONS = {
    kw: ['musicUrl'],
    kg: ['musicUrl'],
    tx: ['musicUrl'],
    wy: ['musicUrl'],
    mg: ['musicUrl'],
    local: ['musicUrl', 'lyric', 'pic'],
  }

  var handleInit = function (info) {
    if (!info) {
      lxi.initError = 'Missing required parameter init info'
      return
    }
    var sources = {}
    try {
      for (var i = 0; i < ALL_SOURCES.length; i++) {
        var source = ALL_SOURCES[i]
        var us = info.sources ? info.sources[source] : null
        if (!us || us.type !== 'music') continue
        var actions = (SUPPORT_ACTIONS[source] || []).filter(function (a) { return (us.actions || []).indexOf(a) > -1 })
        var qualitys = (SUPPORT_QUALITYS[source] || []).filter(function (q) { return (us.qualitys || []).indexOf(q) > -1 })
        sources[source] = { name: us.name || '', type: 'music', actions: actions, qualitys: qualitys }
      }
    } catch (err) {
      lxi.initError = err && err.message ? err.message : String(err)
      return
    }
    lxi.init = { status: info.status !== false, sources: sources, openDevTools: info.openDevTools === true }
  }

  var lx = {
    EVENT_NAMES: EVENT_NAMES,
    version: '2.0.0',
    env: 'desktop',
    request: lxRequest,
    send: function (eventName, data) {
      return new Promise(function (resolve, reject) {
        switch (eventName) {
          case EVENT_NAMES.inited:
            if (lxi.init) return reject(new Error('Script is inited'))
            handleInit(data)
            resolve()
            break
          case EVENT_NAMES.updateAlert:
            if (!data || typeof data !== 'object' || !data.log) return reject(new Error('log is required.'))
            lxi.updateAlert = { log: String(data.log).substring(0, 1024), updateUrl: data.updateUrl ? String(data.updateUrl) : null }
            resolve()
            break
          default:
            reject(new Error('The event is not supported: ' + eventName))
        }
      })
    },
    on: function (eventName, handler) {
      if (eventName !== EVENT_NAMES.request) return Promise.reject(new Error('The event is not supported: ' + eventName))
      lxi.handlers.request = handler
      return Promise.resolve()
    },
    utils: {
      crypto: {
        aesEncrypt: function (buffer, mode, key, iv) {
          return Buffer.from(unwrap(__host_aes_encrypt(b64(buffer), String(mode), b64(key), b64(iv))), 'base64')
        },
        rsaEncrypt: function (buffer, key) {
          return Buffer.from(unwrap(__host_rsa_encrypt(b64(buffer), String(key))), 'base64')
        },
        randomBytes: function (size) {
          return Buffer.from(unwrap(__host_random_bytes(size | 0)), 'base64')
        },
        md5: function (str) {
          return unwrap(__host_hash('md5', b64(str)))
        },
        sha256: function (str) {
          return unwrap(__host_hash('sha256', b64(str)))
        },
      },
      buffer: {
        from: function () { return Buffer.from.apply(Buffer, arguments) },
        bufToString: function (buf, format) { return Buffer.from(toBytes(buf, 'latin1')).toString(format) },
      },
      zlib: {
        inflate: function (buf) { return zlibCall('inflate', buf) },
        deflate: function (buf) { return zlibCall('deflate', buf) },
        gunzip: function (buf) { return zlibCall('gunzip', buf) },
        gzip: function (buf) { return zlibCall('gzip', buf) },
        inflateRaw: function (buf) { return zlibCall('inflate-raw', buf) },
        deflateRaw: function (buf) { return zlibCall('deflate-raw', buf) },
      },
    },
    currentScriptInfo: { name: '', description: '', version: '', author: '', homepage: '', rawScript: '' },
  }

  var zlibCall = function (op, buf) {
    return new Promise(function (resolve, reject) {
      try {
        resolve(Buffer.from(unwrap(__host_zlib(op, b64(buf))), 'base64'))
      } catch (err) {
        reject(err instanceof Error ? err : new Error(String(err)))
      }
    })
  }

  G.lx = lx

  lxi.setScriptInfo = function (json) {
    var info = JSON.parse(json)
    lx.currentScriptInfo = {
      name: info.name || '',
      description: info.description || '',
      version: info.version || '',
      author: info.author || '',
      homepage: info.homepage || '',
      rawScript: info.rawScript || '',
    }
  }

  lxi.state = function () {
    return JSON.stringify({
      inited: !!lxi.init,
      init: lxi.init,
      error: lxi.initError,
      hasHandler: !!lxi.handlers.request,
      updateAlert: lxi.updateAlert,
      pending: Object.keys(lxi.httpCalls).length,
    })
  }

  var errText = function (err) {
    if (!err) return 'unknown error'
    if (typeof err === 'string') return err
    if (err.message) return String(err.message)
    try { return JSON.stringify(err) } catch (_) { return String(err) }
  }

  lxi.dispatch = function (id, source, action, infoJson) {
    lxi.activeRequests[id] = true
    var handler = lxi.handlers.request
    if (!handler) {
      lxi.results[id] = { ok: false, err: 'Request event is not defined' }
      return
    }
    var info
    try {
      info = JSON.parse(infoJson)
    } catch (err) {
      lxi.results[id] = { ok: false, err: 'bad request info' }
      return
    }
    var promise
    try {
      promise = handler.call(lx, { source: source, action: action, info: info })
    } catch (err) {
      lxi.results[id] = { ok: false, err: errText(err) }
      return
    }
    Promise.resolve(promise).then(function (value) {
      if (!lxi.activeRequests[id]) return
      lxi.results[id] = { ok: true, value: value instanceof Uint8Array ? Buffer.from(value).toString('utf8') : value }
    }, function (err) {
      if (!lxi.activeRequests[id]) return
      lxi.results[id] = { ok: false, err: errText(err) }
    })
  }

  lxi.take = function (id) {
    var res = lxi.results[id]
    if (!res) return null
    delete lxi.results[id]
    delete lxi.activeRequests[id]
    try {
      return JSON.stringify(res)
    } catch (err) {
      return JSON.stringify({ ok: false, err: 'result is not serializable' })
    }
  }

  lxi.drop = function (id) {
    delete lxi.activeRequests[id]
    delete lxi.results[id]
  }
})()
