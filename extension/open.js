// Hands a meeting's page to the Working app before Meet loads.
// "#working" is on the links Working itself sends to the browser (crates/app/src/call_log.rs): those stay here, or
// they would go back and forth. The tab remembers it, since Meet drops the fragment.
(() => {
  const code = location.pathname.match(/^\/([a-z]{3}-[a-z]{4}-[a-z]{3})\/?$/)?.[1];
  if (!code) return;
  if (location.hash === "#working") sessionStorage.setItem("working-stay", code);
  if (sessionStorage.getItem("working-stay") === code) return;

  // Meet's own page must not load behind the app: it would take the camera and the microphone.
  window.stop();
  const link = `working://meet/${code}`;
  const text = document.createElement("p");
  text.textContent = `Opening ${code} in Working…`;
  const again = document.createElement("a");
  again.href = link;
  again.textContent = "Open Working";
  const stay = document.createElement("button");
  stay.textContent = "Join in the browser";
  stay.onclick = () => {
    sessionStorage.setItem("working-stay", code);
    location.reload();
  };
  const body = document.createElement("body");
  body.style.cssText = "font: 16px system-ui; text-align: center; margin-top: 20vh; color-scheme: light dark";
  body.append(text, again, " ", stay);
  const page = document.createElement("html");
  page.append(document.createElement("head"), body);
  document.replaceChildren(page);
  location.href = link;
})();
