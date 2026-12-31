// The accessibility tree of one window: the only view into a cross-origin frame or a shadow root (page script cannot reach them), and
// the only way to put a value in a field that WebKit accepts as typing. The hub compiles this once and runs it:
//   axfill ax <safariPid> <windowId>
// prints one JSON line {"ok":true,"elements":[{i,role,subrole,label,frames:[page URL, ..., URL of the frame that holds it]}]} (the last
// one "" when the holding document cannot be established) and then does the requests that arrive on stdin, one JSON line each:
//   {"op":"fill","i":n,"value":"…","frames":[…]} | {"op":"press","i":n,"frames":[…]}
// The element that was listed is the one acted on, after its frames' URLs are read again. The URLs are WebKit's own (a page cannot fake
// them). A value arrives on stdin only, never in argv, and no text of a field is ever read out.
// Ported from safari-mcp's vscreen.m (MIT, same owner).
#import <AppKit/AppKit.h>
#import <ApplicationServices/ApplicationServices.h>

extern CGError SLPSPostEventRecordTo(ProcessSerialNumber *psn, uint8_t *bytes);
extern AXError _AXUIElementGetWindow(AXUIElementRef element, CGWindowID *windowID);

static int fail(const char *why) { fprintf(stderr, "%s\n", why); return 2; }

static id attr(AXUIElementRef e, CFStringRef name) {
  CFTypeRef v = NULL;
  if (AXUIElementCopyAttributeValue(e, name, &v) != kAXErrorSuccess || !v) return nil;
  return CFBridgingRelease(v);
}
static NSString *string(AXUIElementRef e, CFStringRef name) {
  id v = attr(e, name);
  return [v isKindOfClass:[NSString class]] ? v : @"";
}
static NSString *pageUrl(AXUIElementRef e) {
  id v = attr(e, CFSTR("AXURL"));
  return [v isKindOfClass:[NSURL class]] ? [v absoluteString] : @"";
}
/**
 * WebKit's number for the document an element really belongs to (the first word of a text marker the element makes); 0 = unknown.
 * The tree alone does not tell: WebKit can leave a frame's own web area out of it (an <iframe role=none>, as on account.apple.com),
 * and the frame's fields then hang under the outer page's web area as if they were the page's. Not AXStartTextMarker: that is empty
 * for what sits in a shadow root.
 */
static uint32_t documentOf(AXUIElementRef e) {
  CFTypeRef marker = NULL;
  uint32_t n = 0;
  if (AXUIElementCopyParameterizedAttributeValue(e, CFSTR("AXTextMarkerForIndex"), (__bridge CFTypeRef)@0, &marker) == kAXErrorSuccess && marker) {
    if (CFGetTypeID(marker) == AXTextMarkerGetTypeID() && AXTextMarkerGetLength((AXTextMarkerRef)marker) >= (CFIndex)sizeof n)
      memcpy(&n, AXTextMarkerGetBytePtr((AXTextMarkerRef)marker), sizeof n);
    CFRelease(marker);
  }
  return n;
}
/** The URLs of the web areas around an element, with "" added when the nearest one is not (or cannot be shown to be) its document. */
static NSArray *held(AXUIElementRef e, NSArray *areas, uint32_t areaDocument) {
  return areaDocument && documentOf(e) == areaDocument ? areas : [areas arrayByAddingObject:@""];
}
/** The URLs of the web areas around an element, the page's first: read from the element upwards, so it is what holds it now. */
static NSArray *framesOf(AXUIElementRef e) {
  NSMutableArray *urls = [NSMutableArray array];
  id cur = (__bridge id)e;
  uint32_t nearest = 0;
  for (int depth = 0; cur && depth < 200; depth++) {
    if ([string((__bridge AXUIElementRef)cur, kAXRoleAttribute) isEqualToString:@"AXWebArea"]) {
      if (!urls.count) nearest = documentOf((__bridge AXUIElementRef)cur);
      [urls insertObject:pageUrl((__bridge AXUIElementRef)cur) atIndex:0];
    }
    cur = attr((__bridge AXUIElementRef)cur, kAXParentAttribute);
  }
  return urls.count ? held(e, urls, nearest) : urls;
}
static NSString *labelOf(AXUIElementRef e, NSString *role) {
  if ([role isEqualToString:@"AXStaticText"]) return string(e, kAXValueAttribute);
  NSMutableArray *parts = [NSMutableArray array];
  id title = attr(e, kAXTitleUIElementAttribute);
  NSArray *found = @[ string(e, kAXTitleAttribute), string(e, kAXDescriptionAttribute), string(e, CFSTR("AXPlaceholderValue")),
    title ? string((__bridge AXUIElementRef)title, kAXValueAttribute) : @"" ];
  for (NSString *s in found) if (s.length && ![parts containsObject:s]) [parts addObject:s];
  // a button or link is often named by the text inside it
  if (!parts.count && ![role isEqualToString:@"AXTextField"] && ![role isEqualToString:@"AXTextArea"])
    for (id child in (NSArray *)attr(e, kAXChildrenAttribute)) {
      NSString *s = string((__bridge AXUIElementRef)child, kAXValueAttribute);
      if (s.length) [parts addObject:s];
    }
  return [parts componentsJoinedByString:@" | "];
}
static void walk(AXUIElementRef e, NSArray *frames, uint32_t document, int depth, int *seen, NSMutableArray *rows, NSMutableArray *refs) {
  if (depth > 80 || ++*seen > 20000 || rows.count >= 1500) return;
  NSString *role = string(e, kAXRoleAttribute);
  if ([role isEqualToString:@"AXWebArea"]) {
    frames = [frames arrayByAddingObject:pageUrl(e)];
    document = documentOf(e);
  }
  static NSSet *wanted;
  if (!wanted) wanted = [NSSet setWithArray:@[ @"AXTextField", @"AXTextArea", @"AXButton", @"AXLink", @"AXCheckBox", @"AXRadioButton", @"AXPopUpButton", @"AXComboBox", @"AXStaticText", @"AXHeading" ]];
  if (frames.count && [wanted containsObject:role]) {
    NSString *label = labelOf(e, role);
    [rows addObject:@{ @"i": @(rows.count), @"role": role, @"subrole": string(e, kAXSubroleAttribute), @"label": label.length > 200 ? [label substringToIndex:200] : label, @"frames": held(e, frames, document) }];
    [refs addObject:(__bridge id)e];
    if (![role isEqualToString:@"AXHeading"]) return;
  }
  for (id child in (NSArray *)attr(e, kAXChildrenAttribute)) walk((__bridge AXUIElementRef)child, frames, document, depth + 1, seen, rows, refs);
}
static void say(NSDictionary *d) {
  NSData *j = [NSJSONSerialization dataWithJSONObject:d options:0 error:NULL];
  fwrite(j.bytes, 1, j.length, stdout);
  fputc('\n', stdout);
  fflush(stdout);
}
static id axWindow(pid_t pid, CGWindowID wid) {
  AXUIElementRef app = AXUIElementCreateApplication(pid);
  AXUIElementSetMessagingTimeout(app, 5);
  id window = nil;
  for (id w in (NSArray *)attr(app, kAXWindowsAttribute)) {
    CGWindowID n = 0;
    if (_AXUIElementGetWindow((__bridge AXUIElementRef)w, &n) == kAXErrorSuccess && n == wid) window = w;
  }
  CFRelease(app);
  return window;
}

// ---------- typing into a window without taking the focus ----------
static CGWindowID focusedWindow(pid_t pid) {
  AXUIElementRef app = AXUIElementCreateApplication(pid);
  CFTypeRef window = NULL;
  CGWindowID id = 0;
  if (AXUIElementCopyAttributeValue(app, kAXFocusedWindowAttribute, &window) == kAXErrorSuccess && window) {
    _AXUIElementGetWindow((AXUIElementRef)window, &id);
    CFRelease(window);
  }
  CFRelease(app);
  return id;
}
static void post(ProcessSerialNumber *psn, CGWindowID window, uint8_t kind, uint8_t focus) {
  uint8_t record[0xf8] = {0};
  record[0x04] = 0xf8;
  record[0x08] = kind;
  if (kind == 0x0d) record[0x8a] = focus;
  else {
    record[0x3a] = 0x10;
    memset(record + 0x20, 0xff, 0x10);
  }
  memcpy(record + 0x3c, &window, sizeof window);
  SLPSPostEventRecordTo(psn, record);
}
/** Makes `to` its application's key window instead of `from`: no activation, no change of window order. */
static void makeKey(ProcessSerialNumber *psn, CGWindowID from, CGWindowID to) {
  if (from) {
    post(psn, from, 0x0d, 0x02); // loses focus
    usleep(100000);              // without a pause here the app keeps its old key window
  }
  post(psn, to, 0x0d, 0x01);
  usleep(50000);
  post(psn, to, 0x01, 0);
  post(psn, to, 0x02, 0);
}
/**
 * A password that was set and confirmed by a key makes Safari ask "Save Password?" on the next navigation, in a sheet that holds the
 * window's keyboard focus. Answer "Not Now" (nothing is stored, the site is not remembered) on the asked window only.
 */
static void declineSaveOffer(pid_t pid, CGWindowID window) {
  id app = CFBridgingRelease(AXUIElementCreateApplication(pid));
  for (id w in (NSArray *)attr((__bridge AXUIElementRef)app, kAXWindowsAttribute)) {
    CGWindowID n = 0;
    if (_AXUIElementGetWindow((__bridge AXUIElementRef)w, &n) != kAXErrorSuccess || n != window) continue;
    for (id sheet in (NSArray *)attr((__bridge AXUIElementRef)w, kAXChildrenAttribute)) {
      if (![string((__bridge AXUIElementRef)sheet, kAXRoleAttribute) isEqualToString:@"AXSheet"]) continue;
      id notNow = nil; BOOL offer = NO;
      for (id b in (NSArray *)attr((__bridge AXUIElementRef)sheet, kAXChildrenAttribute)) {
        NSString *title = string((__bridge AXUIElementRef)b, kAXTitleAttribute);
        if ([title isEqualToString:@"Not Now"]) notNow = b;
        if ([title isEqualToString:@"Save Password"]) offer = YES;
      }
      if (offer && notNow) { AXUIElementPerformAction((__bridge AXUIElementRef)notNow, kAXPressAction); usleep(400000); }
    }
  }
}
static int keys(pid_t pid, CGWindowID window, int count, const char **specs) {
  if (!AXIsProcessTrusted() || !CGPreflightPostEventAccess()) return fail("no Accessibility permission for the app that runs this server");
  ProcessSerialNumber psn;
#pragma clang diagnostic push
#pragma clang diagnostic ignored "-Wdeprecated-declarations"
  if (GetProcessForPID(pid, &psn) != noErr) return fail("Safari's process is not reachable");
#pragma clang diagnostic pop
  declineSaveOffer(pid, window);
  CGWindowID before = focusedWindow(pid);
  if (before != window) {
    makeKey(&psn, before, window);
    for (int i = 0; i < 20 && focusedWindow(pid) != window; i++) usleep(25000);
  }
  int sent = 0;
  for (; sent < count; sent++) {
    // keys posted to a process go to its key window: never type unless that is still the asked one
    if (focusedWindow(pid) != window || [NSWorkspace sharedWorkspace].frontmostApplication.processIdentifier == pid) break;
    CGKeyCode code = (CGKeyCode)atoi(specs[sent]);
    CGEventFlags flags = (strstr(specs[sent], "shift") ? kCGEventFlagMaskShift : 0) | (strstr(specs[sent], "option") ? kCGEventFlagMaskAlternate : 0);
    const char *ch = strchr(specs[sent], '='); // the letter itself, whatever the keyboard layout
    UniChar text = ch ? (UniChar)ch[1] : 0;
    for (int down = 1; down >= 0; down--) {
      CGEventRef e = CGEventCreateKeyboardEvent(NULL, code, down);
      CGEventSetFlags(e, flags);
      if (ch) CGEventKeyboardSetUnicodeString(e, 1, &text);
      CGEventPostToPid(pid, e);
      CFRelease(e);
      usleep(20000);
    }
    usleep(120000);
  }
  if (before && before != window) makeKey(&psn, window, before);
  if (sent == count) return 0;
  if (sent == 0) return fail("the window could not be given Safari's keyboard focus");
  fprintf(stderr, "stopped after %d of %d keys: the focus moved\n", sent, count);
  return 1;
}

// ---------- putting a value into a field ----------
static id param(AXUIElementRef e, CFStringRef name, id of) {
  CFTypeRef v = NULL;
  if (!of || AXUIElementCopyParameterizedAttributeValue(e, name, (__bridge CFTypeRef)of, &v) != kAXErrorSuccess || !v) return nil;
  return CFBridgingRelease(v);
}
static void setSelection(AXUIElementRef e, CFRange range) {
  AXValueRef selection = AXValueCreate(kAXValueCFRangeType, &range);
  AXUIElementSetAttributeValue(e, kAXSelectedTextRangeAttribute, selection);
  CFRelease(selection);
}
/** Waits while the user types in this very window (Safari in front, this window focused): their keys would mix into the field. */
static BOOL userNotTypingThere(pid_t pid, CGWindowID window) {
  for (int i = 0; i < 100; i++) {
    [[NSRunLoop currentRunLoop] runUntilDate:[NSDate date]]; // frontmostApplication is only brought up to date by it
    if ([NSWorkspace sharedWorkspace].frontmostApplication.processIdentifier != pid || focusedWindow(pid) != window ||
        CGEventSourceSecondsSinceLastEventType(kCGEventSourceStateCombinedSessionState, kCGEventKeyDown) >= 1.5) return YES;
    usleep(100000);
  }
  return NO;
}
// The accessibility tree follows the page a moment later: what was just written is waited for, not read once.
static BOOL hasLength(AXUIElementRef e, NSUInteger length) {
  for (int i = 0; i < 40; i++) {
    if (string(e, kAXValueAttribute).length == length) return YES;
    usleep(50000);
  }
  return NO;
}
/** The document's selection, once it is a caret inside this field; nil if it does not get there. */
static id caretIn(AXUIElementRef e) {
  for (int i = 0; i < 20; i++, usleep(50000)) {
    id range = attr(e, CFSTR("AXSelectedTextMarkerRange"));
    if (!range || CFGetTypeID((__bridge CFTypeRef)range) != AXTextMarkerRangeGetTypeID()) continue;
    if (![param(e, CFSTR("AXLengthForTextMarkerRange"), range) isEqual:@0]) continue;
    id start = CFBridgingRelease(AXTextMarkerRangeCopyStartMarker((__bridge AXTextMarkerRangeRef)range));
    id owner = param(e, CFSTR("AXUIElementForTextMarker"), start);
    for (int depth = 0; owner && !CFEqual((__bridge CFTypeRef)owner, e) && depth < 20; depth++) owner = attr((__bridge AXUIElementRef)owner, kAXParentAttribute);
    if (owner && CFEqual((__bridge CFTypeRef)owner, e)) return range;
  }
  return nil;
}
/**
 * Puts a password in as an editing command does, so the page gets beforeinput and input, with no key and whatever app is in front
 * (WebKit's private AXTextOperation; setting AXValue on a password field tells the page nothing). Only into the emptied field, at a
 * caret shown to be inside it: a replacement over old text would get its letter case changed. The caller reads back what arrived.
 */
static void insertSecret(AXUIElementRef e, NSString *value) {
  // a line break typed into a form field submits the form
  if ([value rangeOfCharacterFromSet:[NSCharacterSet newlineCharacterSet]].location != NSNotFound) return;
  AXUIElementSetAttributeValue(e, kAXValueAttribute, (__bridge CFTypeRef)@"");
  if (!hasLength(e, 0)) return;
  setSelection(e, CFRangeMake(0, 0));
  id range = caretIn(e);
  if (!range) return;
  param(e, CFSTR("AXTextOperation"), @{ @"AXTextOperationType": @"TextOperationReplace", @"AXTextOperationMarkerRanges": @[ range ],
    @"AXTextOperationReplacementString": value, @"AXTextOperationSmartReplace": @NO });
}

static int ax(pid_t pid, CGWindowID wid) {
  if (!AXIsProcessTrusted()) return fail("no Accessibility permission for the app that runs this server");
  id window = axWindow(pid, wid);
  if (!window) return fail("the window is not in Safari's accessibility tree");
  NSMutableArray *rows = [NSMutableArray array], *refs = [NSMutableArray array];
  int seen = 0;
  walk((__bridge AXUIElementRef)window, @[], 0, 0, &seen, rows, refs);
  say(@{ @"ok": @YES, @"elements": rows });
  char *line = NULL;
  size_t size = 0;
  ssize_t length;
  while ((length = getline(&line, &size, stdin)) > 0) {
    @autoreleasepool {
      NSDictionary *q = [NSJSONSerialization JSONObjectWithData:[NSData dataWithBytesNoCopy:line length:length freeWhenDone:NO] options:0 error:NULL];
      NSInteger i = [q[@"i"] isKindOfClass:[NSNumber class]] ? [q[@"i"] integerValue] : -1;
      if (i < 0 || i >= (NSInteger)refs.count) { say(@{ @"ok": @NO, @"error": @"bad request" }); continue; }
      AXUIElementRef e = (__bridge AXUIElementRef)refs[i];
      if (![framesOf(e) isEqual:q[@"frames"]]) { say(@{ @"ok": @NO, @"error": @"the frame changed" }); continue; }
      if ([q[@"op"] isEqual:@"press"]) {
        AXError err = AXUIElementPerformAction(e, kAXPressAction);
        say(err == kAXErrorSuccess ? @{ @"ok": @YES } : @{ @"ok": @NO, @"error": @"the element could not be pressed" });
      } else if ([q[@"op"] isEqual:@"fill"] && [q[@"value"] isKindOfClass:[NSString class]]) {
        NSString *value = q[@"value"];
        BOOL secure = [string(e, kAXSubroleAttribute) isEqualToString:@"AXSecureTextField"];
        if (!userNotTypingThere(pid, wid)) { say(@{ @"ok": @NO, @"error": @"the user is typing in that window; nothing was filled" }); continue; }
        if (secure) declineSaveOffer(pid, wid);
        // Never set kAXFocused: WebKit answers it by asking Safari for the window's focus, and Safari raises itself for that. A press is a
        // click inside the page (what lets a frame of another origin take focus) and a selection puts the caret in the field.
        AXUIElementPerformAction(e, kAXPressAction);
        setSelection(e, CFRangeMake(0, string(e, kAXValueAttribute).length));
        usleep(100000);
        // WebKit types the value wherever the focus is: never without having it on this field
        if (![attr(e, kAXFocusedAttribute) isEqual:@YES]) { say(@{ @"ok": @NO, @"error": @"the field did not take the focus; nothing was typed" }); continue; }
        AXError err = kAXErrorSuccess;
        BOOL told = YES;
        if (secure) insertSecret(e, value);
        else err = AXUIElementSetAttributeValue(e, kAXValueAttribute, (__bridge CFTypeRef)value);
        if (secure && !hasLength(e, value.length)) {
          // A WebKit that did not take the insert: set one character too many and remove it with a real Backspace to this window alone,
          // so the event carries the finished value and the secret never travels as keystrokes. Refused while Safari is in front.
          NSString *put = [value stringByAppendingString:@"x"];
          err = AXUIElementSetAttributeValue(e, kAXValueAttribute, (__bridge CFTypeRef)put);
          told = NO;
          if (err == kAXErrorSuccess && hasLength(e, put.length)) {
            setSelection(e, CFRangeMake(put.length, 0));
            const char *backspace[] = { "51" };
            told = keys(pid, wid, 1, backspace) == 0;
          }
        }
        // a password field reads back as bullets of the same length
        BOOL kept = err == kAXErrorSuccess && told && hasLength(e, value.length);
        if (!kept && secure) AXUIElementSetAttributeValue(e, kAXValueAttribute, (__bridge CFTypeRef)@"");
        say(kept ? @{ @"ok": @YES } : @{ @"ok": @NO, @"error": !secure ? @"the field did not keep the value"
          : @"the page could not be told about the password: the field did not keep what was inserted, and the fallback (one key to the agent window, never sent while Safari is in front) did not work either; the field was emptied" });
      } else say(@{ @"ok": @NO, @"error": @"bad request" });
    }
  }
  return 0;
}

int main(int argc, const char **argv) {
  @autoreleasepool {
    if (argc == 4 && !strcmp(argv[1], "ax")) return ax(atoi(argv[2]), (CGWindowID)strtoul(argv[3], NULL, 10));
    return fail("usage: axfill ax <safariPid> <windowId>");
  }
}
