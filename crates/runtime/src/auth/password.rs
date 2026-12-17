//! Stores and checks passwords, and refuses those that are easy to guess.

use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;

use argon2::password_hash::phc::PasswordHash;
use argon2::{Argon2, PasswordHasher, PasswordVerifier};
use tokio::sync::Semaphore;
use tokio::time::timeout;

/// In characters.
pub const SHORTEST: usize = 12;
const LONGEST: usize = 1000;
/// Characters that are left without everything that guessing starts with.
const ENOUGH: usize = 8;
/// What a common word is worth.
const WORD: usize = 2;
const WAIT: Duration = Duration::from_secs(5);

/// Compared with when there is no account, so that the answer takes as long. No
/// password is known to fit.
const NOBODY: &str =
    "$argon2id$v=19$m=19456,t=2,p=1$c2NyaXB0LXNlcnZlcg$0fTqmsWSkZlLzYn5oEwhF8ysZ1mBYbIcXDl6dUlmvH4";

/// Checking one takes long on purpose, so they must not use all processors.
pub struct Passwords(Arc<Semaphore>);

/// Too many others wait.
#[derive(Debug)]
pub struct Busy;

impl Passwords {
    pub fn new() -> Self {
        let processors = std::thread::available_parallelism().map_or(1, usize::from);
        Self(Arc::new(Semaphore::new((processors / 2).max(1))))
    }

    async fn run<T: Send + 'static>(
        &self,
        work: impl FnOnce() -> T + Send + 'static,
    ) -> Result<T, Busy> {
        let permit = timeout(WAIT, self.0.clone().acquire_owned()).await;
        let permit = permit.map_err(|_| Busy)?.expect("is never closed");
        let done = tokio::task::spawn_blocking(move || {
            let _permit = permit;
            work()
        });
        done.await.map_err(|_| Busy)
    }

    /// What to store.
    pub async fn hash(&self, password: String) -> Result<String, Busy> {
        self.run(move || {
            let hash = Argon2::default().hash_password(password.as_bytes());
            hash.expect("the system has random numbers").to_string()
        })
        .await
    }

    /// Without a `hash`, this says no after the same time.
    pub async fn matches(&self, password: String, hash: Option<String>) -> Result<bool, Busy> {
        self.run(move || {
            let parsed = PasswordHash::new(hash.as_deref().unwrap_or(NOBODY));
            let fits = parsed.is_ok_and(|parsed| {
                let argon2 = Argon2::default();
                let checked = argon2.verify_password(password.as_bytes(), &parsed);
                checked.is_ok()
            });
            fits && hash.is_some()
        })
        .await
    }
}

/// What passwords are often made of, and rows of keys that are not next to each
/// other in the alphabet.
const COMMON: &str = "password passwort passord contrasena motdepasse passw parola senha
    secret login welcome bienvenue willkommen letmein access admin administrator root
    user username guest test tester testing temp changeme default master superuser system server
    computer internet windows apple google facebook samsung android iphone linux
    liebe amour amor hallo bonjour hola
    qwerty qwertz azerty asdfgh asdf zxcvbn zxcv qazwsx qweasd 1qaz 2wsx 3edc 4rfv 5tgb 6yhn 7ujm
    q1w2e3 r4t5y6 1q2w3e 4r5t6y 7u8i9o q1w2 1q2w
    iloveyou ihateyou loveyou love lover baby angel princess prince queen king god jesus christ
    heaven blessed sunshine flower butterfly rainbow summer winter spring autumn fall sunday monday
    tuesday wednesday thursday friday saturday january february march april june july august
    september october november december dragon monkey tiger lion eagle wolf bear horse
    shadow ninja samurai warrior killer hunter ranger pirate phantom ghost batman superman
    spiderman pokemon pikachu naruto starwars matrix hello freedom whatever nothing trustno
    football baseball basketball soccer hockey tennis golf liverpool chelsea arsenal barcelona
    juventus madrid yankees cowboys steelers lakers
    michael jordan jennifer jessica ashley daniel matthew joshua andrew thomas robert george
    charlie michelle nicole amanda david maria anna william james john alexander hannah
    ferrari porsche mercedes harley yamaha corvette mustang
    chocolate cookie banana cheese coffee orange pepper ginger
    money dollar family friend forever mother father sister brother
    purple yellow silver golden diamond secure security private company office abc123";

const KEYS: [&str; 4] = ["qwertzuiop", "qwertyuiop", "asdfghjkl", "zxcvbnm"];

/// Also with the replacements that everyone knows, such as `p@ssw0rd`.
fn is_same(given: char, letter: char) -> bool {
    given == letter
        || matches!(
            (given, letter),
            ('0', 'o')
                | ('1' | '!', 'i' | 'l')
                | ('3', 'e')
                | ('4' | '@', 'a')
                | ('5' | '$', 's')
                | ('7', 't')
                | ('8', 'b')
        )
}

/// Of the same key, in the alphabet, or on a keyboard.
fn are_next(a: char, b: char) -> bool {
    let on_keys = |row: &&str| {
        let place = |c| row.chars().position(|key| key == c);
        matches!((place(a), place(b)), (Some(a), Some(b)) if a.abs_diff(b) == 1)
    };
    // After 9 comes 0.
    (a as u32).abs_diff(b as u32) <= 1
        || matches!((a, b), ('9', '0') | ('0', '9'))
        || KEYS.iter().any(on_keys)
}

fn strength(password: &str, email: &str, app: &str) -> usize {
    let text: Vec<char> = password.to_lowercase().chars().collect();
    let lower = [email, app].map(str::to_lowercase);
    let parts = lower.iter().flat_map(|text| {
        let parts = text.split(|c: char| !c.is_alphanumeric());
        parts.filter(|part| part.chars().count() >= 4)
    });
    let own = [lower[0].as_str(), lower[1].as_str()]
        .into_iter()
        .chain(lower[0].split('@').next())
        .filter(|word| word.chars().count() >= 3)
        .chain(parts)
        .map(|word| (word, 0));
    let common = COMMON.split_whitespace().map(|word| (word, WORD));
    let years: Vec<String> = (1940..2040).map(|year: u32| year.to_string()).collect();
    let mut words: Vec<(Vec<char>, usize)> = own
        .chain(common)
        .chain(years.iter().map(|year| (year.as_str(), 1)))
        .map(|(word, worth)| (word.chars().collect(), worth))
        .collect();
    // A long one can have a short one inside.
    words.sort_by_key(|(word, worth)| (*worth, std::cmp::Reverse(word.len())));

    let mut left = vec![true; text.len()];
    let mut strength = 0;
    for (word, worth) in &words {
        let mut is_there = false;
        for start in 0..(text.len() + 1).saturating_sub(word.len()) {
            let mut places = start..start + word.len();
            if places.all(|at| left[at] && is_same(text[at], word[at - start])) {
                left[start..start + word.len()].fill(false);
                is_there = true;
            }
        }
        strength += if is_there { *worth } else { 0 };
    }
    let mut pairs = HashSet::new();
    let before = |at: usize, back: usize| {
        let at = at.checked_sub(back)?;
        left[at].then(|| text[at])
    };
    for at in (0..text.len()).filter(|at| left[*at]) {
        let (last, now) = (before(at, 1), text[at]);
        let goes_on = last.zip(before(at, 2));
        let goes_on = goes_on.is_some_and(|(b, a)| are_next(a, b) && are_next(b, now));
        if pairs.insert((last, now)) && !goes_on {
            strength += 1;
        }
    }
    strength
}

/// Says what is wrong with a new password.
pub fn problem(password: &str, email: &str, app: &str) -> Option<&'static str> {
    match password.chars().count() {
        ..SHORTEST => Some("Use at least 12 characters"),
        LONGEST.. => Some("Use fewer than 1000 characters"),
        _ if strength(password, email, app) < ENOUGH => {
            Some("This password is easy to guess. Use a few words that do not belong together")
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn easy_passwords_are_refused() {
        let check = |password: &str| problem(password, "sam.miller@corner-shop.example", "orders");
        for password in [
            "password1234",
            "Passwort2026!",
            "P@ssw0rdP@ssw0rd",
            "123456789012",
            "0987654321098",
            "abcdefghijklmnop",
            "aaaaaaaaaaaaaaaa",
            "abcabcabcabcabc",
            "qwertyuiop123",
            "1qaz2wsx3edc",
            "1q2w3e4r5t6y",
            "Iloveyou1234",
            "Summer-2026!!",
            "Liebe_1987_2019",
            "sam.miller2026",
            "SamMiller1234",
            "corner-shop-1",
            "orders123456",
            "Orders-Orders-Orders",
            "sam.miller@corner-shop.example",
        ] {
            let found = check(password);
            assert!(
                found.is_some_and(|text| text.contains("easy")),
                "{password}"
            );
        }
        for password in [
            "correct horse battery staple",
            "kettle-lamp-orbit",
            "x7#Kp2!vQz9m",
            "vier kalte Enten",
            "日本語のとても長い合言葉です",
            "thepurpletractorsings",
        ] {
            assert_eq!(check(password), None, "{password}");
        }
        assert!(check("x7#Kp2!vQz9").unwrap().contains("12"));
        assert!(check(&"é".repeat(2000)).unwrap().contains("1000"));
    }

    #[tokio::test]
    async fn hashes_fit_only_their_password() {
        let passwords = Passwords::new();
        let hash = passwords.hash("a".into()).await.unwrap();
        assert!(
            hash.starts_with("$argon2id$v=19$m=19456,t=2,p=1$"),
            "{hash}"
        );
        assert_ne!(hash, passwords.hash("a".into()).await.unwrap());
        // Takes as long as a real one.
        assert_eq!(NOBODY.split('$').nth(3), hash.split('$').nth(3));
        assert!(PasswordHash::new(NOBODY).is_ok());
        for (password, hash, expected) in [
            ("a", Some(hash.clone()), true),
            ("b", Some(hash), false),
            ("a", None, false),
            ("a", Some("".into()), false),
        ] {
            let found = passwords.matches(password.into(), hash).await.unwrap();
            assert_eq!(found, expected);
        }
    }
}
