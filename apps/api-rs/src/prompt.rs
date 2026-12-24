//! The password form shown in place of a protected page.

const TEMPLATE: &str = include_str!("assets/password_prompt.html");

#[derive(Clone, Copy)]
pub enum Message {
    IncorrectPassword,
    RateLimited,
}

struct Copy {
    lang: &'static str,
    title: &'static str,
    subtitle: &'static str,
    label: &'static str,
    submit: &'static str,
    incorrect_password: &'static str,
    rate_limited: &'static str,
}

const PT: Copy = Copy {
    lang: "pt-BR",
    title: "Página protegida",
    subtitle: "Digite a senha para ver esta página.",
    label: "Senha",
    submit: "Entrar",
    incorrect_password: "Senha incorreta.",
    rate_limited: "Muitas tentativas. Tente de novo em alguns minutos.",
};

const EN: Copy = Copy {
    lang: "en",
    title: "Protected page",
    subtitle: "Enter the password to view this page.",
    label: "Password",
    submit: "Unlock",
    incorrect_password: "Incorrect password.",
    rate_limited: "Too many attempts. Try again in a few minutes.",
};

/// `action` must be a normalized page URL: it is inserted without escaping.
pub fn render(action: &str, accept_language: &str, message: Option<Message>) -> String {
    let copy = if accept_language.to_lowercase().contains("pt") { &PT } else { &EN };
    let message = message.map_or_else(String::new, |message| {
        let text = match message {
            Message::IncorrectPassword => copy.incorrect_password,
            Message::RateLimited => copy.rate_limited,
        };
        format!(r#"<p class="msg" role="alert">{text}</p>"#)
    });
    TEMPLATE
        .replace("{{lang}}", copy.lang)
        .replace("{{title}}", copy.title)
        .replace("{{subtitle}}", copy.subtitle)
        .replace("{{label}}", copy.label)
        .replace("{{submit}}", copy.submit)
        .replace("{{message}}", &message)
        .replace("{{action}}", action)
}
