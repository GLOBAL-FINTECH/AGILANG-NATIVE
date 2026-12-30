# Offline issuer and POS example

Run from the repository root with the AGILANG Native toolchain installed.

```powershell
cargo test -p agilang-codegen-c --test emv_pos
agilang build examples/native/emv_pos.agi -o emv_pos.exe
.\emv_pos.exe
$LASTEXITCODE
```

The Cargo check generates C. Running the built example exercises the scenarios. Expect exit 0 and two pass messages. Exit codes 1–9 identify APDU checks and 10–26 identify issuer or payment checks in the source.

## Walkthrough

1. Initialize a single simulated account with 60,000 ngwee (ZMW 600).
2. The mock issuer accepts order 7001 once for the ASCII label GTIP. The order number is a test fixture. It provides no authentication. The issued state lets the simulator render a virtual application profile.
3. The POS selects the test application, requests processing options and reads record 1. It checks exact fixture replies before calling the issuer.
4. The mock issuer allows up to 50,000 ngwee per request. A ZMW 500 hold leaves ZMW 100 available. A repeated request and an overdraw are declined. A new ZMW 100 hold leaves zero available.

Always pass the most recent returned ledger to the next operation. The last successful ID is a high-water mark. Declines do not consume IDs. Restarting the demo resets everything.

| Local status | Meaning |
| --- | --- |
| 0 | Requested operation succeeded |
| 10 | Wrong personalization order, label or already issued |
| 11 | Account has no issued profile |
| 12 | Request ID at or below last approved ID |
| 13 | Nonpositive amount or above the per-request cap |
| 14 | Insufficient available funds |
| 15 | Unexpected card response |

These codes belong to this demo. The caller controls all in-memory state. Matching a label does not authenticate a card. This fixture does not implement physical chip writing, issuer credentials, EMV cryptograms, live network authorization, durable accounting, reversal, capture or settlement. Use synthetic data only.
