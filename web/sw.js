/* PEA NEXUS — minimal offline shell (Local portable) */
const CACHE = 'pea-nexus-v1.0.24';
const SHELL = ['/', '/manifest.json'];

self.addEventListener('install', function (e) {
  e.waitUntil(
    caches.open(CACHE).then(function (cache) {
      return cache.addAll(SHELL).catch(function () { return undefined; });
    }).then(function () { return self.skipWaiting(); })
  );
});

self.addEventListener('activate', function (e) {
  e.waitUntil(
    caches.keys().then(function (keys) {
      return Promise.all(keys.filter(function (k) { return k !== CACHE; }).map(function (k) { return caches.delete(k); }));
    }).then(function () { return self.clients.claim(); })
  );
});

self.addEventListener('fetch', function (e) {
  if (e.request.method !== 'GET') return;
  var url = new URL(e.request.url);
  if (url.pathname === '/rpc' || url.pathname.indexOf('/files/') === 0) return;
  if (url.pathname === '/') {
    e.respondWith(
      fetch(e.request).catch(function () {
        return caches.match('/').then(function (r) {
          return r || new Response('ออฟไลน์ — เปิดแอปเมื่อเชื่อมต่อ Local Server แล้ว', { status: 503, headers: { 'Content-Type': 'text/plain; charset=utf-8' } });
        });
      })
    );
  }
});
