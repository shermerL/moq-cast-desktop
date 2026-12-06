## Why

Desktop users who return to the same Relay currently have to enter its address and check its certificate fingerprint again after every restart.

## What Changes

- Add an explicit **Save** control beside the address field on all three desktops. Selecting it immediately stores one machine-local record; no connection is required first.
- Store the scheme, host and effective port, plus the currently entered valid SHA-256 certificate fingerprint when present, in the same action. The fingerprint follows its server.
- Only a later **Save** replaces the record; clearing the address and saving removes it. Paths and query parameters are never persisted, and the form notes when an address includes them.
- Restore the connection form on launch and keep connection and media actions manual.

## Capabilities

### New Capabilities

- `remember-relay-server` covers local storage, restoration, certificate scope and forgetting.

## Impact

The native Relay forms and local eframe storage change. Wire messages, network trust policy, SDK versions and diagnostic archive format remain the same.
