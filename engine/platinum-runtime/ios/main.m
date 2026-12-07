// Standalone Stage 1.1 native lifecycle probe. Not the Fallout application.
#import <UIKit/UIKit.h>
#import "platinum_runtime.h"
static int32_t observed(UIApplication *app) {
    switch (app.applicationState) {
        case UIApplicationStateActive: return 0;
        case UIApplicationStateInactive: return 1;
        case UIApplicationStateBackground: return 2;
    }
    return -1;
}
@interface PlatinumProbe : UIResponder <UIApplicationDelegate>
@property(nonatomic,strong) UIWindow *window;
@property(nonatomic,strong) UILabel *status;
@property(nonatomic,assign) BOOL failed;
@end
@implementation PlatinumProbe
- (void)report:(int32_t)code {
    if (code < 0) {
        self.failed = YES;
        platinum_runtime_stop();
    }
    NSLog(@"Platinum lifecycle phase=%d failed=%d", (int)code, (int)self.failed);
    self.status.text = self.failed ? @"Runtime failure — work stopped" :
        [NSString stringWithFormat:@"Platinum Stage 1.1\nRuntime phase: %d", (int)code];
}
- (BOOL)application:(UIApplication *)app didFinishLaunchingWithOptions:(NSDictionary *)options {
    (void)options;
    self.window = [[UIWindow alloc] initWithFrame:UIScreen.mainScreen.bounds];
    UIViewController *vc = [UIViewController new];
    vc.view.backgroundColor = UIColor.systemBackgroundColor;
    self.status = [[UILabel alloc] initWithFrame:CGRectZero];
    self.status.numberOfLines = 0;
    self.status.textAlignment = NSTextAlignmentCenter;
    self.status.translatesAutoresizingMaskIntoConstraints = NO;
    [vc.view addSubview:self.status];
    [NSLayoutConstraint activateConstraints:@[
        [self.status.centerXAnchor constraintEqualToAnchor:vc.view.centerXAnchor],
        [self.status.centerYAnchor constraintEqualToAnchor:vc.view.centerYAnchor]
    ]];
    self.window.rootViewController = vc;
    [self.window makeKeyAndVisible];
    int32_t result = platinum_runtime_init(observed(app));
    if (result < 0) { [self report:result]; return YES; }
    [self report:platinum_runtime_ready()];
    return YES;
}
// Use semantic delegate notification state rather than querying applicationState
// in will-transition callbacks (the property may still describe the old state).
- (void)handle:(int32_t)state { if (!self.failed) [self report:platinum_runtime_observe(state)]; }
- (void)applicationDidBecomeActive:(UIApplication *)app { (void)app; [self handle:0]; }
- (void)applicationWillResignActive:(UIApplication *)app { (void)app; [self handle:1]; }
- (void)applicationDidEnterBackground:(UIApplication *)app { (void)app; [self handle:2]; }
- (void)applicationWillEnterForeground:(UIApplication *)app { (void)app; [self handle:1]; }
- (void)applicationWillTerminate:(UIApplication *)app { (void)app; [self report:platinum_runtime_stop()]; }
@end
int main(int argc, char *argv[]) {
    @autoreleasepool { return UIApplicationMain(argc, argv, nil, NSStringFromClass(PlatinumProbe.class)); }
}
