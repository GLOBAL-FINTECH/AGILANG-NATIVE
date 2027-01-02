import test from 'node:test'
import assert from 'node:assert/strict'
import {sandbox} from './sandbox.mjs'
import {bankClient} from './bank.mjs'

async function fixture(t) {
  const {server,token} = sandbox()
  await new Promise(resolve => server.listen(0,'127.0.0.1',resolve))
  t.after(() => server.close())
  const origin = 'http://127.0.0.1:' + server.address().port
  return {origin, bank:bankClient({origin,token})}
}
test('parallel retries and competing settlement',async t => {
  const {bank} = await fixture(t)
  const replies = await Promise.all(Array.from({length:20},()=>bank.hold(50000,'request1')))
  const {id} = replies[0]
  assert.ok(replies.every(r=>r.id===id))
  assert.equal((await bank.balance()).available,10000)
  await assert.rejects(bank.hold(1,'request1'),/key_conflict/)
  await assert.rejects(bank.hold(10001,'request2'),/insufficient_funds/)
  const results = await Promise.allSettled([bank.capture(id,'request3'),bank.release(id,'request4')])
  assert.equal(results.filter(r=>r.status==='fulfilled').length,1)
  assert.equal((await bank.history()).length,2)
  assert.equal((await bank.balance()).reserved,0)
})
test('capture, release and history',async t=>{
  const {bank} = await fixture(t)
  for (const amount of [0,-1,2.3,50001]) await assert.rejects(bank.hold(amount,'badvalue'),/invalid_amount/)
  const first = await bank.hold(12500,'purchase1')
  await bank.release(first.id,'release1')
  assert.equal((await bank.balance()).available,60000)
  const next = await bank.hold(12500,'purchase2')
  await bank.capture(next.id,'capture2')
  await bank.capture(next.id,'capture2')
  await assert.rejects(bank.release(next.id,'release2'),/already_closed/)
  assert.deepEqual(await bank.balance(),{posted:47500,available:47500,reserved:0,currency:'ZMW'})
  assert.deepEqual((await bank.history()).map(r=>r.state),['held','released','held','captured'])
})
test('browser session, assets and origin checks',async t=>{
  const {origin} = await fixture(t)
  await assert.rejects(bankClient({origin,token:'wrong'}).balance(),/unauthorized/)
  const page = await fetch(origin)
  const cookie = page.headers.get('set-cookie').split(';')[0]
  for (const file of ['demo.css','demo.mjs','bank.mjs']) assert.equal((await fetch(origin+'/'+file)).status,200)
  const post = source=>fetch(origin+'/v1/holds',{method:'POST',headers:{cookie,origin:source,'Content-Type':'application/json'},body:JSON.stringify({amount:100,key:'web-demo',currency:'ZMW'})})
  assert.equal((await post('https://example.org')).status,403)
  assert.equal((await post(origin)).status,200)
  assert.equal((await (await fetch(origin+'/v1/balance',{headers:{cookie}})).json()).available,59900)
})
