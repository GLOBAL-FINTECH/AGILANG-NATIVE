#!/usr/bin/env bash
# Test-only shim replaces the PKCS#11 provider call with ephemeral EC keys.
set -euo pipefail
umask 077
gateway="$(cd "$(dirname "$0")" && pwd)/sign.sh"
export REAL_SSL=$(command -v openssl)
export LAB_TMP=$(mktemp -d)
trap 'rm -rf -- "$LAB_TMP"' EXIT
cd "$LAB_TMP"
mkdir routes
for id in BANK_A BANK_B; do
    openssl genpkey -algorithm EC -pkeyopt ec_paramgen_curve:P-256 -out "$id.key"
    for op in ISSUE HOLD; do
        openssl pkey -in "$id.key" -pubout -out "routes/$id.$op.pem"
        echo "pkcs11:token=TEST;object=$id;type=private" > "routes/$id.$op.route"
    done
done
cat > openssl <<'SHIM'
#!/usr/bin/env bash
set -eu
if [[ $1 == dgst && ${3:-} == -provider ]]; then
    [[ $4 == default && $5 == -provider && $6 == pkcs11 && $7 == -sign ]]
    case "$8" in
        'pkcs11:token=TEST;object=BANK_A;type=private') key=BANK_A ;;
        'pkcs11:token=TEST;object=BANK_B;type=private') key=BANK_B ;;
        *) exit 1 ;;
    esac
    shift 8
    exec "$REAL_SSL" dgst -sha256 -sign "$LAB_TMP/$key.key" "$@"
fi
exec "$REAL_SSL" "$@"
SHIM
chmod 700 openssl
sign() { bash "$gateway" "$LAB_TMP/routes" "$1"; }
deny() {
    if sign "$1" > output 2>/dev/null || [[ -s output ]]; then
        echo "Expected rejection" >&2
        exit 1
    fi
}
hold='AGI1|BANK_A|HOLD|1|GTIP|ZMW|50000'
# Exercise real OpenSSL with a missing provider before installing the shim.
OPENSSL_CONF=/dev/null OPENSSL_MODULES="$LAB_TMP/routes" deny "$hold"
export PATH="$LAB_TMP:$PATH"
for req in "$hold" 'AGI1|BANK_B|ISSUE|7001|GTIP|ZMW|0'; do
    envelope=$(sign "$req")
    [[ $envelope == "AGILANG-LAB|$req|"* ]]
    printf '%s' "${envelope%|*}" > body
    printf '%s' "${envelope##*|}" | openssl base64 -d -A > sig
    IFS='|' read -r version issuer op rest <<< "$req"
    openssl dgst -sha256 -verify "routes/$issuer.$op.pem" -signature sig body
    echo x >> body
    if openssl dgst -sha256 -verify "routes/$issuer.$op.pem" -signature sig body >/dev/null 2>&1; then exit 1; fi
done
deny "${hold/BANK_A/UNKNOWN}"
deny "${hold/HOLD/ISSUE}"
deny "${hold/50000/50001}"
deny "${hold/50000/0}"
deny "${hold/ZMW/USD}"
deny "$hold|extra"
cp routes/BANK_B.HOLD.pem routes/BANK_A.HOLD.pem
deny "$hold"
echo 'disabled' > routes/BANK_B.HOLD.route
deny "${hold/BANK_A/BANK_B}"
echo 'Issuer gateway tests passed'
