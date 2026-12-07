// Log in, open PATH, optionally wait for visible text, and capture
// <evidence>/NAME.png + NAME.aria.txt. Exit 1 if the text never shows.
//
//   hars-verify shot PATH NAME [--wait-text TEXT]... [--no-login]
//
// --no-login opens PATH without logging in (onboarding, the login page).
const { session } = await import(process.env.HARS_BROWSER_LIB);
const [path, name, ...rest] = process.argv.slice(2);
if (!path || !name) { console.error("usage: shot PATH NAME [--wait-text TEXT]..."); process.exit(2); }
const texts = [];
let login = true;
for (let i = 0; i < rest.length; i++) {
  if (rest[i] === "--wait-text") texts.push(rest[++i]);
  else if (rest[i] === "--no-login") login = false;
}
const s = await session({ login });
let code = 0;
try {
  if (login) await s.go(path);
  else await s.page.goto(process.env.HARS_URL + path);
  for (const t of texts) {
    try { await s.waitText(t); console.log(`visible: ${t}`); }
    catch { console.log(`NOT visible within 15 s: ${t}`); code = 1; }
  }
  await s.capture(name);
} finally {
  await s.close();
}
process.exit(code);
