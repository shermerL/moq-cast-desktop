## 1. Application

- [x] 1.1 Add a Save control beside the address field on the three native forms and store one machine-local record on click, without requiring a connection.
- [x] 1.2 Store the scheme, host and effective port plus the entered valid SHA-256 fingerprint in the same action, and restore the form on launch for a manual connect.
- [x] 1.3 Replace the record only on a later Save, clear it by saving an empty address, and never persist paths or query parameters.
- [x] 1.4 Document manual reconnect, credential handling and the Save/Saved copy.

## 2. Validation

- [x] 2.1 Verify restore, replacement and clearing after quitting and relaunching the macOS and Linux applications (Ubuntu 24.04 on Xvfb), including an unsaved replacement.
- [ ] 2.2 Inspect local persisted data and the contents of generated diagnostic archives for private fixture values.
- [ ] 2.3 Verify the native form layouts and batch the affected screens for visual review.
- [ ] 2.4 Check a failed connection to another server and certificate rotation with the manual Save workflow.
