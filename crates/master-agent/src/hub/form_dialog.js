// The Mac's form: one control per field of D.fields. Prints CANCEL, TIMEOUT or OK and the answers, which go to the hub on a pipe.
ObjC.import('Cocoa');
function run() {
  var app = $.NSApplication.sharedApplication;
  app.setActivationPolicy($.NSApplicationActivationPolicyAccessory);
  // cut, copy, paste and select all work through a menu
  var bar = $.NSMenu.alloc.init, item = $.NSMenuItem.alloc.init, edit = $.NSMenu.alloc.initWithTitle('Edit');
  [['Cut', 'cut:', 'x'], ['Copy', 'copy:', 'c'], ['Paste', 'paste:', 'v'], ['Select All', 'selectAll:', 'a']].forEach(function (m) { edit.addItemWithTitleActionKeyEquivalent(m[0], m[1], m[2]) });
  item.setSubmenu(edit);
  bar.addItem(item);
  app.setMainMenu(bar);

  var W = 420, views = [], readers = [];
  var label = function (text, small) {
    var l = $.NSTextField.wrappingLabelWithString(text);
    l.setSelectable(false);
    if (small) { l.setFont($.NSFont.systemFontOfSize(11)); l.setTextColor($.NSColor.secondaryLabelColor) }
    l.setPreferredMaxLayoutWidth(W - 24);
    views.push({ v: l, h: Math.max(16, Math.ceil(l.cell.cellSizeForBounds($.NSMakeRect(0, 0, W - 24, 1000)).height)), gap: small ? 2 : 10 });
    return l;
  };
  D.fields.forEach(function (f) {
    if (f.type !== 'checkbox') label(f.label + (f.required ? ' *' : ''));
    if (f.origin) label('in a frame of ' + f.origin, true);
    if (f.suggested) label('filled in by the asker: check it', true);
    var c, h = 24;
    if (f.type === 'select' || f.type === 'radio') {
      c = $.NSPopUpButton.alloc.initWithFramePullsDown($.NSMakeRect(0, 0, W - 24, 26), false);
      var none = f.value === '';
      // items are added one by one: addItemWithTitle drops a title that is there already
      (none ? ['(leave as it is)'] : []).concat(f.options).forEach(function (o) { c.menu.addItem($.NSMenuItem.alloc.initWithTitleActionKeyEquivalent(o, null, '')) });
      if (!none) c.selectItemAtIndex(Number(f.value));
      h = 26;
      readers.push(function () { var i = Number(c.indexOfSelectedItem) - (none ? 1 : 0); return i < 0 ? '' : String(i) });
    } else if (f.type === 'checkbox') {
      c = $.NSButton.checkboxWithTitleTargetAction(f.label, null, null);
      c.setState(f.value === '1' ? 1 : 0);
      h = 20;
      readers.push(function () { return Number(c.state) === 1 ? '1' : '0' });
    } else if (f.type === 'textarea') {
      var t = $.NSTextView.alloc.initWithFrame($.NSMakeRect(0, 0, W - 24, 66));
      t.setRichText(false);
      t.setFont($.NSFont.systemFontOfSize(13));
      t.setString(f.value);
      c = $.NSScrollView.alloc.initWithFrame($.NSMakeRect(0, 0, W - 24, 66));
      c.setHasVerticalScroller(true);
      c.setBorderType($.NSBezelBorder);
      c.setDocumentView(t);
      h = 66;
      readers.push(function () { return ObjC.unwrap(t.string) });
    } else {
      var cls = f.secret ? $.NSSecureTextField : $.NSTextField;
      c = cls.alloc.initWithFrame($.NSMakeRect(0, 0, W - 24, 24));
      c.setStringValue(f.value);
      readers.push(function () { return ObjC.unwrap(c.stringValue) });
    }
    views.push({ v: c, h: h, gap: f.type === 'checkbox' ? 10 : 3 });
  });

  var total = views.reduce(function (s, x) { return s + x.h + x.gap }, 8);
  var box = $.NSView.alloc.initWithFrame($.NSMakeRect(0, 0, W - 20, total)), y = total;
  views.forEach(function (x) {
    y -= x.gap + x.h;
    x.v.setFrame($.NSMakeRect(2, y, W - 24, x.h));
    box.addSubview(x.v);
  });
  var tall = Math.min(total, 420);
  var scroll = $.NSScrollView.alloc.initWithFrame($.NSMakeRect(0, 0, W, tall));
  scroll.setHasVerticalScroller(total > tall);
  scroll.setDrawsBackground(false);
  scroll.setDocumentView(box);
  box.scrollPoint($.NSMakePoint(0, total - tall));

  var alert = $.NSAlert.alloc.init;
  alert.setMessageText('master-agent: a form is asked for');
  alert.setInformativeText(D.message);
  alert.addButtonWithTitle('Send');
  alert.addButtonWithTitle('Cancel');
  alert.setAccessoryView(scroll);
  alert.layout;
  var win = alert.window;
  if (D.render) {
    // light, so that what is drawn off screen reads on a white ground
    win.setAppearance($.NSAppearance.appearanceNamed('NSAppearanceNameAqua'));
    var view = win.contentView, rep = view.bitmapImageRepForCachingDisplayInRect(view.bounds);
    view.cacheDisplayInRectToBitmapImageRep(view.bounds, rep);
    rep.representationUsingTypeProperties($.NSBitmapImageFileTypePNG, $({})).writeToFileAtomically(D.render, true);
    return 'TIMEOUT';
  }
  win.setLevel($.NSFloatingWindowLevel);
  app.performSelectorWithObjectAfterDelayInModes('abortModal', $(), D.wait, $([$.NSModalPanelRunLoopMode]));
  var pressed = Number(alert.runModal);
  if (pressed === 1000) {
    win.makeFirstResponder($());
    return 'OK\n' + JSON.stringify({ values: readers.map(function (r) { return r() }) });
  }
  return pressed === 1001 ? 'CANCEL' : 'TIMEOUT';
}
