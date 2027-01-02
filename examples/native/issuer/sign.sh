#!/usr/bin/env bash
# Offline pre-integration only. Run with trusted configuration and executable paths.
set -euo pipefail
umask 077
export LC_ALL=C
reject() { echo "Issuer envelope rejected: $1" >&2; exit 1; }
[[ $# == 2 ]] || reject "expected registry directory and one request"
registry=$1
request=$2
pattern='^AGI1[|]([A-Z0-9_]{1,32})[|](HOLD|ISSUE)[|]([1-9][0-9]{0,14})[|]GTIP[|]ZMW[|](0|[1-9][0-9]{0,4})$'
[[ $request =~ $pattern ]] || reject "request format"
issuer=${BASH_REMATCH[1]}
op=${BASH_REMATCH[2]}
amount=${BASH_REMATCH[4]}
if [[ $op == HOLD ]]; then
    (( amount > 0 && amount <= 50000 )) || reject "hold amount"
else
    (( amount == 0 )) || reject "issuance amount"
fi
[[ $registry == /* && -d $registry ]] || reject "absolute registry directory required"
route="$registry/$issuer.$op"
[[ -f $route.route && -f $route.pem ]] || reject "unconfigured route"
mapfile -t settings < "$route.route"
[[ ${#settings[@]} == 1 ]] || reject "ambiguous route"
uri=${settings[0]}
[[ $uri =~ ^pkcs11:token=[a-zA-Z0-9_-]+\;object=[a-zA-Z0-9_-]+\;type=private$ ]] || reject "invalid key reference"
work=$(mktemp -d)
trap 'rm -rf -- "$work"' EXIT
# Domain separation keeps these signatures specific to the offline demonstration.
nonce=$(openssl rand -hex 16)
[[ $nonce =~ ^[0-9a-f]{32}$ ]] || reject "nonce"
body="AGILANG-LAB|$request|$nonce"
printf '%s' "$body" > "$work/body"
openssl dgst -sha256 -provider default -provider pkcs11 -sign "$uri" \
    -out "$work/signature" "$work/body" </dev/null || reject "HSM signing unavailable"
openssl dgst -sha256 -verify "$route.pem" -signature "$work/signature" \
    "$work/body" >/dev/null || reject "signature verification"
sig=$(openssl base64 -A -in "$work/signature")
[[ -n $sig ]] || reject "empty signature"
printf '%s|%s\n' "$body" "$sig"
