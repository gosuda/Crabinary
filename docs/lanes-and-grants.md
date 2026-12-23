# Lanes and grants

Each unit has two lanes in each request: a front lane and a
generation lane. The rules below are D5, D6, D8 and D20 in the plan.
This page links to those rules. It does not replace them.

## Front lane

`ReferenceFront` means that the pinned rustc front end decides
acceptance and diagnostics for the unit. `OwnFront` means that the
five own stages decide. At delivery stage S1 every unit is
`ReferenceFront`. Own front units arrive in a later delivery stage,
only when every capability the unit uses has a grant in all five
own stages, in `generate`, and for `assemble.link-command`, and
only when every dependent unit is also `OwnFront` (D5, D6).

## Generation lane

`ProductCode` means that the product generator produced the code
for the unit. `ReferenceCode` means that the pinned compiler
produced the code for that unit only. A unit that needs a capability
without a grant runs as `ReferenceCode`. The receipt names the
capability. The build continues (D3, D8).

One process has one backend, chosen before analysis. A capability
miss therefore discards the product attempt, including its outputs
and buffered diagnostics, and restarts the unit in a new process as
`ReferenceFront` with `ReferenceCode`. Exactly one diagnostic
stream reaches you (D8, D21).

## Grants

A grant is a record that one owner passed its gate for one
capability at the pinned toolchain. Grants ship inside the
executable. A grant comes only from a gate run. A product run earns
no grant. A counterexample revokes the grant at once, and a revoked
grant is not served (D6, D20).

`crab doctor` prints one line per shipped grant row. The line reads
`granted`, `revoked` or `unbound`. Read
[A unit used `ReferenceCode`](howto-reference-code.md) to find the
capability name in a receipt.

## Standard library code

Units link against the prebuilt standard library of the pin. The
receipt names those libraries as the code source of that library
code (D3, D9).

## Measured figures

This page states no performance figure. Any future figure for this
topic must cite `crates/gate/measurements/s1.toml` and name its
command, its machine and its date there.
