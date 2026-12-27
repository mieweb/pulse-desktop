// Build on macOS with: xcrun clang -fobjc-arc -framework AppKit src-tauri/tests/macos-frame.m -o /tmp/frame-check
// No display capture, accessibility or input monitoring permissions are needed.
#import "../src/frame.m"
#import <objc/runtime.h>
#include <assert.h>

static unsigned moves, finishes;
static NSPoint lastOrigin;

static void moved(uint64_t token, uint32_t x, uint32_t y, bool finished) {
    assert(token == frame.token);
    lastOrigin = NSMakePoint(x, y);
    ++moves;
    if (finished) ++finishes;
}

static BOOL press(unichar key, unsigned short code, NSEventModifierFlags modifiers) {
    NSString *arrow = [NSString stringWithCharacters:&key length:1];
    return [NSApp.mainMenu performKeyEquivalent:[NSEvent keyEventWithType:NSEventTypeKeyDown
        location:NSZeroPoint modifierFlags:modifiers timestamp:0 windowNumber:0 context:nil
        characters:arrow charactersIgnoringModifiers:arrow isARepeat:NO keyCode:code]];
}

static void testPanControls(void) {
    // Exercise real AppKit controls without showing a panel or sending system input.
    [NSApplication sharedApplication];
    NSApp.mainMenu = [NSMenu new];
    [NSApp.mainMenu addItemWithTitle:@"Pulse" action:nil keyEquivalent:@""].submenu = [NSMenu new];
    SEL show = @selector(orderFrontRegardless);
    assert(class_addMethod(PulseFramePanel.class, show, imp_implementationWithBlock(^(id panel) {
        (void)panel;
    }), method_getTypeEncoding(class_getInstanceMethod(NSWindow.class, show))));
    uint32_t display = [NSScreen.screens.firstObject.deviceDescription[@"NSScreenNumber"] unsignedIntValue];
    assert(pulse_frame_show(1, display, 5, 8, 192, 128, true, moved));
    NSArray *panels = [frame valueForKey:@"panels"];
    NSPanel *panel = panels[Grip];
    NSView *grip = panel.contentView;
    assert(!panel.canBecomeKeyWindow && !panel.isVisible && grip.isAccessibilityElement);
    NSArray<NSAccessibilityCustomAction *> *actions = grip.accessibilityCustomActions;
    assert(actions.count == 4 && [actions[0].name isEqual:@"Pan Left"]);
    assert(actions[0].handler() && NSEqualPoints(lastOrigin, NSMakePoint(0, 8)));
    assert(!actions[0].handler() && moves == 1);
    assert(actions[2].handler() && NSEqualPoints(lastOrigin, NSZeroPoint));
    assert(actions[1].handler() && actions[3].handler());
    assert(NSEqualPoints(lastOrigin, NSMakePoint(16, 16)));
    assert([grip.accessibilityValue isEqual:@"16 points from left, 16 points from top"]);

    NSEventModifierFlags mods = NSEventModifierFlagOption | NSEventModifierFlagCommand;
    assert(!press(NSRightArrowFunctionKey, 124, 0));
    assert(press(NSRightArrowFunctionKey, 124, mods) && lastOrigin.x == 32);
    assert(press(NSLeftArrowFunctionKey, 123, mods) && lastOrigin.x == 16);
    assert(press(NSDownArrowFunctionKey, 125, mods) && lastOrigin.y == 32);
    assert(press(NSUpArrowFunctionKey, 126, mods) && lastOrigin.y == 16);
    assert(NSEqualRects(frame.crop, NSMakeRect(16, 16, 192, 128)) && finishes == 8);

    // Two idle steps update the selection immediately and warm the stream once.
    assert(pulse_frame_show(2, display, 16, 16, 192, 128, false, moved));
    assert(actions[1].handler() && actions[1].handler() && lastOrigin.x == 48);
    assert(finishes == 8);
    [NSRunLoop.mainRunLoop runUntilDate:[NSDate dateWithTimeIntervalSinceNow:0.3]];
    assert(finishes == 9);
    assert(actions[3].handler());
    pulse_frame_hide();
    assert(!actions[0].handler() && !press(NSRightArrowFunctionKey, 124, mods));
    [NSRunLoop.mainRunLoop runUntilDate:[NSDate dateWithTimeIntervalSinceNow:0.3]];
    assert(finishes == 9 && ![NSApp.mainMenu itemWithTitle:@"Capture"]);
    puts("AppKit menu shortcuts, accessibility actions and idle pan completion passed.");
}

int main(void) {
    @autoreleasepool {
        NSRect screen = NSMakeRect(-1920, 240, 1920, 1080);
        NSRect usable = NSMakeRect(-1920, 284, 1920, 1012);
        NSRect crop = NSMakeRect(130, 80, 432, 768);
        NSRect rect = desktopRect(screen, crop);
        assert(NSEqualRects(rect, NSMakeRect(-1790, 472, 432, 768)));
        NSPoint start = NSMakePoint(-1200, 730);
        assert(NSEqualPoints(panOrigin(screen, crop, start, start), crop.origin));
        assert(NSEqualPoints(panOrigin(screen, crop, start, NSMakePoint(-1166.4, 670.8)),
                             NSMakePoint(164, 139)));
        assert(NSEqualPoints(panOrigin(screen, crop, start, NSMakePoint(-5000, 2800)), NSZeroPoint));
        assert(NSEqualPoints(panOrigin(screen, crop, start, NSMakePoint(2400, -600)),
                             NSMakePoint(1488, 312)));
        assert(NSMinY(gripRect(rect, usable)) > NSMaxY(rect));
        assert(NSIsEmptyRect(gripRect(screen, usable)));
        NSRect tall = desktopRect(screen, NSMakeRect(0, 0, 608, 1080));
        assert(NSMinX(gripRect(tall, usable)) >= NSMaxX(tall));

        // At the display edges, only a click-through hairline may overlap the
        // crop. The grip, including its compact fallback, stays outside it.
        for (int x = 0; x <= 1488; ++x) {
            for (int y = 0; y <= 312; y += 13) {
                rect = desktopRect(screen, NSMakeRect(x, y, 432, 768));
                NSRect grip = gripRect(rect, usable);
                assert(NSContainsRect(usable, grip));
                assert(!NSIntersectsRect(grip, rect));
                for (PulsePart part = Top; part < Grip; ++part) {
                    NSRect strip = borderRect(part, rect, screen);
                    assert(NSContainsRect(screen, strip));
                    if (NSIntersectsRect(strip, rect)) {
                        assert(MIN(NSWidth(strip), NSHeight(strip)) == lineSize);
                    }
                }
            }
        }
        puts("Pan points, negative display origins, clamping, hit strips and grip placement passed.");
        testPanControls();
    }
}
