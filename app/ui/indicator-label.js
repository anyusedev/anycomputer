const mac = /Mac/.test(navigator.platform);
const hotkey = mac ? "⌘⇧Esc" : /Win/.test(navigator.platform) ? "Ctrl+Alt+Esc" : "Ctrl+Shift+Esc";
const menu = mac ? "menu bar" : "tray menu";

// The app calls this, and sets hotkeyWorks.
function say(paused) {
  document.documentElement.classList.toggle("paused", paused);
  document.getElementById("text").textContent = paused
    ? `Paused. Resume in the ${menu}.`
    : window.hotkeyWorks === false
      ? `Agent in control. Pause in the ${menu}.`
      : `Agent in control. ${hotkey} to pause.`;
}
say(false);
