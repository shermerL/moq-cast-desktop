## ADDED Requirements

### Requirement: Save one explicit server on demand

The application SHALL persist at most one Relay endpoint when the user selects Save beside the address field, without requiring a connection. The stored address SHALL consist only of its scheme, host and effective port; paths and query parameters are never stored, and the form notes when an address includes them. Startup SHALL prefill the form without starting any connection or media action.

#### Scenario: Save and reopen a private address

- **WHEN** a user selects Save with a server address and later restarts the app
- **THEN** the form contains only the server origin, and the user supplies any required path or access parameters and connects manually.

#### Scenario: An unsuccessful replacement does not overwrite the record

- **WHEN** a different server fails to connect, or the user fills in another address without saving
- **THEN** the previous saved server is still available after restart; only a later Save replaces it.

### Requirement: Bind the optional certificate pin to its server

The application SHALL store the currently entered valid SHA-256 pin together with the address in the same Save action and SHALL bind it to the scheme, host and effective port. Ordinary TLS validation SHALL still apply when connecting without a pin.

#### Scenario: Certificate or endpoint changes

- **WHEN** a server presents a different certificate from the saved pin
- **THEN** the connection fails and preserves the saved entry until the user saves a newly verified pin.
- **WHEN** the user saves a different scheme, host or effective port
- **THEN** the old pin does not transfer to the new server.

### Requirement: Clear local settings without affecting sessions

The user SHALL be able to clear the saved server and its pin by emptying the address field and selecting Save, without disconnecting or altering other preferences. Diagnostic exports SHALL exclude the saved record and private form values.

#### Scenario: Remove a previously saved server

- **WHEN** the user empties the address on the connection form and selects Save
- **THEN** a subsequent launch shows an empty address and fingerprint, and preserves unrelated settings.
