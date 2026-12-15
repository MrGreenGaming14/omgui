import Lean.Data.Json
import Std.Data.HashSet

open Lean

structure Graph where
  roots : List String
  edges : List (String × String)
  tests : List String
  deriving FromJson

inductive Reachable (g : Graph) : String → Prop where
  | root {x} : x ∈ g.roots → Reachable g x
  | step {x y} : Reachable g x → (x, y) ∈ g.edges → Reachable g y

def accepts (g : Graph) (marked selected : String → Bool) : Bool :=
  g.roots.all marked &&
  g.edges.all (fun (x, y) => !marked x || marked y) &&
  g.tests.all (fun t => !marked t || selected t)

theorem classification_complete {g : Graph} {marked selected : String → Bool}
    (ok : accepts g marked selected = true) {t : String}
    (reachable : Reachable g t) (test : t ∈ g.tests) : selected t = true := by
  simp only [accepts, Bool.and_eq_true, List.all_eq_true] at ok
  obtain ⟨⟨roots, edges⟩, tests⟩ := ok
  have closed : ∀ x, Reachable g x → marked x = true := by
    intro x path
    induction path with
    | root member => exact roots _ member
    | @step x y _ edge ih =>
      have next := edges (x, y) edge
      simpa [ih] using next
  have included := tests t test
  simpa [closed t reachable] using included

structure Certificate extends Graph where
  marked : List String
  selected : List String
  deriving FromJson

def main (args : List String) : IO Unit := do
  let [path] := args | throw <| IO.userError "Expected one classification certificate"
  let input ← IO.FS.readFile path
  let cert : Certificate ← IO.ofExcept (Json.parse input >>= fromJson?)
  let marked := (Std.HashSet.ofList cert.marked).contains
  let selected := (Std.HashSet.ofList cert.selected).contains
  unless accepts cert.toGraph marked selected do
    let roots := cert.roots.filter (!marked ·)
    let edges := cert.edges.filter (fun (x, y) => marked x && !marked y)
    let missing := cert.tests.filter (fun t => marked t && !selected t)
    throw <| IO.userError s!"Incomplete classification: roots={roots.take 5}, edges={edges.take 5}, missing tests={missing.take 10}"
  IO.println s!"Lean: {cert.roots.length} roots, {cert.edges.length} edges, {cert.tests.length} test obligations checked."
