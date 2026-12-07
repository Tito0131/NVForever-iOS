// Scene-based standalone Stage 1.1 lifecycle probe. No game data or rendering.
#import <UIKit/UIKit.h>
#import "platinum_runtime.h"

@interface PlatinumProbeScene : UIResponder <UIWindowSceneDelegate>
@property(nonatomic,strong) UIWindow *window;
@property(nonatomic,strong) UILabel *status;
@property(nonatomic,strong) NSMutableArray<NSString *> *history;
@property(nonatomic,assign) BOOL ownsRuntime;
@property(nonatomic,assign) BOOL failed;
@end
@implementation PlatinumProbeScene
- (void)report:(NSString *)event phase:(int32_t)code {
    if (code < 0) {
        self.failed = YES;
        if (self.ownsRuntime) platinum_runtime_stop();
    }
    NSString *line = [NSString stringWithFormat:@"%@ %@ phase=%d failed=%d",
                      NSDate.date.description, event, (int)code, (int)self.failed];
    NSLog(@"%@", line);
    if (!self.history) self.history = [NSMutableArray array];
    [self.history addObject:line];
    if (self.history.count > 64) [self.history removeObjectAtIndex:0];
    NSString *commit = [NSBundle.mainBundle objectForInfoDictionaryKey:@"PlatinumSourceCommit"] ?: @"unknown";
    NSString *build = [NSBundle.mainBundle objectForInfoDictionaryKey:@"CFBundleVersion"] ?: @"unknown";
    NSString *log = [NSString stringWithFormat:@"Platinum Stage 1.1 build=%@ commit=%@\n%@", build, commit, [self.history componentsJoinedByString:@"\n"]];
    NSURL *docs = [[[NSFileManager defaultManager] URLsForDirectory:NSDocumentDirectory inDomains:NSUserDomainMask] firstObject];
    if (docs) {
        NSError *error = nil;
        if (![log writeToURL:[docs URLByAppendingPathComponent:@"Platinum-Lifecycle.txt"] atomically:YES encoding:NSUTF8StringEncoding error:&error])
            NSLog(@"Probe diagnostic write failed: %@", error);
    }
    NSUInteger count = MIN((NSUInteger)8,self.history.count);
    NSString *tail = [[self.history subarrayWithRange:NSMakeRange(self.history.count-count,count)] componentsJoinedByString:@"\n"];
    self.status.text = [NSString stringWithFormat:@"Platinum Stage 1.1\n%@\n\n%@",
                        self.failed ? @"FAILED — stopped" : @"Lifecycle probe",tail];
}
- (void)scene:(UIScene *)scene willConnectToSession:(UISceneSession *)session options:(UISceneConnectionOptions *)options {
    (void)session; (void)options;
    if (![scene isKindOfClass:UIWindowScene.class]) return;
    self.window = [[UIWindow alloc] initWithWindowScene:(UIWindowScene *)scene];
    UIViewController *vc = [UIViewController new];
    vc.view.backgroundColor = UIColor.systemBackgroundColor;
    self.status = [[UILabel alloc] initWithFrame:CGRectZero];
    self.status.numberOfLines = 0;
    self.status.font = [UIFont monospacedSystemFontOfSize:13 weight:UIFontWeightRegular];
    self.status.translatesAutoresizingMaskIntoConstraints = NO;
    [vc.view addSubview:self.status];
    UILayoutGuide *g = vc.view.safeAreaLayoutGuide;
    [NSLayoutConstraint activateConstraints:@[
        [self.status.leadingAnchor constraintEqualToAnchor:g.leadingAnchor constant:16],
        [self.status.trailingAnchor constraintEqualToAnchor:g.trailingAnchor constant:-16],
        [self.status.centerYAnchor constraintEqualToAnchor:g.centerYAnchor]
    ]];
    self.window.rootViewController = vc;
    [self.window makeKeyAndVisible];
    int32_t state = 1;
    if (scene.activationState == UISceneActivationStateForegroundActive) state = 0;
    else if (scene.activationState == UISceneActivationStateBackground) state = 2;
    int32_t result = platinum_runtime_init(state);
    self.ownsRuntime = result >= 0;
    [self report:@"connect" phase:result];
    if (self.ownsRuntime && !self.failed) [self report:@"ready" phase:platinum_runtime_ready()];
}
- (void)handle:(NSString *)name state:(int32_t)state {
    if (self.ownsRuntime && !self.failed) [self report:name phase:platinum_runtime_observe(state)];
}
- (void)sceneDidBecomeActive:(UIScene *)scene { (void)scene; [self handle:@"active" state:0]; }
- (void)sceneWillResignActive:(UIScene *)scene { (void)scene; [self handle:@"inactive" state:1]; }
- (void)sceneDidEnterBackground:(UIScene *)scene { (void)scene; [self handle:@"background" state:2]; }
- (void)sceneWillEnterForeground:(UIScene *)scene { (void)scene; [self handle:@"foreground" state:1]; }
- (void)sceneDidDisconnect:(UIScene *)scene {
    (void)scene;
    if (self.ownsRuntime) {
        [self report:@"disconnect/stop" phase:platinum_runtime_stop()];
        int32_t result = platinum_runtime_release();
        if (result < 0) [self report:@"release" phase:result];
        self.ownsRuntime = NO;
    }
    self.window = nil;
}
@end

@interface PlatinumProbe : UIResponder <UIApplicationDelegate>
@end
@implementation PlatinumProbe
- (BOOL)application:(UIApplication *)app didFinishLaunchingWithOptions:(NSDictionary *)options {
    (void)app; (void)options; return YES;
}
- (UISceneConfiguration *)application:(UIApplication *)app configurationForConnectingSceneSession:(UISceneSession *)session options:(UISceneConnectionOptions *)options {
    (void)app; (void)options;
    UISceneConfiguration *config = [[UISceneConfiguration alloc] initWithName:@"PlatinumProbe" sessionRole:session.role];
    config.sceneClass = UIWindowScene.class;
    config.delegateClass = PlatinumProbeScene.class;
    return config;
}
@end
int main(int argc, char *argv[]) {
    @autoreleasepool { return UIApplicationMain(argc, argv, nil, NSStringFromClass(PlatinumProbe.class)); }
}
