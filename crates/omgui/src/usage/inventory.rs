use omgui_models::service::SubscriptionAccount;

use super::{Account, AccountSource, Provider, Usage, account_identity, display_text, email_in, mask_email};

pub(super) fn merge(usage: &mut Usage, mut accounts: Vec<SubscriptionAccount>) {
    for provider in &mut usage.providers {
        if provider.id.starts_with("native:") || !accounts.iter().any(|a| a.provider == provider.id) { continue; }
        for report in &mut provider.accounts {
            if matches!(report.source, AccountSource::Report) {
                report.source = AccountSource::UnlinkedReport;
            } else if report.source == AccountSource::SignedIn {
                report.source = AccountSource::UnlinkedSignIn;
            }
        }
        accounts.retain(|account| {
            if account.provider != provider.id { return true; }
            let with_id = account.credential_id.and_then(|id| provider.accounts.iter().position(|r| {
                r.reset_target.as_ref().is_some_and(|target| target.matches(&provider.id, id))
            }));
            let Some(index) = with_id else { return true };
            let report = &mut provider.accounts[index];
            report.source = match report.source {
                AccountSource::UnlinkedSignIn => AccountSource::SignedIn,
                AccountSource::UnlinkedReport => AccountSource::Report,
                linked => linked,
            };
            if report.email.is_none() {
                if let Some(email) = account.account.as_deref().and_then(email_in) {
                    report.label = mask_email(email);
                    report.email = Some(super::Email(email.to_owned()));
                }
            }
            false
        });
        // Never join a quota by display name. An exact, unique email can identify
        // a second description of a sign-in when neither record reports usage.
        for i in 0..provider.accounts.len() {
            let row = &provider.accounts[i];
            let Some(email) = row.email.as_ref().filter(|_| row.source == AccountSource::UnlinkedSignIn && row.reset_target.is_none()).map(|email| email.0.as_str()) else { continue };
            if provider.accounts.iter().filter(|r| r.email.as_ref().is_some_and(|e| e.0 == email)).count() != 1 { continue; }
            let mut matches = accounts.iter().enumerate().filter(|(_, a)| a.provider == provider.id && a.account.as_deref().map(str::trim) == Some(email));
            let Some((j, _)) = matches.next() else { continue };
            if matches.next().is_none() {
                accounts.remove(j);
                provider.accounts[i].source = AccountSource::SignedIn;
            }
        }
    }

    for SubscriptionAccount { provider, service, account, .. } in accounts {
        let provider = match display_text(&provider) {
            Some(clean) if clean == provider => provider,
            _ => "unknown".into(),
        };
        let index = usage.providers.iter().position(|p| p.id == provider).unwrap_or_else(|| {
            let name = if display_text(&service).is_some() { service } else { super::provider_name(&provider) };
            usage.providers.push(Provider { id: provider, name, accounts: Vec::new(), capacity: None });
            usage.providers.len() - 1
        });
        let rows = &mut usage.providers[index].accounts;
        let account = account.as_deref();
        let (label, email) = account_identity(account.and_then(email_in), account);
        rows.push(Account {
            label,
            email,
            source: AccountSource::SignedIn,
            limits: Vec::new(),
            reset_target: None,
            resets: (0, 0),
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::usage::parse;

    fn signed_in(provider: &str, service: &str, account: Option<&str>, credential_id: Option<i64>) -> SubscriptionAccount {
        SubscriptionAccount { provider: provider.into(), service: service.into(), account: account.map(str::to_owned), credential_id }
    }

    fn assert_no_quota(row: &Account) {
        assert!(matches!(row.source, AccountSource::SignedIn));
        assert!(row.limits.is_empty());
        assert!(row.reset_target.is_none());
    }

    #[test]
    fn preserves_report_and_reset_while_listing_other_sign_ins() {
        let mut usage = parse(r#"{"reports":[{"provider":"anthropic","metadata":{"credentialId":71,"orgName":"Shared"},
            "limits":[{"amount":{"usedFraction":0.75}}],"resetCredits":{"availableCount":1,"redeemableCount":1}}]}"#).unwrap();
        merge(&mut usage, vec![
            signed_in("anthropic", "Anthropic", Some("Shared"), Some(72)),
            signed_in("anthropic", "Anthropic", Some("Workspace <alice+planning@example.org>"), Some(71)),
            signed_in("anthropic", "Anthropic", Some("Shared"), Some(73)),
        ]);

        let [report, first, second] = usage.providers[0].accounts.as_slice() else { panic!("expected one report and two additional sign-ins") };
        assert!(matches!(report.source, AccountSource::Report));
        assert_eq!(report.label, "a•••@e•••.org");
        assert_eq!(report.limits[0].fraction, Some(0.75));
        assert_eq!(report.resets, (1, 1));
        assert!(report.reset_target.as_ref().unwrap().matches("anthropic", 71));
        for row in [first, second] {
            assert_eq!(row.label, "Shared");
            assert_no_quota(row);
        }
        assert!(!format!("{usage:?}").contains("alice+planning@example.org"));
    }

    #[test]
    fn joins_decimal_string_ids_but_not_the_same_id_in_another_provider() {
        let mut usage = parse(r#"{"reports":[{"provider":"openai-codex","metadata":{"credentialId":"71","email":"me@example.test"},
            "limits":[{"amount":{"usedFraction":0.5}}]}]}"#).unwrap();
        merge(&mut usage, vec![
            signed_in("anthropic", "Anthropic", Some("me@example.test"), Some(71)),
            signed_in("openai-codex", "OpenAI Codex", Some("me@example.test"), Some(71)),
        ]);

        let [codex, anthropic] = usage.providers.as_slice() else { panic!("expected separate provider groups") };
        let [report] = codex.accounts.as_slice() else { panic!("expected the Codex sign-in to join its quota report") };
        assert_eq!(report.label, "m•••@e•••.test");
        assert_eq!(report.limits[0].fraction, Some(0.5));
        assert_eq!(anthropic.name, "Anthropic");
        assert_no_quota(&anthropic.accounts[0]);
    }

    #[test]
    fn lists_native_subscription_separately_without_assuming_identity_or_quota() {
        let mut usage = parse(r#"{"reports":[{"provider":"openai-codex","metadata":{"email":"me@example.test"},
            "limits":[{"amount":{"usedFraction":0.5}}]}]}"#).unwrap();
        merge(&mut usage, vec![signed_in("native:codex", "Codex (native)", None, None)]);

        let [omp, native] = usage.providers.as_slice() else { panic!("expected separate OMP and native service groups") };
        assert_eq!(omp.name, "OpenAI Codex");
        assert_eq!(native.name, "Codex (native)");
        let [row] = native.accounts.as_slice() else { panic!("expected one native sign-in") };
        assert_eq!(row.label, "Email unavailable");
        assert_no_quota(row);
    }

    #[test]
    fn separates_an_unidentified_report_from_sign_ins_even_with_the_same_name() {
        let mut usage = parse(r#"{"reports":[{"provider":"anthropic","metadata":{"orgName":"Shared","accountId":"opaque-id"},
            "limits":[{"amount":{"usedFraction":0.25}}]}]}"#).unwrap();
        merge(&mut usage, vec![signed_in("anthropic", "Anthropic", Some("Shared"), Some(71))]);

        let [report, signed_in] = usage.providers[0].accounts.as_slice() else { panic!("expected a quota report and a single known sign-in") };
        assert!(matches!(report.source, AccountSource::UnlinkedReport));
        assert_eq!(report.label, "Shared");
        assert_eq!(report.limits[0].fraction, Some(0.25));
        assert_eq!(signed_in.label, "Shared");
        assert_no_quota(signed_in);
    }

    #[test]
    fn reconciles_only_unambiguous_no_quota_sign_ins() {
        let mut usage = parse(r#"{"accountsWithoutUsage":[
          {"provider":"p","email":"work@example.test"},
          {"provider":"p","email":"shared@example.test"},
          {"provider":"p","email":"shared@example.test"}
        ]}"#).unwrap();
        merge(&mut usage, vec![
            signed_in("p", "P", Some("work@example.test"), Some(1)),
            signed_in("p", "P", Some("shared@example.test"), Some(2)),
            signed_in("p", "P", Some("shared@example.test"), Some(3)),
        ]);
        let rows = &usage.providers[0].accounts;
        assert_eq!(rows.iter().filter(|r| r.source == AccountSource::SignedIn).count(), 3);
        assert_eq!(rows.iter().filter(|r| r.source == AccountSource::UnlinkedSignIn).count(), 2);
        assert!(rows.iter().all(|r| r.limits.is_empty() && r.reset_target.is_none()));
    }

    #[test]
    fn masked_collisions_stay_separate_without_depending_on_inventory_order() {
        for sign_ins in [["anna@example.test", "alex@example.test"], ["alex@example.test", "anna@example.test"]] {
            let mut usage = parse(r#"{"accountsWithoutUsage":[
                {"provider":"p","email":"anna@example.test"},
                {"provider":"p","email":"alex@example.test"}
            ]}"#).unwrap();
            merge(&mut usage, sign_ins.into_iter().map(|email| signed_in("p", "P", Some(email), None)).collect());
            let [first, second] = usage.providers[0].accounts.as_slice() else { panic!("expected exactly the two distinct sign-ins") };
            for row in [first, second] {
                assert_eq!(row.label, "a•••@e•••.test");
                assert_no_quota(row);
            }
        }
    }
}
