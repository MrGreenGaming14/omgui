structure Link where
  expires : Int

structure Chain where
  first : Link
  rest : List Link

def Chain.links (c : Chain) := c.first :: c.rest

def expiry (c : Chain) : Int :=
  c.rest.foldr (fun l acc => min l.expires acc) c.first.expires

def attenuate (c : Chain) (now ttl : Int) : Chain :=
  { c with rest := c.rest ++ [{expires := min (now + ttl) (expiry c)}] }

/-- Chain::expires_ms bounds liveness by every link in the chain. -/
theorem live_iff_all (c : Chain) (now : Int) :
    now < expiry c ↔ ∀ l ∈ c.links, now < l.expires := by
  rcases c with ⟨first, rest⟩
  induction rest with
  | nil => simp [expiry, Chain.links]
  | cons l rest ih =>
    simp only [expiry, Chain.links, List.foldr_cons, Int.lt_min, List.forall_mem_cons] at *
    rw [ih, and_left_comm]

/-- attenuate caps the new link and hence the entire chain at the parent's expiry. -/
theorem attenuate_le_parent (c : Chain) (now ttl : Int) :
    expiry (attenuate c now ttl) ≤ expiry c := by
  apply Int.le_of_not_gt
  intro h
  have live := (live_iff_all _ _).mp h
  have child := live ⟨min (now + ttl) (expiry c)⟩ (by simp [Chain.links, attenuate])
  exact (Int.lt_irrefl _) (Int.lt_min.mp child).2

def ancestors : List String → List (List String)
  | [] => []
  | x :: xs => [x] :: (ancestors xs).map (x :: ·)

/-- folder_ancestors enumerates precisely the nonempty component prefixes. -/
theorem ancestors_are_prefixes (p q : List String) :
    p ∈ ancestors q ↔ p ≠ [] ∧ p <+: q := by
  induction q generalizing p with
  | nil => simp [ancestors]
  | cons x xs ih =>
    cases p with
    | nil => simp [ancestors]
    | cons y ys =>
      cases ys <;> simp [ancestors, ih, eq_comm]
      exact and_comm
