//! Sends letters with links to sign in.

use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use lettre::message::Mailbox;
use lettre::transport::smtp::authentication::Credentials;
use lettre::transport::smtp::client::Tls;
use lettre::transport::smtp::extension::ClientId;
use lettre::{AsyncSmtpTransport, AsyncTransport, Message, Tokio1Executor};
use percent_encoding::percent_decode_str;
use url::Url;

use crate::app::{App, SignUp};
use crate::text::printable;
use crate::{Result, new_id};

/// The environment values that set it up.
pub const SMTP_URL: &str = "SMTP_URL";
pub const MAIL_FROM: &str = "MAIL_FROM";

/// Before each try.
const PAUSES: [Duration; 3] = [
    Duration::ZERO,
    Duration::from_secs(3),
    Duration::from_secs(30),
];
const TIME: Duration = Duration::from_secs(15);

pub struct Letter {
    pub to: String,
    pub subject: String,
    pub text: String,
}

/// Returns once the letter is on its way. Nobody waits for that.
pub type Post =
    Arc<dyn Fn(Letter) -> Pin<Box<dyn Future<Output = Result<()>> + Send>> + Send + Sync>;

#[derive(Clone, Default)]
pub struct Mail {
    pub post: Option<Post>,
    /// Whether an app that needs it must not start without.
    pub is_needed: bool,
}

impl Mail {
    /// Returns what does not work, if the app can run like that.
    pub fn check(&self, app: &App) -> Result<Option<String>> {
        // Google and GitHub vouch for the addresses of most people who sign up.
        let is_open = (app.sign_in.as_ref()).is_some_and(|rules| {
            let needs_proof = rules.password || rules.passkeys || !rules.providers.is_empty();
            rules.sign_up == SignUp::Open && needs_proof
        });
        if !is_open || self.post.is_some() {
            return Ok(None);
        }
        let how = format!(
            "set {SMTP_URL}, such as smtps://user:password@mail.example, and {MAIL_FROM}, such as shop@my-app.example"
        );
        match self.is_needed {
            true => Err(format!("everyone can sign up, which needs email: {how}")),
            false => Ok(Some(format!("nobody can sign up without email: {how}"))),
        }
    }
}

/// A server that passes on our letters.
#[derive(Clone)]
pub struct Smtp {
    server: AsyncSmtpTransport<Tokio1Executor>,
    from: Mailbox,
}

impl Smtp {
    /// Takes the values of [`SMTP_URL`] and [`MAIL_FROM`]. Messages never contain the
    /// first, since it has a password.
    pub fn parse(url: Option<&str>, from: Option<&str>) -> Result<Option<Self>> {
        let given = |text: Option<&str>| text.filter(|text| !text.is_empty()).map(String::from);
        let (url, from) = match (given(url), given(from)) {
            (None, None) => return Ok(None),
            (Some(url), Some(from)) => (url, from),
            _ => return Err(format!("{SMTP_URL} and {MAIL_FROM} only work together")),
        };
        let wrong = || {
            format!(
                "{SMTP_URL} must be like smtps://user:password@mail.example, or begin with smtp:// for a server that starts encryption later. Special characters in the password must be written like %40"
            )
        };
        let from: Mailbox = from.parse().map_err(|_| {
            format!("{MAIL_FROM} must be an address such as shop@my-app.example, or \"My app <shop@my-app.example>\"")
        })?;
        let url = Url::parse(&url).map_err(|_| wrong())?;
        let is_plain = matches!(url.path(), "" | "/") && url.query().or(url.fragment()).is_none();
        let host = url.host_str().filter(|_| is_plain).ok_or_else(wrong)?;
        type Transport = AsyncSmtpTransport<Tokio1Executor>;
        let is_local = matches!(host, "localhost" | "127.0.0.1" | "[::1]");
        let builder = match url.scheme() {
            "smtps" => Transport::relay(host),
            // Nothing leaves this computer.
            "smtp" if is_local => {
                let host = host.trim_matches(['[', ']']);
                Ok(Transport::builder_dangerous(host).tls(Tls::None))
            }
            // Refuses servers without encryption.
            "smtp" => Transport::starttls_relay(host),
            _ => return Err(wrong()),
        };
        let mut builder = builder
            .map_err(|error| format!("{SMTP_URL}: {error}"))?
            // Some servers refuse names that cannot be real.
            .hello_name(ClientId::Domain(from.email.domain().into()))
            .timeout(Some(TIME));
        if let Some(port) = url.port() {
            builder = builder.port(port);
        }
        if !url.username().is_empty() {
            let text = |part: &str| {
                let text = percent_decode_str(part).decode_utf8();
                text.map(String::from).map_err(|_| wrong())
            };
            let password = text(url.password().unwrap_or_default())?;
            builder = builder.credentials(Credentials::new(text(url.username())?, password));
        }
        Ok(Some(Self {
            server: builder.build(),
            from,
        }))
    }

    /// Connects and signs in, but sends nothing.
    pub async fn test(&self) -> Result<()> {
        match self.server.test_connection().await {
            Ok(true) => Ok(()),
            Ok(false) => Err("the mail server does not answer as expected".into()),
            Err(error) => Err(format!(
                "the mail server cannot be used: {}",
                reason(&error)
            )),
        }
    }

    async fn send(&self, letter: Letter) -> Result<()> {
        let to = letter.to.parse().map_err(|_| "this is not an address")?;
        let domain = self.from.email.domain();
        let message = Message::builder()
            .from(self.from.clone())
            .to(Mailbox::new(None, to))
            .subject(letter.subject)
            .message_id(Some(format!("<{}@{domain}>", new_id())))
            .body(letter.text);
        let message = message.map_err(|error| error.to_string())?;
        let mut last = String::new();
        for pause in PAUSES {
            tokio::time::sleep(pause).await;
            match self.server.send(message.clone()).await {
                Ok(_) => return Ok(()),
                Err(error) => {
                    // Servers repeat the address, which does not belong in a log.
                    last = reason(&error).replace(&letter.to, "[address]");
                    if error.is_permanent() {
                        break;
                    }
                }
            }
        }
        Err(last)
    }

    pub fn post(self) -> Post {
        Arc::new(move |letter| {
            let smtp = self.clone();
            Box::pin(async move { smtp.send(letter).await })
        })
    }
}

fn reason(error: &dyn std::error::Error) -> String {
    let mut text = error.to_string();
    let mut inner = error.source();
    while let Some(error) = inner {
        // Many repeat what is inside of them.
        let more = error.to_string();
        if !text.contains(&more) {
            text += &format!(": {more}");
        }
        inner = error.source();
    }
    printable(&text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_safe_servers_are_used() {
        let from = Some("Shop <shop@a.example>");
        for url in [
            "smtps://a:b%40c@mail.example",
            "smtps://mail.example:4650/",
            "smtp://a:b@mail.example:587",
            "smtp://localhost:1025",
            "smtp://[::1]:1025",
        ] {
            assert!(Smtp::parse(Some(url), from).unwrap().is_some(), "{url}");
        }
        for url in [
            "mail.example",
            "https://mail.example",
            "smtps://",
            "smtp://mail.example?tls=none",
            "smtps://a:secret@mail.example/path",
        ] {
            let problem = Smtp::parse(Some(url), from).err().unwrap();
            assert!(problem.contains("SMTP_URL must be"), "{url}: {problem}");
            assert!(!problem.contains("secret"));
        }
        assert!(Smtp::parse(None, None).unwrap().is_none());
        assert!(Smtp::parse(Some(""), Some("")).unwrap().is_none());
        assert!(Smtp::parse(Some("smtp://localhost"), None).is_err());
        assert!(Smtp::parse(None, from).is_err());
        let problem = Smtp::parse(Some("smtp://localhost"), Some("shop"));
        assert!(problem.err().unwrap().contains("MAIL_FROM must be"));
    }
}
