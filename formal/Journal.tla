----------------------------- MODULE Journal -----------------------------
EXTENDS Naturals, FiniteSets
CONSTANT Starters
None == "none"
Directories == Starters \cup {None}
Phases == {"idle", "staged", "starting", "publishing", "exclusive", "renamed",
           "rollback", "creating", "created", "opening", "published", "closed", "failed"}

VARIABLES phase, visible, writer, gate, child, inherited, inheritedGate
vars == <<phase, visible, writer, gate, child, inherited, inheritedGate>>

TypeOK ==
    /\ phase \in [Starters -> Phases]
    /\ visible \in Directories
    /\ writer \in [Starters -> Directories]
    /\ gate \in [Starters -> {None, "shared", "exclusive"}]
    /\ child \in {"absent", "forked", "exec"}
    /\ inherited \subseteq Starters
    /\ inheritedGate \subseteq {"shared", "exclusive"}

Init ==
    /\ phase = [s \in Starters |-> "idle"]
    /\ visible = None
    /\ writer = [s \in Starters |-> None]
    /\ gate = [s \in Starters |-> None]
    /\ child = "absent"
    /\ inherited = {}
    /\ inheritedGate = {}

Writers(d) == {s \in Starters : writer[s] = d}
Available(d) == Writers(d) = {} /\ d \notin inherited
Gates == ({gate[s] : s \in Starters} \ {None}) \cup inheritedGate

Fork ==
    /\ child = "absent"
    /\ child' = "forked"
    /\ inherited' = {writer[s] : s \in Starters} \ {None}
    /\ inheritedGate' = Gates
    /\ UNCHANGED <<phase, visible, writer, gate>>

Exec ==
    /\ child = "forked"
    /\ child' = "exec"
    /\ inherited' = {}
    /\ inheritedGate' = {}
    /\ UNCHANGED <<phase, visible, writer, gate>>

Step(s, next, dir, lock, mode) ==
    /\ phase' = [phase EXCEPT ![s] = next]
    /\ visible' = dir
    /\ writer' = [writer EXCEPT ![s] = lock]
    /\ gate' = [gate EXCEPT ![s] = mode]
    /\ UNCHANGED <<child, inherited, inheritedGate>>

Fail(s) == Step(s, "failed", visible, None, None)

Stage(s) ==
    /\ phase[s] = "idle"
    /\ IF visible = None THEN Step(s, "staged", visible, s, None) ELSE Fail(s)

Start(s) ==
    /\ phase[s] = "staged"
    /\ Step(s, "starting", visible, s, None)

Cancel(s) ==
    /\ phase[s] \in {"staged", "starting"}
    /\ Fail(s)

Publish(s) ==
    /\ phase[s] = "starting"
    /\ Step(s, "publishing", visible, None, None)

Exclusive(s) ==
    /\ phase[s] = "publishing"
    /\ Gates = {}
    /\ Step(s, "exclusive", visible, None, "exclusive")

Rename(s) ==
    /\ phase[s] = "exclusive"
    /\ IF visible = None THEN Step(s, "renamed", s, None, "exclusive") ELSE Fail(s)

TakeOwnership(s) ==
    /\ phase[s] = "renamed"
    /\ Available(s)
    /\ Step(s, "published", visible, s, None)

LockTimeout(s) ==
    /\ phase[s] = "renamed"
    /\ ~Available(s)
    /\ Step(s, "rollback", visible, None, "exclusive")

RenameBack(s) ==
    /\ phase[s] = "rollback"
    /\ Step(s, "failed", None, None, None)

Shared(s) ==
    /\ phase[s] = "idle"
    /\ "exclusive" \notin Gates
    /\ \E op \in {"creating", "opening"} : Step(s, op, visible, None, "shared")

Create(s) ==
    /\ phase[s] = "creating"
    /\ IF visible = None THEN Step(s, "created", s, None, "shared") ELSE Fail(s)

LockCreated(s) ==
    /\ phase[s] = "created"
    /\ Available(s)
    /\ Step(s, "published", visible, s, None)

Open(s) ==
    /\ phase[s] = "opening"
    /\ IF visible = None \/ phase[visible] = "created" \/ ~Available(visible)
       THEN Fail(s)
       ELSE Step(s, "published", visible, visible, None)

Close(s) ==
    /\ phase[s] = "published"
    /\ Step(s, "closed", visible, None, None)

Next ==
    \/ Fork \/ Exec
    \/ \E s \in Starters :
        \/ Stage(s) \/ Start(s) \/ Cancel(s) \/ Publish(s)
        \/ Exclusive(s) \/ Rename(s) \/ TakeOwnership(s) \/ LockTimeout(s) \/ RenameBack(s)
        \/ Shared(s) \/ Create(s) \/ LockCreated(s) \/ Open(s) \/ Close(s)
    \/ /\ child = "exec"
       /\ \A s \in Starters : phase[s] \in {"closed", "failed"}
       /\ UNCHANGED vars

Spec == Init /\ [][Next]_vars

UniqueOwner ==
    /\ \A d \in Starters : Cardinality(Writers(d)) <= 1
    /\ Cardinality({s \in Starters : phase[s] = "published"}) <= 1

NoUnownedVisible ==
    visible # None =>
        \/ gate[visible] = "exclusive"
        \/ phase[visible] = "created" /\ gate[visible] = "shared"
        \/ Writers(visible) # {}
        \/ phase[visible] = "closed"

AtomicOutcome ==
    \A s \in Starters :
        /\ phase[s] = "failed" => (visible # s /\ writer[s] = None /\ gate[s] = None)
        /\ phase[s] = "published" => (visible # None /\ writer[s] = visible /\ gate[s] = None)
        /\ phase[s] \in {"renamed", "rollback"} => (visible = s /\ gate[s] = "exclusive")
        /\ phase[s] \in {"staged", "starting", "publishing"} => visible # s
=============================================================================
