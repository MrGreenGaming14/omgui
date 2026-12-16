----------------------------- MODULE Grants -----------------------------
EXTENDS Integers
CONSTANT MaxTime
VARIABLES now, issuer, undelivered, online, expiry, notice, refused, atRevoke

vars == <<now, issuer, undelivered, online, expiry, notice, refused, atRevoke>>
Fresh == IF now + 2 <= MaxTime THEN now + 2 ELSE MaxTime

TypeOK ==
    /\ now \in 0..MaxTime
    /\ issuer \in {"none", "issued", "revoked"}
    /\ expiry \in 0..MaxTime
    /\ atRevoke \in 0..MaxTime
    /\ undelivered \in BOOLEAN
    /\ online \in BOOLEAN
    /\ notice \in BOOLEAN
    /\ refused \in BOOLEAN

Init ==
    /\ now = 0
    /\ issuer = "none"
    /\ online \in BOOLEAN
    /\ expiry = 0
    /\ atRevoke = 0
    /\ undelivered = FALSE
    /\ notice = FALSE
    /\ refused = FALSE

Deliver ==
    /\ undelivered' = ~online'
    /\ expiry' = IF online' THEN Fresh ELSE expiry
    /\ refused' = FALSE

Issue ==
    /\ issuer = "none"
    /\ issuer' = "issued"
    /\ UNCHANGED <<now, online, notice, atRevoke>>
    /\ Deliver

Extend ==
    /\ issuer = "issued"
    /\ UNCHANGED <<now, issuer, online, notice, atRevoke>>
    /\ Deliver

GoOffline ==
    /\ online
    /\ online' = FALSE
    /\ notice' = FALSE
    /\ UNCHANGED <<now, issuer, undelivered, expiry, refused, atRevoke>>

DeliverWaiting ==
    IF issuer = "issued" /\ undelivered THEN Deliver
    ELSE UNCHANGED <<undelivered, expiry, refused>>

GoOnline ==
    /\ ~online
    /\ online' = TRUE
    /\ UNCHANGED <<now, issuer, notice, atRevoke>>
    /\ DeliverWaiting

Tick ==
    /\ now < MaxTime
    /\ now' = now + 1
    /\ UNCHANGED <<issuer, undelivered, online, expiry, notice, refused, atRevoke>>

RenewDue ==
    /\ online /\ ~refused /\ expiry > 0 /\ expiry - 1 <= now
    /\ IF issuer = "issued"
       THEN /\ expiry' = Fresh /\ refused' = FALSE
       ELSE /\ expiry' = expiry /\ refused' = TRUE
    /\ UNCHANGED <<now, issuer, online, undelivered, notice, atRevoke>>

Revoke ==
    /\ issuer = "issued"
    /\ issuer' = "revoked"
    /\ atRevoke' = expiry
    /\ undelivered' = FALSE
    /\ notice' = online
    /\ UNCHANGED <<now, online, expiry, refused>>

NoticeArrive ==
    /\ notice
    /\ notice' = FALSE
    /\ expiry' = 0
    /\ refused' = FALSE
    /\ UNCHANGED <<now, issuer, online, undelivered, atRevoke>>

Next == Issue \/ Extend \/ GoOffline \/ GoOnline \/ Tick \/ RenewDue \/ Revoke \/ NoticeArrive
Spec == Init /\ [][Next]_vars /\ WF_vars(Tick)
NoRenewAfterRevoke == issuer = "revoked" => expiry <= atRevoke
RevokedEventuallyUnusable == (issuer = "revoked") ~> (expiry = 0 \/ expiry <= now)
=============================================================================
