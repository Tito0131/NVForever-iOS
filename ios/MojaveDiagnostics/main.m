#import <UIKit/UIKit.h>
#import <Metal/Metal.h>

static NSString * const MojaveVersion = @"0.0.4";

@interface MojaveViewController : UIViewController
@property(nonatomic,strong) UITextView *reportView;
@property(nonatomic,strong) UIButton *testButton;
@property(nonatomic,strong) UIButton *shareButton;
@property(nonatomic,strong) NSURL *logURL;
@property(nonatomic) BOOL testing;
@end

@implementation MojaveViewController
- (void)viewDidLoad {
    [super viewDidLoad];
    self.view.backgroundColor = [UIColor colorWithRed:0.055 green:0.075 blue:0.065 alpha:1];
    UIColor *green = [UIColor colorWithRed:0.58 green:0.92 blue:0.55 alpha:1];
    UILabel *title = [UILabel new];
    title.text = @"PROJECT MOJAVE";
    title.font = [UIFont monospacedSystemFontOfSize:26 weight:UIFontWeightBold];
    title.textColor = green;
    title.adjustsFontSizeToFitWidth = YES;
    UILabel *subtitle = [UILabel new];
    subtitle.text = @"0.0.4  /  NATIVE STARTUP DIAGNOSTICS";
    subtitle.font = [UIFont monospacedSystemFontOfSize:12 weight:UIFontWeightMedium];
    subtitle.textColor = green;
    subtitle.numberOfLines = 0;
    self.reportView = [UITextView new];
    self.reportView.editable = NO;
    self.reportView.backgroundColor = [UIColor colorWithRed:0.09 green:0.12 blue:0.10 alpha:1];
    self.reportView.textColor = green;
    self.reportView.font = [UIFont monospacedSystemFontOfSize:14 weight:UIFontWeightRegular];
    self.reportView.layer.cornerRadius = 10;
    self.reportView.textContainerInset = UIEdgeInsetsMake(12,12,12,12);
    self.testButton = [UIButton buttonWithType:UIButtonTypeSystem];
    [self.testButton setTitle:@"Run diagnostics again" forState:UIControlStateNormal];
    [self.testButton addTarget:self action:@selector(runDiagnostics) forControlEvents:UIControlEventTouchUpInside];
    self.shareButton = [UIButton buttonWithType:UIButtonTypeSystem];
    [self.shareButton setTitle:@"Share diagnostic log" forState:UIControlStateNormal];
    [self.shareButton addTarget:self action:@selector(shareLog) forControlEvents:UIControlEventTouchUpInside];
    for (UIButton *button in @[self.testButton,self.shareButton]) {
        [button setTitleColor:green forState:UIControlStateNormal];
        button.layer.borderColor = green.CGColor;
        button.layer.borderWidth = 1;
        button.layer.cornerRadius = 8;
        [button.heightAnchor constraintGreaterThanOrEqualToConstant:44].active = YES;
    }
    UIStackView *stack = [[UIStackView alloc] initWithArrangedSubviews:@[title,subtitle,self.reportView,self.testButton,self.shareButton]];
    stack.axis = UILayoutConstraintAxisVertical;
    stack.spacing = 12;
    stack.translatesAutoresizingMaskIntoConstraints = NO;
    [self.view addSubview:stack];
    UILayoutGuide *safe = self.view.safeAreaLayoutGuide;
    [NSLayoutConstraint activateConstraints:@[
        [stack.topAnchor constraintEqualToAnchor:safe.topAnchor constant:12],
        [stack.bottomAnchor constraintEqualToAnchor:safe.bottomAnchor constant:-12],
        [stack.leadingAnchor constraintEqualToAnchor:safe.leadingAnchor constant:16],
        [stack.trailingAnchor constraintEqualToAnchor:safe.trailingAnchor constant:-16],
        [self.reportView.heightAnchor constraintGreaterThanOrEqualToConstant:80]
    ]];
    NSURL *documents = [[NSFileManager defaultManager] URLsForDirectory:NSDocumentDirectory inDomains:NSUserDomainMask].firstObject;
    self.logURL = [documents URLByAppendingPathComponent:@"Mojave-Diagnostics.txt"];
    [self runDiagnostics];
}
- (void)publish:(NSString *)report {
    NSError *error = nil;
    BOOL saved = self.logURL && [report writeToURL:self.logURL atomically:YES encoding:NSUTF8StringEncoding error:&error];
    self.reportView.text = saved ? report : [report stringByAppendingFormat:@"\nLog write: FAILED (%@)\n",error.localizedDescription ?: @"No Documents directory"];
    self.shareButton.enabled = saved;
    NSLog(@"%@", self.reportView.text);
}
- (void)runDiagnostics {
    if (self.testing) return;
    self.testing = YES;
    self.testButton.enabled = NO;
    self.shareButton.enabled = NO;
    NSString *start = [NSString stringWithFormat:@"Project Mojave %@\nUTC timestamp: %@\niOS: %@\nArchitecture: arm64\nPhysical memory: %.2f GiB\nUIKit startup: PASS\n\nRust engine: NOT RUN (separate milestone)\nGame data: NOT REQUIRED\nNetwork: no requests\n\n",MojaveVersion,[[NSISO8601DateFormatter new] stringFromDate:[NSDate date]],UIDevice.currentDevice.systemVersion,(double)NSProcessInfo.processInfo.physicalMemory/1073741824.0];
    [self publish:[start stringByAppendingString:@"Metal render test: RUNNING\n"]];
    self.shareButton.enabled = NO;
    NSURL *directory = [self.logURL URLByDeletingLastPathComponent];
    dispatch_async(dispatch_get_global_queue(QOS_CLASS_USER_INITIATED,0), ^{
        NSMutableString *report = [start mutableCopy];
        NSError *ioError = nil;
        NSURL *probe = [directory URLByAppendingPathComponent:[NSString stringWithFormat:@"probe-%@.tmp",NSUUID.UUID.UUIDString]];
        NSData *expected = [@"Mojave storage probe" dataUsingEncoding:NSUTF8StringEncoding];
        BOOL wrote = probe && [expected writeToURL:probe options:NSDataWritingAtomic error:&ioError];
        NSData *read = wrote ? [NSData dataWithContentsOfURL:probe options:0 error:&ioError] : nil;
        [report appendFormat:@"Documents read/write: %@\n", [read isEqualToData:expected] ? @"PASS" : (ioError.localizedDescription ?: @"FAIL")];
        if (wrote) [[NSFileManager defaultManager] removeItemAtURL:probe error:nil];
        id<MTLDevice> device = MTLCreateSystemDefaultDevice();
        [report appendFormat:@"Metal device: %@\n",device ? device.name : @"UNAVAILABLE"];
        if (device) {
            id<MTLCommandQueue> queue = [device newCommandQueue];
            MTLTextureDescriptor *desc = [MTLTextureDescriptor texture2DDescriptorWithPixelFormat:MTLPixelFormatRGBA8Unorm width:4 height:4 mipmapped:NO];
            desc.storageMode = MTLStorageModeShared;
            desc.usage = MTLTextureUsageRenderTarget;
            id<MTLTexture> texture = [device newTextureWithDescriptor:desc];
            id<MTLCommandBuffer> buffer = [queue commandBuffer];
            [report appendFormat:@"Metal command queue: %@\n",queue ? @"PASS" : @"FAIL"];
            if (texture && buffer) {
                MTLRenderPassDescriptor *pass = [MTLRenderPassDescriptor renderPassDescriptor];
                pass.colorAttachments[0].texture = texture;
                pass.colorAttachments[0].loadAction = MTLLoadActionClear;
                pass.colorAttachments[0].storeAction = MTLStoreActionStore;
                pass.colorAttachments[0].clearColor = MTLClearColorMake(1,0,0,1);
                id<MTLRenderCommandEncoder> encoder = [buffer renderCommandEncoderWithDescriptor:pass];
                if (encoder) {
                    [encoder endEncoding];
                    [buffer commit];
                    [buffer waitUntilCompleted];
                    if (buffer.status == MTLCommandBufferStatusCompleted) {
                        uint8_t pixel[4] = {0};
                        [texture getBytes:pixel bytesPerRow:4 fromRegion:MTLRegionMake2D(0,0,1,1) mipmapLevel:0];
                        BOOL correct = pixel[0]==255 && pixel[1]==0 && pixel[2]==0 && pixel[3]==255;
                        [report appendFormat:@"Metal render/readback: %@ (RGBA %u,%u,%u,%u)\n",correct ? @"PASS" : @"FAIL",pixel[0],pixel[1],pixel[2],pixel[3]];
                    } else {
                        [report appendFormat:@"Metal render/readback: FAIL (%@)\n",buffer.error.localizedDescription ?: @"Command did not complete"];
                    }
                } else [report appendString:@"Metal render/readback: FAIL (encoder)\n"];
            } else [report appendString:@"Metal render/readback: FAIL (texture or command buffer)\n"];
        } else [report appendString:@"Metal render/readback: NOT RUN\n"];
        [report appendString:@"\nEngine gameplay and DLC compatibility are not tested in this build.\n"];
        dispatch_async(dispatch_get_main_queue(), ^{
            [self publish:report];
            self.testing = NO;
            self.testButton.enabled = YES;
        });
    });
}
- (void)shareLog {
    if (!self.logURL || ![[NSFileManager defaultManager] fileExistsAtPath:self.logURL.path]) return;
    UIActivityViewController *share = [[UIActivityViewController alloc] initWithActivityItems:@[self.logURL] applicationActivities:nil];
    share.popoverPresentationController.sourceView = self.shareButton;
    share.popoverPresentationController.sourceRect = self.shareButton.bounds;
    [self presentViewController:share animated:YES completion:nil];
}
@end

@interface MojaveSceneDelegate : UIResponder <UIWindowSceneDelegate>
@property(nonatomic,strong) UIWindow *window;
@end
@implementation MojaveSceneDelegate
- (void)scene:(UIScene *)scene willConnectToSession:(UISceneSession *)session options:(UISceneConnectionOptions *)options {
    if (![scene isKindOfClass:UIWindowScene.class]) return;
    self.window = [[UIWindow alloc] initWithWindowScene:(UIWindowScene *)scene];
    self.window.rootViewController = [MojaveViewController new];
    [self.window makeKeyAndVisible];
}
@end

@interface MojaveAppDelegate : UIResponder <UIApplicationDelegate>
@end
@implementation MojaveAppDelegate
- (UISceneConfiguration *)application:(UIApplication *)application configurationForConnectingSceneSession:(UISceneSession *)session options:(UISceneConnectionOptions *)options {
    UISceneConfiguration *config = [[UISceneConfiguration alloc] initWithName:@"Default Configuration" sessionRole:session.role];
    config.delegateClass = MojaveSceneDelegate.class;
    return config;
}
@end

int main(int argc, char *argv[]) {
    @autoreleasepool {
        return UIApplicationMain(argc, argv, nil, NSStringFromClass(MojaveAppDelegate.class));
    }
}
