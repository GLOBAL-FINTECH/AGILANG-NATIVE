// Development fixture only. One synthetic account, no real issuer transport.
import { createServer } from 'node:http'
import { randomBytes } from 'node:crypto'
import { readFileSync } from 'node:fs'
import { pathToFileURL } from 'node:url'
const random = () => randomBytes(16).toString('hex')
export function sandbox() {
  const token = random(), session = random()
  const holds = new Map(), requests = new Map(), history = []
  let posted = 60000, reserved = 0
  const balance = () => ({currency:'ZMW', posted, reserved, available: posted - reserved})
  const server = createServer(async (req,res) => {
    res.setHeader('Cache-Control','no-store')
    res.setHeader('X-Content-Type-Options','nosniff')
    res.setHeader('Content-Security-Policy',"default-src 'self'; frame-ancestors 'none'; base-uri 'none'")
    function send(status, data) {
      res.writeHead(status, {'Content-Type':'application/json'})
      res.end(JSON.stringify(data))
    }
    const host = '127.0.0.1:' + server.address().port
    const path = req.url
    if (req.headers.host !== host || (req.headers.origin && req.headers.origin !== 'http://' + host))
      return send(403,{error:'origin'})
    if (req.method === 'GET' && ['/', '/demo.css', '/bank.mjs', '/demo.mjs'].includes(path)) {
      const html = path === '/'
      if (html) res.setHeader('Set-Cookie','lab=' + session + '; HttpOnly; SameSite=Strict; Path=/')
      res.setHeader('Content-Type',html ? 'text/html; charset=utf-8' : path === '/demo.css' ? 'text/css' : 'text/javascript')
      return res.end(readFileSync(new URL(html ? './index.html' : '.' + path, import.meta.url)))
    }
    const browser = req.headers.cookie === 'lab=' + session
    if (req.headers.authorization !== 'Bearer ' + token &&
        !(browser && (req.method === 'GET' || req.headers.origin === 'http://' + host)))
      return send(401,{error:'unauthorized'})
    if (req.method === 'GET' && path === '/v1/balance') return send(200,balance())
    if (req.method === 'GET' && path === '/v1/transactions') return send(200,history)
    const action = path.match(/^\/v1\/holds\/(h_[0-9a-f]{32})\/(capture|release)$/)
    if (req.method !== 'POST' || (!action && path !== '/v1/holds')) return send(404,{error:'route'})
    if (req.headers['content-type']?.split(';')[0] !== 'application/json') return send(415,{error:'json_required'})
    let body
    try {
      let text = ''
      req.setEncoding('utf8')
      for await (const chunk of req) {
        text += chunk
        if (text.length > 1024) return send(413,{error:'too_large'})
      }
      body = JSON.parse(text)
    } catch { return send(400,{error:'bad_json'}) }
    if (!body || typeof body.key !== 'string' || !/^[A-Za-z0-9_-]{8,64}$/.test(body.key) ||
        Object.keys(body).sort().join() !== (action ? 'key' : 'amount,currency,key'))
      return send(400,{error:'invalid_fields'})
    if (!action && (body.currency !== 'ZMW' || !Number.isSafeInteger(body.amount) ||
        body.amount < 1 || body.amount > 50000)) return send(422,{error:'invalid_amount_or_currency'})
    // No await between checking the key and committing the state.
    const fingerprint = JSON.stringify([path,body.amount,body.currency])
    const prior = requests.get(body.key)
    if (prior) return prior.fingerprint === fingerprint ? send(prior.status,prior.data) :
      send(409,{error:'key_conflict'})
    function finish(status,data) {
      requests.set(body.key,{fingerprint,status,data})
      send(status,data)
    }
    let item
    if (!action) {
      if (body.amount > posted - reserved) return finish(409,{error:'insufficient_funds'})
      item = {id:'h_' + random(),amount:body.amount,currency:'ZMW',state:'held'}
      reserved += item.amount
    } else {
      const held = holds.get(action[1])
      if (!held) return finish(404,{error:'unknown_hold'})
      if (held.state !== 'held') return finish(409,{error:'already_closed'})
      reserved -= held.amount
      if (action[2] === 'capture') posted -= held.amount
      item = {...held,state:action[2] === 'capture' ? 'captured' : 'released'}
    }
    holds.set(item.id,item)
    history.push({...item,at:new Date().toISOString()})
    finish(200,item)
  })
  return {server,token}
}
if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  const {server,token} = sandbox()
  server.listen(4580,'127.0.0.1',() => {
    console.log('Demo http://127.0.0.1:4580')
    console.log('Temporary sandbox bearer token:',token)
  })
}
