// The admin page's confirmations. A button with `data-confirm` is `type="button"`: it asks first and
// sends its form only when the answer is yes, so without this script nothing is ever sent (it fails
// closed). This is a module, not an inline handler: the Content Security Policy (ADR-049) allows no
// `onclick` or `onsubmit` attributes.

document.addEventListener("click", (event) => {
  const button = event.target instanceof Element ? event.target.closest("button[data-confirm]") : null;
  if (!(button instanceof HTMLButtonElement) || !button.form) return;
  if (window.confirm(button.dataset.confirm ?? "")) button.form.requestSubmit();
});
