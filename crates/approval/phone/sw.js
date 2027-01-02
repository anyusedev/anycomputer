// Shows a notification for each request, and opens the request on a tap. Saying
// yes needs the page: Safari has no buttons on notifications, and a passkey
// can't be used from here anyway.
self.addEventListener("push", (event) => {
  const { id, title, body } = event.data.json();
  event.waitUntil(self.registration.showNotification(title, { body, tag: id, data: { id }, icon: "/icon.svg" }));
});
self.addEventListener("notificationclick", (event) => {
  event.notification.close();
  event.waitUntil((async () => {
    const [open] = await self.clients.matchAll({ type: "window" });
    return open ? open.focus() : self.clients.openWindow("/");
  })());
});
