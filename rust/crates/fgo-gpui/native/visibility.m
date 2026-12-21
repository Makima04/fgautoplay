#import <AppKit/AppKit.h>

// FGA is a single-window app. Observe only this application's visibility.
// Losing keyboard focus alone must not disconnect a visible preview.
void fgo_observe_visibility(void (*changed)(bool)) {
    [NSNotificationCenter.defaultCenter
        addObserverForName:NSApplicationDidChangeOcclusionStateNotification
                    object:NSApp
                     queue:NSOperationQueue.mainQueue
                usingBlock:^(NSNotification *__unused note) {
        changed((NSApp.occlusionState & NSApplicationOcclusionStateVisible) != 0);
    }];
}
