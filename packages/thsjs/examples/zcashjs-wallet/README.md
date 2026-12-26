# thsjs with a ZcashJS wallet

A test that sends Regtest funds to a ZcashJS wallet and checks when they can be
spent. Change `src/wallet.js` into your app's wallet code; the test shows how to
drive it with thsjs.

| Step | What the test checks |
| --- | --- |
| `fundAddress` | THS has broadcast the payment. |
| 3 blocks | The wallet sees the funds, but can't spend them yet. |
| 4 blocks | The funds are spendable. |

Three isn't enough: the wallet only spends notes mined before its anchor, 3
blocks below the tip (`confirmations` in `src/wallet.js`). When to credit a customer is up to
your app.

## Run

Use Node 22.23.4 for ZcashJS 0.1.3, which `npm ci` installs from npm, and THS
[v0.5.1](https://github.com/zcashlabs/thus-spoke-zakura/releases/tag/v0.5.1) or
newer with the native runtime installed. From the repository root:

```sh
npm ci --prefix packages/thsjs && npm run build --prefix packages/thsjs
npm ci --prefix packages/thsjs/examples/zcashjs-wallet
npm test --prefix packages/thsjs/examples/zcashjs-wallet
```

Expected output:

```
✔ a funded payment becomes spendable after enough confirmations
ℹ pass 1
ℹ fail 0
```

Copying this folder into your own project? Install thsjs as the
[package README](../../README.md) describes instead of using `file:../..`.
