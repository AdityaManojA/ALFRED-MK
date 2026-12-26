// osascript -l JavaScript page_dom.js page.js page_cases.js [part of a case's name]
// Runs the cases in a WebKit view that no window shows, and answers with how many passed and a line for
// each that did not.
ObjC.import('WebKit');
ObjC.import('AppKit');
function run([lib, cases, only = '']) {
  const read = p => $.NSString.stringWithContentsOfFileEncodingError(p, $.NSUTF8StringEncoding, null).js.replace(/<\/script/g, '<\\/script');
  $.NSApplication.sharedApplication.setActivationPolicy($.NSApplicationActivationPolicyProhibited);
  const config = $.WKWebViewConfiguration.alloc.init;
  config.websiteDataStore = $.WKWebsiteDataStore.nonPersistentDataStore;
  config.preferences.inactiveSchedulingPolicy = 2; // none: a page that is not shown gets slow timers
  const view = $.WKWebView.alloc.initWithFrameConfiguration($.NSMakeRect(0, 0, 1000, 700), config);
  view.loadHTMLStringBaseURL(`<!DOCTYPE html><meta charset=utf-8><title>Cases</title><body><script>(()=>{${read(lib)}
${read(cases)}
addEventListener('load', () => setTimeout(() => runCases(${JSON.stringify(only)}).then(r => { const bad = r.filter(l => !l.startsWith('ok ')); document.title = ['done', r.length - bad.length + ' ok', ...bad].join('|') }), 0));
})()</script>`, $());
  for (let i = 0; i < 900; i++) {
    $.NSRunLoop.currentRunLoop.runUntilDate($.NSDate.dateWithTimeIntervalSinceNow(0.1));
    const said = view.title.js || '';
    if (said.startsWith('done|')) return said.split('|').slice(1).join('\n');
  }
  return 'FAILED: no answer from the page';
}
