import Lean.Data.Json
import Std.Data.HashSet

open Lean

structure Item where
  path : String
  claim : String
  deriving FromJson

structure Excuse where
  path : String
  reason : String
  deriving FromJson

structure Obligation where
  id : String
  node : String
  selected : Bool
  key : String
  ran : Bool
  receipt : String
  deriving FromJson

structure Certificate where
  full : Bool
  changed : List String
  edges : List (String × String)
  marked : List String
  inventory : List Item
  excuses : List Excuse
  obligations : List Obligation
  deriving FromJson

inductive Reachable (c : Certificate) : String → Prop where
  | changed {x} : x ∈ c.changed → Reachable c x
  | step {x y} : Reachable c x → (x, y) ∈ c.edges → Reachable c y

def accounted (c : Certificate) (i : Item) : Bool :=
  (!i.claim.isEmpty && c.obligations.any (fun o => o.id == i.claim)) ||
  c.excuses.any (fun e => e.path == i.path && e.reason.trim != "")

def covered (c : Certificate) (marked : String → Bool) (o : Obligation) : Bool :=
  !(c.full || marked o.node) || o.selected

def evidenced (o : Obligation) : Bool :=
  !o.selected || o.ran || (o.receipt == o.key && o.key != "")

def planned (c : Certificate) (marked : String → Bool) : Bool :=
  c.inventory.all (accounted c) &&
  c.changed.all marked &&
  c.edges.all (fun (x, y) => !marked x || marked y) &&
  c.obligations.all (covered c marked)

def accepts (c : Certificate) (marked : String → Bool) : Bool :=
  planned c marked && c.obligations.all evidenced

/--
Every inventory item has a claim or a nonblank reason for exclusion. All reachable
CI-runnable obligations (all on full runs) are selected, and every selection has a
passing execution or a receipt matching a nonempty input key. Conditional platform
policies are expressed by the supplied edges. Discovery, reasons and execution
reports are inputs to the proof, not facts established by it.
-/
theorem coverage_sound {c : Certificate} {marked : String → Bool}
    (ok : accepts c marked = true) :
    (∀ i ∈ c.inventory, (∃ o ∈ c.obligations, o.id = i.claim) ∨
      (∃ e ∈ c.excuses, e.path = i.path ∧ e.reason.trim ≠ "")) ∧
    (∀ o ∈ c.obligations, c.full = true ∨ Reachable c o.node → o.selected = true) ∧
    (∀ o ∈ c.obligations, o.selected = true → o.ran = true ∨ (o.receipt = o.key ∧ o.key ≠ "")) := by
  simp only [accepts, planned, Bool.and_eq_true, List.all_eq_true] at ok
  obtain ⟨⟨⟨⟨items, roots⟩, edges⟩, selection⟩, evidence⟩ := ok
  have closed : ∀ x, Reachable c x → marked x = true := by
    intro x path
    induction path with
    | changed h => exact roots _ h
    | @step x y _ edge ih => simpa [ih] using edges (x, y) edge
  refine ⟨?_, ?_, ?_⟩
  · intro i hi
    have h := items i hi
    simp [accounted] at h
    exact h.imp And.right id
  · intro o ho h
    rcases h with full | path
    · simpa [covered, full] using selection o ho
    · simpa [covered, closed _ path] using selection o ho
  · intro o ho selected
    simpa [evidenced, selected] using evidence o ho

def load (path : String) : IO Certificate := do
  IO.ofExcept (Json.parse (← IO.FS.readFile path) >>= fromJson?)

def main (args : List String) : IO Unit := do
  let preview := args.head? == some "--plan"
  let path :: mutants := if preview then args.drop 1 else args
    | throw <| IO.userError "Expected a coverage certificate"
  let c ← load path
  let marked := (Std.HashSet.ofList c.marked).contains
  unless (if preview then planned else accepts) c marked do
    for i in c.inventory do
      unless accounted c i do IO.eprintln s!"Unclaimed test: {i.path}"
    for x in c.changed do
      unless marked x do IO.eprintln s!"Unmarked change: {x}"
    for (x, y) in c.edges do
      if marked x && !marked y then IO.eprintln s!"Unmarked edge: {x} -> {y}"
    for o in c.obligations do
      unless covered c marked o do IO.eprintln s!"Not selected: {o.id}"
      if !preview && !evidenced o then IO.eprintln s!"Not executed: {o.id}"
    throw <| IO.userError "CI coverage certificate rejected"
  IO.println s!"Lean: {c.inventory.length} inventory items, {c.excuses.length} exclusions, {c.edges.length} edges, {c.obligations.length} obligations, {c.obligations.countP (·.selected)} selected."
  for file in mutants do
    let mutant ← load file
    if accepts mutant (Std.HashSet.ofList mutant.marked).contains then
      throw <| IO.userError s!"Accepted invalid certificate: {file}"
    IO.println s!"Rejected mutant: {file}"
