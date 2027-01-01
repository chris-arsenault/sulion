# 0045. Manage AWS IAM Identity Center sessions inside the secret broker

Accepted 2027-01-01. Extends [0028](0028-with-cred-as-the-only-credential-path.md).

## Context

Copying AWS access keys into a static bundle repeats at every role expiry.
The browser, broker and shell typically run on separate machines. An Identity
Center access token can obtain credentials for multiple assigned accounts,
while a terminal grant should authorize only the selected role.

## Decision

Use the AWS SDK's device authorization flow. A browser-authenticated request
starts a short-lived attempt held in broker memory and scoped to the Sulion
principal. The browser visits AWS, which handles federation and MFA. The
broker exchanges the device code and lists accounts and roles. Only after
AWS issues credentials for the chosen account and role does the broker save
the connection. Reauthentication uses that same account and role.

Use the existing encrypted payload with a nested structure for managed
bundles. Legacy bundles remain flat string maps. The managed session,
registration, credentials and any additional environment values share the
broker's encryption boundary. The browser receives configuration metadata,
the verification link and user code, and account and role choices. The
existing signed use route can release only role credentials and the bundle's
additional environment values.

Renew credentials on demand. Lock the bundle row during renewal to serialize
concurrent refreshes, persist rotated tokens, then check effective grants
again. Keep user edits versioned separately from renewal so a late sign-in
cannot undo a disconnect. Preserve grants for ordinary reauthentication.
An explicit disconnect discards the session and revokes the bundle's grants.

## Alternatives and consequences

A shared AWS CLI profile in the development home would put the broader SSO
cache within reach of terminal processes. Intercepting a portal login would
depend on private browser state. Device authorization needs neither browser
interception nor an inbound callback. No scheduled worker renews unused roles.

A broker restart interrupts pending approvals. Saved connections survive.
Expired sign-in requires human approval, and an already running command
retains its original environment until exit. The broker now needs outbound
HTTPS to the regional AWS OIDC and SSO services. See the
[operator guide](../secrets.md#aws-iam-identity-center).
