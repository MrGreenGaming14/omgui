use super::*;

#[test]
fn groups_accounts_by_provider_and_reads_limits() {
    let usage = parse(r#"{"generatedAt": 1000, "reports": [
            {"provider": "anthropic", "metadata": {"orgName": "Personal", "credentialId": "c1"}, "resetCredits": {"availableCount": 3, "redeemableCount": 1},
             "limits": [{"label": "5 Hour", "window": {"id": "5h"}, "amount": {"usedFraction": 0.03}}, {"label": "7 Day", "window": {"id": "7d"}, "amount": {"used": 51, "limit": 100}}]},
            {"provider": "anthropic", "metadata": {"orgName": "Personal", "credentialId": 2}, "limits": [{"label": "7 Day", "window": {"id": "7d"}, "amount": {}}]},
            {"provider": "openai-codex", "metadata": {"accountId": "private-account-id"}, "limits": []},
            {"provider": "anthropic", "metadata": {"orgName": "Personal", "email": "work@example.com"}, "limits": []}],
          "accountsWithoutUsage": [{"provider": "anthropic", "orgName": "Personal", "credentialId": 4}, {"provider": "gemini", "accountId": "unreported-private-id"}],
          "capacity": {"anthropic": [{"window": "7d", "accounts": 2, "usedAccounts": 0.7}, {"window": "5h", "accounts": 2}]}}"#).expect("parse");
    let anthropic = &usage.providers[0];
    let accounts: Vec<_> = anthropic.accounts.iter().map(|a| (a.label.as_str(), a.reset_target.as_ref().map(ResetTarget::as_str), a.resets, a.limits.last().and_then(|l| l.fraction))).collect();
    assert_eq!(accounts, [("Personal", Some("anthropic/c1"), (3, 1), Some(0.51)), ("Personal", Some("anthropic/2"), (0, 0), None), ("w•••@e•••.com", None, (0, 0), None), ("Personal", Some("anthropic/4"), (0, 0), None)]);
    assert_eq!(usage.providers[1].accounts[0].label, "Email unavailable");
    assert_eq!((usage.providers[2].name.as_str(), usage.providers[2].accounts[0].label.as_str()), ("Gemini", "Email unavailable"));
    assert_eq!((usage.providers[1].name.as_str(), anthropic.capacity.as_deref()), ("OpenAI Codex", Some("7d 35% used")));
    for (ms, want) in [(35 * 60_000, "35m"), (275 * 60_000, "4h 35m"), (60 * 60 * 60_000, "2d 12h")] { assert_eq!(until(ms), want) }
}

#[test]
fn masks_short_unicode_and_tagged_mailboxes_without_using_sensitive_fallbacks() {
    let usage = parse(r#"{"accountsWithoutUsage":[
            {"provider":"p","email":"x+y@z.io","orgName":"Personal"},
            {"provider":"p","email":"e\u0301@例"},
            {"provider":"p","email":"e\u0301lodie+notes@例子.example.fr"},
            {"provider":"p","orgName":"Billing for alice@example.org","displayName":"Study Group"},
            {"provider":"p","orgName":"Secret Workspace","accountId":"Secret Workspace"},
            {"provider":"p","displayName":"account-02f8ddd7-3700-4aa0"},
            {"provider":"p","orgName":"Account 5"},
            {"provider":"p","orgName":"sk-live-short"},
            {"provider":"p","displayName":"Contact alice@example.org • backup bob@example.org"}
        ]}"#).unwrap();
    let labels: Vec<_> = usage.providers[0].accounts.iter().map(|a| a.label.as_str()).collect();
    assert_eq!(labels, [
        "•••@•••.io", "•••@•••", "e\u{301}•••@例•••.fr", "Study Group",
        "Email unavailable", "Email unavailable", "Email unavailable", "Email unavailable", "Email unavailable",
    ]);
    let debug = format!("{usage:?}");
    for secret in ["x+y@z.io", "notes", "alice@example.org", "bob@example.org", "Secret Workspace", "account-02f8ddd7-3700-4aa0", "sk-live-short"] {
        assert!(!debug.contains(secret));
    }
}

#[test]
fn unknown_fractions_remain_absent_and_true_zero_is_reported() {
    let usage = parse(r#"{"reports": [
            {"provider": "missing", "limits": [{"window": {"id": "5h"}, "amount": {}}]},
            {"provider": "invalid", "limits": [
                {"window": {"id": "5h"}, "amount": {"usedFraction": -0.1}},
                {"window": {"id": "5h"}, "amount": {"usedFraction": "NaN"}},
                {"window": {"id": "5h"}, "amount": {"usedFraction": 1e100}},
                {"window": {"id": "5h"}, "amount": {"usedFraction": null}}]},
            {"provider": "zero", "limits": [{"window": {"id": "5h"}, "amount": {"usedFraction": 0}}]}
        ]}"#).expect("parse");
    assert_eq!(usage.providers[0].accounts[0].limits[0].fraction, None);
    assert!(usage.providers[1].accounts[0].limits.iter().all(|limit| limit.fraction.is_none()));
    assert_eq!(usage.providers[2].accounts[0].limits[0].fraction, Some(0.0));
}
