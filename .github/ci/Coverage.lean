import Lean.Data.Json
import Std.Tactic.BVDecide

open Lean

structure Demand where
  linux : Bool
  full : Bool
  units : Bool
  typecheck : Bool
  bundle : Bool
  quota : Bool
  native : Bool
  allNative : Bool
  runtime : Bool

structure Checks where
  units : Bool
  typecheck : Bool
  bundle : Bool
  smoke : Bool
  native : Bool
  addon : Bool
  runner : Bool

def Covers (d : Demand) (c : Checks) : Prop :=
  (d.full → c.units ∧ c.typecheck ∧ c.bundle ∧ c.native) ∧
  (d.units → c.units) ∧
  (d.linux → d.typecheck → c.typecheck) ∧
  (d.linux → d.bundle → c.bundle) ∧
  (d.native ∨ d.allNative → c.native) ∧
  (d.linux → d.quota ∨ d.allNative ∨ d.full → c.smoke) ∧
  (d.runtime → c.smoke) ∧
  (c.smoke → c.bundle ∧ c.addon) ∧
  (c.native → c.addon) ∧
  (c.units ∨ c.typecheck ∨ c.bundle ∨ c.addon → c.runner)

def Included (a b : Checks) : Prop :=
  (a.units → b.units) ∧ (a.typecheck → b.typecheck) ∧ (a.bundle → b.bundle) ∧
  (a.smoke → b.smoke) ∧ (a.native → b.native) ∧ (a.addon → b.addon) ∧ (a.runner → b.runner)

def schedule (d : Demand) : Checks :=
  let units := d.full || d.units
  let typecheck := d.full || (d.linux && d.typecheck)
  let smoke := d.runtime || (d.linux && (d.full || d.quota || d.allNative))
  let bundle := d.full || smoke || (d.linux && d.bundle)
  let native := d.full || d.native || d.allNative
  let addon := native || smoke
  ⟨units, typecheck, bundle, smoke, native, addon, units || typecheck || bundle || addon⟩

/--
For every platform and combination of demand flags, the schedule satisfies
`Covers`: it includes both requested checks and their prerequisites. For example,
an Electron run needs the bundle and native addon, which in turn require a runner.
`bv_decide` proves the Boolean implications for all inputs, not a sample of PRs.

`Covers` is the policy, not a description of the current implementation. Change it
only when the requirements change. For a new kind of check, model its demand,
prerequisites and output here and extend `Included` as well as `schedule`.
-/
theorem coverage (d : Demand) : Covers d (schedule d) := by
  simp only [Covers, schedule]
  bv_decide

/--
Every valid plan for the same demand contains every flag enabled by `schedule`.
Together with `coverage` this makes the schedule the least plan under flag
inclusion. It says nothing about individual test duration, caching, sharding or
whether the dependency graph requested unnecessary work.

For a refactor, keep the policy fixed and compare `ci_electron.py` with the rows
emitted below. The parity check enumerates five demand flags, the base, one
runtime flag per platform and three native selections per platform for Linux,
Windows and macOS: 2^9 × 3^3 cases. Extend both the enumeration and the Python
completeness check when adding a dimension.
-/
theorem minimal (d : Demand) (c : Checks) (h : Covers d c) : Included (schedule d) c := by
  simp only [Covers, Included, schedule] at *
  bv_decide

structure Row where
  os : String
  platform : String
  native : String
  units : Bool
  typecheck : Bool
  bundle : Bool
  smoke : Bool
  addon : Bool
  check_addon : Bool
  base : String
  deriving ToJson

def row (d : Demand) (os platform tests base : String) (checked : Bool) : List Row :=
  let c := schedule d
  if !c.runner then [] else [{
    os := os
    platform := platform
    native := if d.full then "full" else if c.native then tests else "none"
    units := c.units, typecheck := c.typecheck, bundle := c.bundle, smoke := c.smoke
    addon := c.addon, check_addon := c.addon && !checked
    base := if c.units && !d.full then base else ""
  }]

def main : IO Unit := do
  let bits := [false, true]
  let selections := ["none", "selected.test.mjs", "full"]
  for full in bits do
    for units in bits do
      for typecheck in bits do
        for bundle in bits do
          for quota in bits do
            for base in ["", "ancestor"] do
              for linux in selections do
                for windows in selections do
                  for macos in selections do
                    for linuxRuntime in bits do
                      for windowsRuntime in bits do
                        for macosRuntime in bits do
                          let demand (os : Bool) (tests : String) (runtime : Bool) : Demand :=
                            ⟨os, full, units, typecheck, bundle, quota, tests != "none", tests == "full", runtime⟩
                          let first := row (demand true linux linuxRuntime) "ubuntu-24.04" "linux" linux base false
                          let second := row (demand false windows windowsRuntime) "windows-latest" "windows" windows base
                            (first.any (·.addon))
                          let third := row (demand false macos macosRuntime) "macos-latest" "macos" macos base
                            ((first ++ second).any (·.addon))
                          let inputs := Json.arr #[toJson full, toJson units, toJson typecheck, toJson bundle,
                            toJson quota, toJson base, toJson linux, toJson windows, toJson macos,
                            toJson linuxRuntime, toJson windowsRuntime, toJson macosRuntime]
                          IO.println (Json.arr #[inputs, toJson (first ++ second ++ third)]).compress
