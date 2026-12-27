#import <AppKit/AppKit.h>

// These five nonactivating windows belong to the recorder, so the existing
// ScreenCaptureKit app filter excludes them from the movie and phone preview.
// There is deliberately no window covering the interior of the capture area.
typedef void (*PulseFrameMoved)(uint64_t token, uint32_t x, uint32_t y, bool finished);
typedef NS_ENUM(NSUInteger, PulsePart) { Top, Bottom, Left, Right, Grip };

static const CGFloat hitSize = 8, lineSize = 2, gripWidth = 118, gripHeight = 26;

// Keyboard and VoiceOver use the same steps in AppKit coordinates as a drag.
static const struct {
    __unsafe_unretained NSString *name;
    unichar key;
    NSPoint step;
} directions[] = {
    {@"Pan Left", NSLeftArrowFunctionKey, {-16, 0}},
    {@"Pan Right", NSRightArrowFunctionKey, {16, 0}},
    {@"Pan Up", NSUpArrowFunctionKey, {0, 16}},
    {@"Pan Down", NSDownArrowFunctionKey, {0, -16}},
};

// The recorder uses top-left points on one display. AppKit uses bottom-left
// points on the virtual desktop, including negative origins on other monitors.
static NSRect desktopRect(NSRect screen, NSRect crop) {
    return NSMakeRect(NSMinX(screen) + crop.origin.x, NSMaxY(screen) - NSMaxY(crop),
                      NSWidth(crop), NSHeight(crop));
}

static NSPoint panOrigin(NSRect screen, NSRect start, NSPoint down, NSPoint pointer) {
    return NSMakePoint(MAX(0, MIN(NSWidth(screen) - NSWidth(start),
                                   round(start.origin.x + pointer.x - down.x))),
                       MAX(0, MIN(NSHeight(screen) - NSHeight(start),
                                   round(start.origin.y + down.y - pointer.y))));
}

// A hit strip sits entirely outside the crop. At a display boundary the line
// moves just inside instead and becomes click-through.
static NSRect borderRect(PulsePart part, NSRect crop, NSRect screen) {
    NSRect r = NSInsetRect(crop, -lineSize, -lineSize);
    switch (part) {
        case Top:
            r.origin.y = MIN(NSMaxY(crop), NSMaxY(screen) - lineSize);
            r.size.height = hitSize;
            break;
        case Bottom:
            r.origin.y = MAX(NSMinY(crop), NSMinY(screen) + lineSize) - hitSize;
            r.size.height = hitSize;
            break;
        case Left:
            r.origin.x = MAX(NSMinX(crop), NSMinX(screen) + lineSize) - hitSize;
            r.size.width = hitSize;
            break;
        case Right:
            r.origin.x = MIN(NSMaxX(crop), NSMaxX(screen) - lineSize);
            r.size.width = hitSize;
            break;
        case Grip: return NSZeroRect;
    }
    return NSIntersectionRect(r, screen);
}

// Prefer a centered handle above the crop. For a tall portrait recording the
// two side positions also keep the handle clear of the menu bar and Dock.
static NSRect gripRect(NSRect crop, NSRect usable) {
    const CGFloat gap = 5;
    const CGFloat widths[] = {gripWidth, gripHeight};
    for (NSUInteger index = 0; index < 2; ++index) {
        CGFloat w = widths[index];
        CGFloat x = round(MAX(NSMinX(usable), MIN(NSMaxX(usable) - w, NSMidX(crop) - w / 2)));
        CGFloat y = round(MAX(NSMinY(usable), MIN(NSMaxY(usable) - gripHeight,
                                                   NSMidY(crop) - gripHeight / 2)));
        NSRect choices[] = {
            NSMakeRect(x, NSMaxY(crop) + gap, w, gripHeight),
            NSMakeRect(x, NSMinY(crop) - gap - gripHeight, w, gripHeight),
            NSMakeRect(NSMaxX(crop) + gap, y, w, gripHeight),
            NSMakeRect(NSMinX(crop) - gap - w, y, w, gripHeight)
        };
        for (NSUInteger i = 0; i < 4; ++i) {
            if (NSContainsRect(usable, choices[i])) return choices[i];
        }
    }
    return NSZeroRect;
}

@interface PulseFramePanel : NSPanel
@end

@implementation PulseFramePanel
- (BOOL)canBecomeKeyWindow { return NO; }
- (BOOL)canBecomeMainWindow { return NO; }
// Preserve exact display points, including the space behind a hidden menu bar.
- (NSRect)constrainFrameRect:(NSRect)rect toScreen:(NSScreen *)screen { return rect; }
@end

@interface PulseFrame : NSObject
@property uint64_t token;
@property uint32_t display;
@property NSRect crop;
@property BOOL recording;
@property PulseFrameMoved moved;
- (BOOL)layout;
- (void)hide;
- (void)beginAt:(NSPoint)point;
- (void)moveTo:(NSPoint)point finished:(BOOL)finished;
- (void)endMovement;
- (BOOL)dragging;
@end

@interface PulseFrameView : NSView
@property PulsePart part;
@property (weak) PulseFrame *owner;
@end

@implementation PulseFrameView
- (BOOL)acceptsFirstMouse:(NSEvent *)event { return YES; }
- (BOOL)mouseDownCanMoveWindow { return NO; }
- (void)resetCursorRects { [self addCursorRect:self.bounds cursor:NSCursor.openHandCursor]; }
- (void)mouseDown:(NSEvent *)event { [_owner beginAt:NSEvent.mouseLocation]; }
- (void)mouseDragged:(NSEvent *)event { [_owner moveTo:NSEvent.mouseLocation finished:NO]; }
- (void)mouseUp:(NSEvent *)event { [_owner moveTo:NSEvent.mouseLocation finished:YES]; }

- (void)drawRect:(NSRect)dirty {
    NSRect rect = self.bounds;
    BOOL live = _owner.recording;
    NSColor *accent = live ? [NSColor colorWithSRGBRed:1 green:0.20 blue:0.23 alpha:1]
                           : [NSColor colorWithSRGBRed:0.03 green:0.5 blue:1 alpha:1];
    if (_part != Grip) {
        // A very faint backing makes the entire strip hittable over other apps.
        [[NSColor colorWithWhite:0 alpha:0.02] setFill];
        NSRectFill(rect);
        BOOL vertical = _part == Left || _part == Right;
        if (vertical) {
            rect.origin.x = _part == Left ? NSWidth(rect) - lineSize : 0;
            rect.size.width = lineSize;
        } else {
            rect.origin.y = _part == Bottom ? NSHeight(rect) - lineSize : 0;
            rect.size.height = lineSize;
        }
        [[NSColor colorWithWhite:0 alpha:0.42] setFill];
        NSRectFill(NSInsetRect(rect, -1, -1));
        [accent setFill];
        NSRectFill(rect);
        return;
    }

    NSBezierPath *pill = [NSBezierPath bezierPathWithRoundedRect:NSInsetRect(rect, 0.5, 0.5)
                                                        xRadius:9 yRadius:9];
    [[NSColor colorWithWhite:0.09 alpha:0.96] setFill];
    [pill fill];
    [accent setStroke];
    [pill stroke];
    [NSColor.whiteColor setFill];
    for (int row = 0; row < 3; ++row) {
        for (int col = 0; col < 2; ++col) {
            [[NSBezierPath bezierPathWithOvalInRect:NSMakeRect(9 + col * 5, 7 + row * 5, 2.5, 2.5)] fill];
        }
    }
    if (NSWidth(rect) >= gripWidth) {
        [@"Drag to pan" drawAtPoint:NSMakePoint(25, 6) withAttributes:@{
            NSForegroundColorAttributeName:NSColor.whiteColor,
            NSFontAttributeName:[NSFont systemFontOfSize:12 weight:NSFontWeightSemibold]
        }];
        [accent setFill];
        [[NSBezierPath bezierPathWithOvalInRect:NSMakeRect(gripWidth - 17, 9, 8, 8)] fill];
    }
}
@end

@implementation PulseFrame {
    NSMutableArray<PulseFramePanel *> *_panels;
    NSMenuItem *_captureMenu;
    NSRect _screen, _start;
    NSPoint _down;
    NSTimer *_watch;
    BOOL _visible;
}

- (instancetype)init {
    if (!(self = [super init])) return nil;
    // The panels never take focus. Keep shortcuts local to the frontmost
    // recorder app, including when the grip cannot fit outside the crop.
    _captureMenu = [[NSMenuItem alloc] initWithTitle:@"Capture" action:nil keyEquivalent:@""];
    _captureMenu.submenu = [[NSMenu alloc] initWithTitle:_captureMenu.title];
    NSMutableArray *actions = [NSMutableArray new];
    __weak PulseFrame *owner = self;
    for (NSUInteger i = 0; i < sizeof(directions) / sizeof(directions[0]); ++i) {
        NSString *key = [NSString stringWithCharacters:&directions[i].key length:1];
        NSMenuItem *item = [_captureMenu.submenu addItemWithTitle:directions[i].name
            action:@selector(panFromMenu:) keyEquivalent:key];
        item.keyEquivalentModifierMask = NSEventModifierFlagOption | NSEventModifierFlagCommand;
        item.target = self;
        item.tag = i;
        [actions addObject:[[NSAccessibilityCustomAction alloc] initWithName:item.title
            handler:^BOOL { return [owner pan:i]; }]];
    }
    _panels = [NSMutableArray new];
    for (PulsePart part = Top; part <= Grip; ++part) {
        PulseFramePanel *panel = [[PulseFramePanel alloc] initWithContentRect:NSZeroRect
            styleMask:NSWindowStyleMaskBorderless | NSWindowStyleMaskNonactivatingPanel
            backing:NSBackingStoreBuffered defer:NO];
        panel.opaque = NO;
        panel.hasShadow = NO;
        panel.backgroundColor = NSColor.clearColor;
        panel.level = NSFloatingWindowLevel + 1;
        panel.hidesOnDeactivate = NO;
        panel.releasedWhenClosed = NO;
        panel.excludedFromWindowsMenu = YES;
        panel.animationBehavior = NSWindowAnimationBehaviorNone;
        panel.collectionBehavior = NSWindowCollectionBehaviorCanJoinAllSpaces |
            NSWindowCollectionBehaviorFullScreenAuxiliary | NSWindowCollectionBehaviorStationary |
            NSWindowCollectionBehaviorIgnoresCycle;
        PulseFrameView *view = [PulseFrameView new];
        view.owner = self;
        view.part = part;
        if (part == Grip) {
            [view setAccessibilityElement:YES];
            [view setAccessibilityRole:NSAccessibilityHandleRole];
            [view setAccessibilityLabel:@"Capture frame"];
            [view setAccessibilityCustomActions:actions];
        }
        panel.contentView = view;
        [_panels addObject:panel];
    }
    [NSNotificationCenter.defaultCenter addObserver:self selector:@selector(screensChanged:)
        name:NSApplicationDidChangeScreenParametersNotification object:nil];
    return self;
}

- (void)screensChanged:(NSNotification *)notification {
    if (!_visible) return;
    BOOL finish = self.dragging;
    [self endMovement];
    if ([self layout] && finish) {
        _moved(_token, (uint32_t)_crop.origin.x, (uint32_t)_crop.origin.y, true);
    }
}

- (BOOL)layout {
    NSScreen *selected = nil;
    for (NSScreen *screen in NSScreen.screens) {
        if ([screen.deviceDescription[@"NSScreenNumber"] unsignedIntValue] == _display) {
            selected = screen;
            break;
        }
    }
    _screen = selected.frame;
    NSRect area = desktopRect(_screen, _crop);
    if (!selected || NSIsEmptyRect(area) || !NSContainsRect(_screen, area)) {
        [self hide];
        return NO;
    }
    _visible = YES;
    if (!_captureMenu.menu) {
        NSMenu *main = NSApp.mainMenu;
        NSInteger index = NSApp.windowsMenu ? [main indexOfItemWithSubmenu:NSApp.windowsMenu] : -1;
        [main insertItem:_captureMenu atIndex:index < 0 ? main.numberOfItems : index];
    }
    [_panels[Grip].contentView setAccessibilityValue:[NSString stringWithFormat:
        @"%.0f points from left, %.0f points from top", _crop.origin.x, _crop.origin.y]];
    for (PulsePart part = Top; part <= Grip; ++part) {
        PulseFramePanel *panel = _panels[part];
        NSRect box = part == Grip ? gripRect(area, selected.visibleFrame) : borderRect(part, area, _screen);
        if (NSIsEmptyRect(box)) {
            [panel orderOut:nil];
            continue;
        }
        BOOL passesClicks = NSIntersectsRect(box, area);
        if (panel.ignoresMouseEvents != passesClicks) panel.ignoresMouseEvents = passesClicks;
        if (!NSEqualRects(panel.frame, box)) [panel setFrame:box display:NO];
        [panel.contentView setNeedsDisplay:YES];
        if (!panel.isVisible) [panel orderFrontRegardless];
    }
    return YES;
}

- (void)hide {
    [self endMovement];
    _visible = NO;
    [_captureMenu.menu removeItem:_captureMenu];
    for (NSPanel *panel in _panels) [panel orderOut:nil];
}

- (void)panFromMenu:(NSMenuItem *)sender {
    [self pan:sender.tag];
}

- (BOOL)pan:(NSUInteger)direction {
    if (!_visible || self.dragging) return NO;
    NSPoint origin = panOrigin(_screen, _crop, NSZeroPoint, directions[direction].step);
    if (NSEqualPoints(origin, _crop.origin)) return NO;
    _crop.origin = origin;
    if (![self layout]) return NO;
    _moved(_token, (uint32_t)origin.x, (uint32_t)origin.y, _recording);
    // Send every step immediately, but only warm an idle stream once after
    // key repeat stops. A drag, new selection or hidden frame cancels this.
    if (!_recording) {
        [NSObject cancelPreviousPerformRequestsWithTarget:self selector:@selector(finishPan) object:nil];
        [self performSelector:@selector(finishPan) withObject:nil afterDelay:0.2];
    }
    NSAccessibilityPostNotification(_panels[Grip].contentView, NSAccessibilityValueChangedNotification);
    return YES;
}

- (void)finishPan {
    if (!_recording) _moved(_token, (uint32_t)_crop.origin.x, (uint32_t)_crop.origin.y, true);
}

- (BOOL)dragging { return _watch != nil; }

- (void)beginAt:(NSPoint)point {
    if (!_visible) return;
    [self endMovement];
    _down = point;
    _start = _crop;
    [NSCursor.closedHandCursor set];
    // A strip can move under the menu bar or become click-through at an edge.
    // Finish the gesture even if its original window never receives mouseUp.
    _watch = [NSTimer timerWithTimeInterval:1.0 / 30 repeats:YES block:^(__unused NSTimer *timer) {
        [self moveTo:NSEvent.mouseLocation finished:(NSEvent.pressedMouseButtons & 1) == 0];
    }];
    [NSRunLoop.mainRunLoop addTimer:_watch forMode:NSRunLoopCommonModes];
}

- (void)moveTo:(NSPoint)point finished:(BOOL)finished {
    if (!self.dragging) return;
    NSPoint origin = panOrigin(_screen, _start, _down, point);
    BOOL changed = !NSEqualPoints(_crop.origin, origin);
    if (finished) [self endMovement];
    if (changed) {
        _crop.origin = origin;
        if (![self layout]) return;
    }
    if (changed || finished) _moved(_token, (uint32_t)origin.x, (uint32_t)origin.y, finished);
}

- (void)endMovement {
    [NSObject cancelPreviousPerformRequestsWithTarget:self selector:@selector(finishPan) object:nil];
    if (!_watch) return;
    [_watch invalidate];
    _watch = nil;
    [NSCursor.arrowCursor set];
}
@end

static PulseFrame *frame;

// Main-thread only. When a move fails, the host supplies a fresh token to
// cancel the drag and restore the last position accepted by the capture stream.
bool pulse_frame_show(uint64_t token, uint32_t display, uint32_t x, uint32_t y,
                      uint32_t width, uint32_t height, bool recording, PulseFrameMoved moved) {
    if (!NSThread.isMainThread || !moved) return false;
    if (!frame) frame = [PulseFrame new];
    if (token != frame.token || display != frame.display ||
        width != NSWidth(frame.crop) || height != NSHeight(frame.crop)) [frame endMovement];
    frame.token = token;
    frame.display = display;
    frame.recording = recording;
    frame.moved = moved;
    if (!frame.dragging) frame.crop = NSMakeRect(x, y, width, height);
    return [frame layout];
}

void pulse_frame_hide(void) {
    if (NSThread.isMainThread) [frame hide];
}
