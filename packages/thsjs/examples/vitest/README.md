# thsjs with Vitest

Run your tests against a local Zcash Regtest network that thsjs starts and
stops for you. `sandbox.test.js` shows the two ways to do it:

- **Shared:** one sandbox for a group of tests, started in `beforeAll`.
- **Per test:** `withTestTHS` gives one test its own sandbox.

To test your app, pass it `ths.config().lightwalletd` or `ths.config().rpc`
and replace the assertions.

## Run

Use Node 22.23.4 or newer. Extract the `ths-runtime` archive for your platform
from [v0.5.0](https://github.com/zcashlabs/thus-spoke-zakura/releases/tag/v0.5.0).
The released launcher lacks `start --free-ports`, so build the launcher from
the repository root and point it at the extracted runtime:

```sh
cargo build --locked -p thus-spoke-zakura
npm ci --prefix packages/thsjs && npm run build --prefix packages/thsjs
npm ci --prefix packages/thsjs/examples/vitest
THS_BINARY="$PWD/target/debug/ths" THS_RUNTIME_DIR=/path/to/ths-runtime \
  npm test --prefix packages/thsjs/examples/vitest
```

Expected output:

```
Test Files  1 passed (1)
     Tests  4 passed (4)
```

Copying this folder into your own project? Install thsjs as the
[package README](../../README.md) describes instead of using `file:../..`.
