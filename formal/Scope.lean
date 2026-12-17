namespace GrantScope

inductive Action where
  | view | suggest | drive | fork | read | write | exec
  deriving DecidableEq

def Action.implied : Action → List Action
  | .drive => [.suggest, .view]
  | .suggest | .fork => [.view]
  | .write => [.read]
  | .view | .read | .exec => []

inductive Resource where
  | session (id : String)
  | prompt (session : String) (turn : Nat)
  | project (id : String)
  | futureSessions (afterMs : Int)
  | ssh (host : String)
  | surface (uri : String)
  | sandbox
  | folder (components : List String)

def Resource.actions : Resource → List Action
  | .session _ | .prompt .. | .project _ | .futureSessions _ => [.view, .suggest, .drive, .fork]
  | .ssh _ => [.read, .write, .exec]
  | .surface _ => [.view, .drive]
  | .sandbox => [.exec]
  | .folder _ => [.read, .write]

abbrev Actions := Action → Prop

def closure (r : Resource) (s : Actions) : Actions := fun a =>
  s a ∨ (a ∈ r.actions ∧ ∃ b, s b ∧ a ∈ b.implied)

/-- Scope::new inserts every explicit action before filtering implications. -/
theorem closure_extensive (r : Resource) (s : Actions) (a : Action) (ha : s a) :
    closure r s a := Or.inl ha

/-- Scope::new preserves inclusion when adding actions to a resource. -/
theorem closure_monotone (r : Resource) (s t : Actions) (h : ∀ a, s a → t a) :
    ∀ a, closure r s a → closure r t a := by
  rintro a (ha | ⟨allowed, b, hb, implied⟩)
  · exact Or.inl (h a ha)
  · exact Or.inr ⟨allowed, b, h b hb, implied⟩

/-- Action::implied includes every indirect implication. -/
theorem implied_transitive (a b c : Action) (hab : b ∈ a.implied) (hbc : c ∈ b.implied) :
    c ∈ a.implied := by
  cases a <;> simp [Action.implied] at hab
  all_goals first | subst b | rcases hab with rfl | rfl
  all_goals simp [Action.implied] at hbc ⊢
  exact Or.inr hbc

/-- Scope::new needs only one pass over Action::implied, even for filtered resources. -/
theorem closure_idempotent (r : Resource) (s : Actions) :
    closure r (closure r s) = closure r s := by
  funext a
  apply propext
  refine ⟨?_, closure_extensive r (closure r s) a⟩
  rintro (ha | ⟨allowed, b, hb, hba⟩)
  · exact ha
  · refine Or.inr ⟨allowed, ?_⟩
    rcases hb with direct | ⟨_, c, hc, hcb⟩
    · exact ⟨b, direct, hba⟩
    · exact ⟨c, hc, implied_transitive c b a hcb hba⟩

inductive Target where
  | session (id : String) (createdMs : Int) (project : Option String) (turn : Option Nat)
  | ssh (host : String)
  | surface (uri : String)
  | sandbox
  | folder (absoluteComponents : List String)

def Resource.covers : Resource → Target → Prop
  | .session id, .session sid _ _ _ => id = sid
  | .prompt id t, .session sid _ _ turn => id = sid ∧ turn = some t
  | .project id, .session _ _ pid _ => pid = some id
  | .futureSessions afterMs, .session _ createdMs _ _ => afterMs ≤ createdMs
  | .ssh host, .ssh h => host = h
  | .surface uri, .surface u => uri = u
  | .sandbox, .sandbox => True
  | .folder path, .folder target => path ≠ [] ∧ path <+: target
  | _, _ => False

structure Request where
  action : Action
  target : Target

structure Scope where
  resource : Resource
  actions : Actions

def Scope.new (s : Scope) : Scope := { s with actions := closure s.resource s.actions }

def matchesAny (scopes : List Scope) (q : Request) : Prop :=
  ∃ s ∈ scopes, s.resource.covers q.target ∧ s.actions q.action

structure Grant where
  rights : List Scope
  checks : List (List Scope)

def Grant.narrow (g : Grant) (scopes : Option (List Scope)) : Grant :=
  { g with checks := g.checks ++ scopes.toList }

def Grant.covers (g : Grant) (q : Request) : Prop :=
  matchesAny g.rights q ∧ ∀ block ∈ g.checks, matchesAny block q

/-- attenuate appends a narrowing_check without replacing any previous rights or checks. -/
theorem narrowing_sound (g : Grant) (scopes : Option (List Scope)) (q : Request) :
    (g.narrow scopes).covers q ↔ g.covers q ∧ ∀ block ∈ scopes, matchesAny block q := by
  simp [Grant.covers, Grant.narrow, List.mem_append, or_imp, forall_and, and_assoc]

/-- VerifiedGrant::authorize requires a matching root right from Scope::new, not just a narrowing. -/
theorem accepted_has_granted_action (roots : List Scope) (checks : List (List Scope)) (q : Request)
    (accepted : (Grant.mk (roots.map Scope.new) checks).covers q) :
    ∃ s ∈ roots, s.resource.covers q.target ∧ ∃ a, s.actions a ∧
      (q.action = a ∨ (q.action ∈ s.resource.actions ∧ q.action ∈ a.implied)) := by
  obtain ⟨stored, member, target, action⟩ := accepted.1
  obtain ⟨s, hs, rfl⟩ := List.mem_map.mp member
  refine ⟨s, hs, target, ?_⟩
  rcases action with direct | ⟨allowed, a, ha, implied⟩
  · exact ⟨q.action, direct, Or.inl rfl⟩
  · exact ⟨a, ha, Or.inr ⟨allowed, implied⟩⟩

end GrantScope
