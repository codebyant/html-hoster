export type PromptLocale = "pt" | "en";
export type PromptMessage = "incorrect_password" | "rate_limited";

const COPY: Record<PromptLocale, Record<string, string>> = {
  pt: {
    lang: "pt-BR",
    title: "Página protegida",
    subtitle: "Digite a senha para ver esta página.",
    label: "Senha",
    submit: "Entrar",
    incorrect_password: "Senha incorreta.",
    rate_limited: "Muitas tentativas. Tente de novo em alguns minutos.",
  },
  en: {
    lang: "en",
    title: "Protected page",
    subtitle: "Enter the password to view this page.",
    label: "Password",
    submit: "Unlock",
    incorrect_password: "Incorrect password.",
    rate_limited: "Too many attempts. Try again in a few minutes.",
  },
};

function escape_html(value: string): string {
  return value
    .replace(/&/g, "&amp;")
    .replace(/</g, "&lt;")
    .replace(/>/g, "&gt;")
    .replace(/"/g, "&quot;");
}

export function render_password_prompt(opts: {
  action_url: string;
  locale: PromptLocale;
  message?: PromptMessage;
}): string {
  const t = COPY[opts.locale];
  const message = opts.message ? `<p class="msg" role="alert">${t[opts.message]}</p>` : "";
  return `<!DOCTYPE html>
<html lang="${t.lang}">
<head>
<meta charset="UTF-8">
<meta name="viewport" content="width=device-width, initial-scale=1.0">
<meta name="robots" content="noindex">
<title>${t.title}</title>
<link rel="icon" type="image/svg+xml" href="/assets/logo.svg">
<style>
  *{box-sizing:border-box}
  body{margin:0;min-height:100vh;display:flex;align-items:center;justify-content:center;
    font-family:-apple-system,BlinkMacSystemFont,"Segoe UI",Inter,sans-serif;background:#f5f5f4;color:#1c1917}
  form{width:100%;max-width:360px;margin:24px;background:#fff;border:1px solid #e7e5e4;border-radius:14px;padding:28px}
  h1{font-size:20px;margin:0 0 6px}
  p{margin:0 0 18px;color:#57534e;font-size:14px}
  label{display:block;font-size:13px;font-weight:600;margin-bottom:6px}
  input{width:100%;padding:10px 12px;border:1px solid #d6d3d1;border-radius:8px;font-size:15px}
  button{margin-top:14px;width:100%;padding:11px;border:0;border-radius:8px;background:#1c1917;color:#fff;font-size:15px;font-weight:600;cursor:pointer}
  .msg{color:#b91c1c;margin:0 0 14px}
</style>
</head>
<body>
<form method="POST" action="${escape_html(opts.action_url)}">
  <h1>${t.title}</h1>
  <p>${t.subtitle}</p>
  ${message}
  <label for="password">${t.label}</label>
  <input id="password" name="password" type="password" autocomplete="current-password" required autofocus>
  <button type="submit">${t.submit}</button>
</form>
</body>
</html>`;
}
