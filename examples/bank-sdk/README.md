# GTIPAY Bank API sandbox

External application integration example for AGILANG Native. One shared synthetic account starts with ZMW 600. All money fields use integer ngwee. This example is independent of the EMV simulator and HSM signer. It cannot contact a bank, move real money or process card data.

## Run locally

Use Node.js 22 or newer in this directory. No package installation is required. Node runs the external SDK test fixture only. The AGILANG runtime does not depend on Node.

```sh
node --test bank.test.mjs
node sandbox.mjs
```

Open http://127.0.0.1:4580 for the web demo. Try reserving 12500 ngwee. Available funds fall from ZMW 600 to ZMW 475. Release restores ZMW 600. Capture instead reduces the posted balance to ZMW 475. Restarting the server clears all state and rotates credentials.

## Browser and server SDK

Import bank.mjs from your application. The demo browser uses bankClient() with an HttpOnly same-origin session. Server software passes the temporary bearer token from the sandbox console through its own environment. Keep it out of browser bundles.

```js
import { bankClient } from './bank.mjs'
const bank = bankClient({
  origin: 'http://127.0.0.1:4580',
  token: process.env.BANK_LAB_TOKEN
})
const hold = await bank.hold(12500, 'order-123-hold')
await bank.capture(hold.id, 'order-123-capture')
console.log(await bank.balance(), await bank.history())
```

Use bank.release(hold.id, 'order-123-release') instead of capture to cancel. Save a separate operation key for each change before sending. After timeout, retry with the identical key and payload. A replay returns the original result even if the hold later closed. Check history for current state. Changing a payload under an existing key returns HTTP 409. Validation errors do not consume keys. Idempotency lasts only for this process.

## Banking software

Import openapi.json into a client generator for other languages. The five endpoints cover balances, activity, holds, full capture and full release. Each write accepts a JSON key of 8–64 letters, digits, underscores or hyphens. Holds require ZMW and 1–50000 ngwee. Reads return a balance or an ordered event list. Writes return the hold snapshot. Errors have an error field. There is no partial capture.

For AGILANG Native, include the functions in bank.agi in your application without its example main. Call bank_balance(token), bank_history(token), bank_hold(token, 12500, 101), bank_capture(token, hold_id, 102) or bank_release(token, hold_id, 103). Use only sandbox-issued hex tokens and returned hold IDs, never arbitrary text in the native request builder. Check the http.request status and decode the response body byte array before using the result. The example main issues no requests.

## Boundaries

This fixture grants every local visitor access to the same test account. Keep it on loopback and do not expose it through a proxy. It lacks customer identity, persistent accounting, bank-specific consent and authorization, settlement and reconciliation. Do not use real customer information or bank credentials.
