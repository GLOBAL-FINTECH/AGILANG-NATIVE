# Offline issuer and POS example

Run from the repository root with the AGILANG Native toolchain installed.

```powershell
cargo test -p agilang-codegen-c --test emv_pos
agilang build examples/native/emv_pos.agi -o emv_pos.exe
.\emv_pos.exe
$LASTEXITCODE
```

The Cargo check generates C. Running the built example exercises the scenarios. Expect exit 0, two pass messages and two unsigned AGI1 test requests. Exit codes 1–9 identify APDU checks and 10–29 identify issuer or payment checks in the source.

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

## Optional HSM pre-integration (offline)

The AGILANG example exports ISSUE and HOLD requests. The separate Bash gateway accepts one request at a time. It never sends traffic or approves transactions. It signs a lab envelope with OpenSSL 3 via a PKCS#11 provider and checks the result against a pinned public key. No software fallback is enabled in sign.sh. A PKCS#11 URI alone cannot prove hardware custody. Confirm key provenance and access policy with your HSM administrator.

Run the isolated software tests on Linux from repository root with Bash 4+ and OpenSSL 3.

```bash
bash examples/native/issuer/test.sh
```

For a hardware sandbox use only dedicated test keys. Install a compatible OpenSSL provider named pkcs11 and configure its vendor module and authentication in a trusted service environment. Use trusted PATH, OpenSSL configuration and private temporary storage. Never place PINs or private keys in the registry. Keep registry files read-only to the signing account. Do not expose this CLI as a network service.

For each approved issuer alias and operation, configure two files in an absolute registry directory. No routes ship enabled.

- BANK_A.HOLD.route contains one line such as `pkcs11:token=LAB;object=BANK_A_HOLD;type=private`.
- BANK_A.HOLD.pem contains the corresponding public key in PEM format. Use a SHA-256 compatible signing key such as ECDSA P-256.
- Configure BANK_A.ISSUE separately. Repeat for each issuer using a unique alias of 1–32 uppercase letters, digits or underscores and separate key bindings. Remove the route to disable it.

Pass one exact AGI1 line from the example as a quoted argument.

```bash
bash examples/native/issuer/sign.sh /etc/agilang/lab-routes 'AGI1|BANK_A|HOLD|1|GTIP|ZMW|50000'
```

The signed bytes are ASCII `AGILANG-LAB|AGI1|issuer|operation|id|GTIP|ZMW|amount|nonce` without a newline. The final field appended after another pipe is the Base64 signature. The nonce is 16 random bytes encoded as lowercase hex. It does not provide replay protection by itself. IDs are positive decimal integers up to 15 digits. ISSUE requires zero and HOLD permits 1–50000 ngwee.

The aliases are fictional. This is a shared envelope for testing, not a bank protocol. No issuer endpoints, payment HSM commands or real customer identifiers are included. Live work requires each issuer's interface contract, approved cryptographic profile, authenticated transport, response verification, durable replay and reconciliation controls, and sandbox acceptance. The local simulator operates independently of the signer.
