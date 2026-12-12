use crate::service::SubscriptionAccount;

use super::{Account, AccountSource, Provider, Usage, account_identity, display_text, email_in, mask_email};

pub fn merge(usage: &mut Usage, mut accounts: Vec<SubscriptionAccount>) {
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
            reset_reported_at: None,
            resets: (0, 0),
        });
    }
}

#[cfg(test)]
mod tests;
