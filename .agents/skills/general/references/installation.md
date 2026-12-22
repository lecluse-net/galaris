# Installation and upgrades

- Native Rust DbAdmin owns the `public` schema, migration actions, reference datasets and
  privileges. Preserve historical data and test upgrades using synthetic historical data and previous Rust releases.
  In development, `make sync-db` calls the Rust server. On a running site, `make update`
  verifies compatibility and switches traffic online or refuses the change. Only an
  already stopped installation runs native convergence. New installations include
  the gateway from the first start. There is no deployment mode selector.
- `make uninstall FORCE` deletes volumes and is never a routine diagnostic step.

- Critical installation and update operations must retain failure evidence independently of
  the application and external telemetry: stage, command identity, exit status, original cause,
  and code locations. Redact secrets before persistence; never discard stderr as a substitute
  for redaction. Preserve primary failures when rollback or cleanup also fails, report diagnostic
  storage failures explicitly, and test these guarantees with injected failures. Qualify external
  CLI contracts against the real executable as well as their test doubles.
