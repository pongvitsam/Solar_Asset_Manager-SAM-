
(function(){
  var hadRun = !!(window.google && window.google.script && window.google.script.run);
  if (!hadRun) {
  const rpcEndpoint = '/rpc';
  function Runner(success, failure){
    this._success = success || null;
    this._failure = failure || null;
  }
  Runner.prototype.withSuccessHandler = function(fn){ return new Runner(fn, this._failure); };
  Runner.prototype.withFailureHandler = function(fn){ return new Runner(this._success, fn); };
  function sessionHeaders(){
    var h = {'Content-Type': 'application/json'};
    try {
      if (window.currentUser && window.currentUser.token) {
        h['X-Session-Token'] = String(window.currentUser.token);
        h['X-Session-User'] = encodeURIComponent(String(window.currentUser.username || ''));
      }
    } catch (e) {}
    return h;
  }
  function call(method, args, success, failure){
    fetch(rpcEndpoint, {
      method: 'POST',
      headers: sessionHeaders(),
      body: JSON.stringify({method: method, args: args || []})
    })
    .then(async (resp) => {
      let data = null;
      try { data = await resp.json(); } catch(e) { data = {status:'error', error:'invalid server response'}; }
      if (!resp.ok || !data || data.status !== 'success') {
        const msg = (data && (data.error || (data.result && data.result.message))) || ('http error ' + resp.status);
        throw new Error(msg);
      }
      if (data.result == null) {
        throw new Error('ไม่ได้รับข้อมูลจากเซิร์ฟเวอร์ — ฟังก์ชันอาจยังไม่ได้ deploy');
      }
      return data.result;
    })
    .then((result) => { if (typeof success === 'function') success(result); })
    .catch((err) => { if (typeof failure === 'function') failure(err); else console.error(err); });
  }
  const proxy = new Proxy({}, {
    get: function(_target, prop){
      if (prop === 'withSuccessHandler') return function(fn){ return new Runner(fn, null); };
      if (prop === 'withFailureHandler') return function(fn){ return new Runner(null, fn); };
      return function(){
        const args = Array.from(arguments);
        call(String(prop), args, null, null);
      };
    }
  });
  const runnerProxy = new Proxy({}, {
    get: function(_target, prop){
      if (prop === 'withSuccessHandler') return function(fn){ return new Runner(fn, null); };
      if (prop === 'withFailureHandler') return function(fn){ return new Runner(null, fn); };
      return function(){
        const args = Array.from(arguments);
        call(String(prop), args, this._success, this._failure);
      };
    }
  });
  Runner.prototype.__proto__ = runnerProxy;
  window.google = window.google || {};
  window.google.script = window.google.script || {};
  window.google.script.run = proxy;
  }
  window.__PEA_LOCAL_SERVER__ = true;
})();
