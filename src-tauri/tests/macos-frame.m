// Build on macOS with: xcrun clang -fobjc-arc -framework AppKit src-tauri/tests/macos-frame.m -o /tmp/frame-check
// No display capture, accessibility or input monitoring permissions are needed.
#import "../src/frame.m"
#include <assert.h>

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
    }
}
