// External integration SDK. Browser clients use same-origin sessions.
export class BankError extends Error {
  constructor(status, code) {
    super(code)
    this.status = status
    this.code = code
  }
}

export function bankClient({ origin = globalThis.location?.origin, token, timeoutMs = 5000 } = {}) {
  const url = new URL(origin)
  if (url.origin !== origin || (url.protocol !== 'https:' &&
      !(url.protocol === 'http:' && url.hostname === '127.0.0.1'))) throw Error('invalid_origin')
  if (globalThis.window && (token || origin !== window.location.origin)) throw Error('use_same_origin_session')
  if (!globalThis.window && !token) throw Error('server_token_required')
  async function call(path, body) {
    const headers = { Accept: 'application/json' }
    if (token) headers.Authorization = 'Bearer ' + token
    if (body) headers['Content-Type'] = 'application/json'
    const response = await fetch(origin + '/v1/' + path, {
      method: body ? 'POST' : 'GET', headers, redirect: 'error',
      credentials: 'same-origin', cache: 'no-store',
      signal: AbortSignal.timeout(timeoutMs), body: JSON.stringify(body)
    })
    const data = await response.json()
    if (!response.ok) throw new BankError(response.status, data.error || 'request_failed')
    return data
  }
  function transition(id, action, key) {
    if (!/^h_[0-9a-f]{32}$/.test(id)) throw Error('invalid_hold')
    return call('holds/' + id + '/' + action, {key})
  }
  return {
    balance: () => call('balance'),
    history: () => call('transactions'),
    hold: (amount, key) => call('holds', { amount, currency: 'ZMW', key }),
    capture: (id, key) => transition(id, 'capture', key),
    release: (id, key) => transition(id, 'release', key)
  }
}
