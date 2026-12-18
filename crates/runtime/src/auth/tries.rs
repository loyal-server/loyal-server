//! How often somebody can try passwords and ask for links.

use std::net::IpAddr;
use std::time::Duration;

use crate::rate::{Counted, Rates, network};

const MINUTE: Duration = Duration::from_secs(60);
const HOUR: Duration = Duration::from_secs(60 * 60);

/// What is counted. Accounts count by their address, whether or not there is one.
#[derive(Hash)]
enum Key<'a> {
    Both(u64, &'a str),
    Client(u64),
    Account(&'a str),
    LinksOfClient(u64),
    LinksOfAccount(&'a str),
    Providers(u64),
    Passkeys(u64),
}

#[derive(Debug, PartialEq)]
pub enum TooMany {
    /// From this client.
    Client(Duration),
    /// For this account, from all clients.
    Account,
}

pub struct Tries(Rates);

impl Tries {
    pub fn new() -> Self {
        Self(Rates::new())
    }

    /// Counts before the password is checked, or many at once would get through.
    /// Whoever has the right one calls `give_back`.
    pub fn password(&self, client: Option<IpAddr>, email: &str) -> Result<Vec<Counted>, TooMany> {
        let mut all = Vec::new();
        if let Some(client) = client.map(network) {
            all.push((Key::Both(client, email), 5, 15 * MINUTE));
            // For those who try one password with many accounts.
            all.push((Key::Client(client), 100, HOUR));
        }
        all.push((Key::Account(email), 100, HOUR));
        let mut counted = Vec::new();
        for (key, most, time) in all {
            let is_account = matches!(key, Key::Account(_));
            match self.0.count(key, most, time) {
                Ok(one) => counted.push(one),
                Err(wait) => {
                    self.give_back(counted);
                    return Err(match is_account {
                        true => TooMany::Account,
                        false => TooMany::Client(wait),
                    });
                }
            }
        }
        Ok(counted)
    }

    pub fn give_back(&self, counted: Vec<Counted>) {
        for one in counted {
            self.0.give_back(one);
        }
    }

    /// Or says how long to wait.
    pub fn link(&self, client: Option<IpAddr>, email: &str) -> Result<(), Duration> {
        if let Some(client) = client.map(network) {
            self.0.count(Key::LinksOfClient(client), 10, HOUR)?;
        }
        self.0.count(Key::LinksOfAccount(email), 3, HOUR).map(drop)
    }

    /// Of everything for passkeys. Or says how long to wait.
    pub fn passkey(&self, client: Option<IpAddr>) -> Result<(), Duration> {
        match client.map(network) {
            Some(client) => self
                .0
                .count(Key::Passkeys(client), 60, 10 * MINUTE)
                .map(drop),
            None => Ok(()),
        }
    }

    /// Of those who come back from other providers, each of which costs requests to
    /// them. Or says how long to wait.
    pub fn provider(&self, client: Option<IpAddr>) -> Result<(), Duration> {
        match client.map(network) {
            Some(client) => self
                .0
                .count(Key::Providers(client), 30, 10 * MINUTE)
                .map(drop),
            None => Ok(()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ip(number: u32) -> Option<IpAddr> {
        Some(IpAddr::from(number.to_be_bytes()))
    }

    #[test]
    fn guessing_is_slow_and_owners_are_not() {
        let tries = Tries::new();
        let wrong = |client, email: &str| tries.password(client, email).map(drop);
        // The right password does not count.
        for _ in 0..200 {
            let counted = tries.password(ip(1), "a").unwrap();
            tries.give_back(counted);
        }
        for _ in 0..5 {
            assert_eq!(wrong(ip(1), "a"), Ok(()));
        }
        let refused = wrong(ip(1), "a").unwrap_err();
        assert!(matches!(refused, TooMany::Client(wait) if wait <= 3 * MINUTE));
        assert_eq!(wrong(ip(2), "a"), Ok(()), "others are not affected");
        assert_eq!(wrong(ip(1), "b"), Ok(()));
        // One client with many accounts.
        let names = (0..200).map(|number| number.to_string());
        let passed = names.filter(|name| wrong(ip(3), name).is_ok()).count();
        assert_eq!(passed, 100);
        // Many clients with one account.
        let passed = (10..210).filter(|client| wrong(ip(*client), "c").is_ok());
        assert_eq!(passed.count(), 100);
        assert_eq!(wrong(ip(300), "c"), Err(TooMany::Account));
        assert_eq!(wrong(None, "c"), Err(TooMany::Account));
    }

    #[test]
    fn nobody_gets_flooded_with_letters() {
        let tries = Tries::new();
        let passed = (1..20).filter(|client| tries.link(ip(*client), "a").is_ok());
        assert_eq!(passed.count(), 3);
        let names = (0..20).map(|number| format!("b{number}"));
        let passed = names.filter(|name| tries.link(ip(50), name).is_ok());
        assert_eq!(passed.count(), 10);
    }
}
