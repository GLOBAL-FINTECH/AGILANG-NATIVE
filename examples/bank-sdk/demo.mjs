import {bankClient} from './bank.mjs'
const bank = bankClient()
const el = s => document.querySelector(s)
const money = n => 'ZMW ' + (n / 100).toFixed(2)
let busy = false
async function refresh() {
  const [b, events] = await Promise.all([bank.balance(), bank.history()])
  el('#balance').textContent = money(b.available)
  el('#details').textContent = 'Posted ' + money(b.posted) + '   ·   Reserved ' + money(b.reserved)
  const list = el('#history')
  list.replaceChildren()
  const seen = new Set()
  for (const event of events.reverse()) {
    const row = document.createElement('article')
    const label = document.createElement('span')
    label.textContent = money(event.amount) + ' · ' + event.state + ' · ' + event.id.slice(-6)
    row.append(label)
    if (!seen.has(event.id) && event.state === 'held') {
      for (const action of ['capture','release']) {
        const button = document.createElement('button')
        button.textContent = action === 'capture' ? 'Capture' : 'Release'
        button.onclick = () => submit(key => bank[action](event.id,key))
        row.append(button)
      }
    }
    seen.add(event.id)
    list.append(row)
  }
  if (!events.length) list.textContent = 'No transactions yet.'
}
async function submit(operation) {
  if (busy) return
  busy = true
  document.querySelectorAll('button').forEach(b => b.disabled = true)
  try {
    const result = await operation(crypto.randomUUID())
    el('p').textContent = money(result.amount) + ' · ' + result.state
  } catch (e) {
    el('p').textContent = e.status ? e.message : 'Outcome unknown. Check activity before retrying.'
  } finally {
    try { await refresh() } catch { el('p').textContent = 'Refresh failed. Check activity before retrying.' }
    busy = false
    document.querySelectorAll('button').forEach(b => b.disabled = false)
  }
}
el('form').onsubmit = e => {
  e.preventDefault()
  submit(key => bank.hold(el('#amount').valueAsNumber,key))
}
refresh().catch(() => el('p').textContent = 'Cannot load sandbox account.')
