# A unit used `ReferenceCode`: find the capability and the next action

## What the receipt means

Each unit receipt names a generation lane. `ProductCode` means that
the product generator produced the code for that unit.
`ReferenceCode` means that the pinned compiler produced the code for
that unit only, through the pinned LLVM backend (D3, D8).

A fallback is per unit. Other units in the same request can still
use `ProductCode`. A `ReferenceCode` receipt names the applicable
capability. See [Lanes and grants](lanes-and-grants.md) for the lane
rules.

## Find the capability name

1. `crab explain` is `NotDelivered` at this delivery stage. Open
   `<target directory>/crabinary/receipts/<unit key>.json` for the unit
   (the command receipt `<request digest>.json` in the same directory
   lists each unit key).
2. Read its generation lane and the capability name for the fallback.
3. The name has the form `<owner>.<name>`, for example
   `generate.unwind` or `generate.inline-asm`.

## Next action

Most `ReferenceCode` results need no action from you. The build
succeeded through the pinned compiler for that unit.

If you maintain Crabinary, treat the capability name as the work
item: the construct that needs that capability has no live grant.
Check the shipped grant rows with `crab doctor`. A grant line that
reads `revoked` or `unbound` means that the capability has no grant
to use. Do not edit the grant table by hand. Grants come only from
a gate run (D20).

If the result is wrong, keep the capability name, the unit key and
the receipt with your report. The receipt is the evidence for the
lane that ran.

## Measured figures

This page states no performance figure. Any future figure for this
topic must cite `crates/gate/measurements/s1.toml` and name its
command, its machine and its date there.
