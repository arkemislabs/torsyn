---
name: backend
title: APIs, data and migrations that survive production
when: Endpoints, database queries or schema, background jobs, auth, or calls to external services.
personas: security, performance, correctness
---
# Backend

## APIs
- **validate-at-edge**: every input checked against a schema where it enters; errors name the field and why.
- **errors-for-agents-and-people**: an error says what failed, how to fix it, a stable code and context;
  failure is never a 200 or exit 0.
- **pagination**: lists paginate (cursors for large or changing data); bounded page sizes.
- **idempotency**: creates, payments and anything retried accept an idempotency key.
- **compatibility**: add fields, don't rename or remove them, unless the user agreed to a new version.
- **outbound**: every call has a timeout; retry with backoff only what is safe to repeat.

## Who may do what (critical)
- **authorize-the-record**: check access for the specific record or tenant on every request, not only at
  the route. Deny by default.
- **no-client-ownership**: an id from the client never proves ownership; look it up against the signed-in
  user or tenant.
- **rate-limits**: on sign-in, sign-up, password reset, invites and expensive operations.
- **redirects**: only to allow-listed destinations. Server-side fetches of user URLs: block internal
  addresses.

## Data
- **transactions**: writes that must stay consistent share one transaction.
- **constraints**: uniqueness in a database constraint, not only in code ("find or create" without a unique
  index races).
- **queries**: new query patterns get an index; read the plan for anything on a big table; no N+1.
- **parameters**: parameterized queries only; never build SQL or shell commands from strings.

## Migrations
- **expand-contract**: add the new thing, move data, remove the old thing in a later release; code in
  between works with both schemas.
- **safe-columns**: new non-null columns get a default or a backfill; backfill large tables in batches.
- **locks**: no long locks on large tables; know and state the rollback.

## Jobs
- **at-least-once**: jobs may run twice or out of order; make them idempotent; bad messages go aside after
  a few tries instead of retrying forever.

## Running it
- **logs**: structured, with a request id, without secrets or personal data.
- **config**: secrets from the environment or a secret store; missing configuration fails at startup.

## Check before done
- Migration up (and down, if supported) on a local or test database.
- Tests for the denied path (wrong user, wrong tenant, no permission) as well as the allowed one.
- Size 3 (auth, money, personal data, schema): security and correctness personas review it.

## Memory
- Where services, schemas and queues live, how to run the database locally, and deploy-order rules are
  facts and rules: record them when you learn them.
